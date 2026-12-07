//! Incremental reads and sidecar-locked appends.
use super::{CollectionOptions, InsertError, JsonlEntry, RecordPosition, Validator};
use serde::{de::DeserializeOwned, Serialize};
use serde_jsonlines::BufReadExt;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::Path,
    time::SystemTime,
};

impl CollectionOptions {
    pub(crate) fn encode<T: Serialize>(&self, value: &T) -> Result<Vec<u8>, InsertError> {
        let mut line = Vec::new();
        serde_jsonlines::JsonLinesWriter::new(&mut line)
            .write(value)
            .map_err(|e| InsertError::Rejected(e.to_string()))?;
        if line.len() as u64 - 1 > self.max_line_bytes {
            return Err(InsertError::EntryLineByteLimitExceeded);
        }
        Ok(line)
    }
}

/// Identifies an open file across path replacements on Unix and Windows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct FileIdentity {
    volume: u64,
    file: u64,
}

impl FileIdentity {
    pub(super) fn of(file: &File, meta: &fs::Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let _ = file;
            Ok(Self {
                volume: meta.dev(),
                file: meta.ino(),
            })
        }
        #[cfg(windows)]
        {
            let _ = meta;
            let info = winapi_util::file::information(file)?;
            Ok(Self {
                volume: info.volume_serial_number(),
                file: info.file_index(),
            })
        }
    }
}

/// Only a replacement or an edit to existing records needs a full parse. Keep the
/// file ID (not an open handle) so Windows can replace the file between reads.
#[derive(Default)]
pub(super) enum FileStamp {
    #[default]
    Unloaded,
    Missing,
    Disappeared,
    Rejected {
        id: FileIdentity,
        initial_load: bool,
    },
    Present {
        id: FileIdentity,
        modified: SystemTime,
        terminated: bool,
    },
}
pub(super) enum Update<T> {
    Unchanged,
    Append(Vec<JsonlEntry<T>>),
    Replace(Vec<JsonlEntry<T>>),
}

impl FileStamp {
    pub(super) fn initial_load(&self) -> bool {
        matches!(self, Self::Unloaded | Self::Rejected { initial_load: true, .. })
    }

    pub(super) fn read_changes<T: DeserializeOwned>(
        &mut self,
        path: &Path,
        limits: CollectionOptions,
        last: Option<RecordPosition>,
        full: bool,
        validate: fn(&mut T) -> Result<(), &'static str>,
    ) -> Result<Update<T>, String> {
        let end = last.map_or(0, |p| p.byte_offset + p.byte_length);
        let count = last.map_or(0, |p| p.line_index + 1);
        let Some(mut file) = open_data_file(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))? else {
            if matches!(self, Self::Present { .. } | Self::Rejected { .. } | Self::Disappeared) {
                *self = Self::Disappeared;
                return Err(format!("JSONL file {} disappeared; restore the file", path.display()));
            }
            *self = Self::Missing;
            return Ok(if full {
                Update::Replace(Vec::new())
            } else {
                Update::Unchanged
            });
        };
        let meta = file.metadata().map_err(|e| e.to_string())?;
        // Identity, size, timestamp and bytes must describe the same open file across rename-over.
        let id = FileIdentity::of(&file, &meta).map_err(|e| e.to_string())?;
        // Remember the observed identity even if decoding fails. A subsequent
        // replacement can reuse the identity of the last *valid* snapshot.
        let initial_load = self.initial_load();
        let previous = std::mem::replace(self, Self::Rejected { id, initial_load });
        let modified_time = meta.modified().map_err(|e| e.to_string())?;
        let len = meta.len();
        if len > limits.max_file_bytes {
            return Err("JSONL file exceeds size limit".into());
        }
        let same = matches!(previous, Self::Present { id: old, .. } | Self::Rejected { id: old, .. } if old == id);
        if !full
            && same
            && len == end
            && matches!(previous, Self::Present { modified, .. } if modified == modified_time)
        {
            *self = previous;
            return Ok(Update::Unchanged);
        }
        if same && len == 0 && (count != 0 || matches!(previous, Self::Rejected { .. })) {
            return Err("JSONL file cleared in place; restore or atomically replace it".into());
        }
        let append = !full
            && same
            && len > end
            && matches!(previous, Self::Present { terminated: true, .. })
            && ends_with_newline(&mut file, end).map_err(|e| e.to_string())?;
        let terminated = ends_with_newline(&mut file, len).map_err(|e| e.to_string())?;
        let mut read = |start, previous_records| {
            file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
            read_records(
                limits,
                validate,
                start,
                &mut file,
                len - start,
                terminated,
                previous_records,
            )
        };
        // A bad tail may indicate an edited prefix. Retry from zero on the same handle.
        let update = match append.then(|| read(end, count)) {
            Some(Ok(entries)) => Update::Append(entries),
            _ => Update::Replace(read(0, 0).map_err(|e| format!("JSONL file {}: {e}", path.display()))?),
        };
        *self = Self::Present {
            id,
            modified: modified_time,
            terminated,
        };
        Ok(update)
    }
    pub(super) fn needs_separator(&self) -> bool {
        matches!(self, Self::Present { terminated: false, .. })
    }
}

pub(super) fn try_lock(path: &Path) -> io::Result<File> {
    let lock = open_lock(path)?;
    lock.try_lock()?;
    Ok(lock)
}

pub(super) fn open_lock(path: &Path) -> io::Result<File> {
    // Atomic replacement changes the data file's identity. Keep its lock at a stable path.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_added_extension("lock"))
}

pub(super) fn open_append(path: &Path, create: bool) -> io::Result<File> {
    OpenOptions::new().append(true).create(create).open(path)
}

pub(super) fn sync_replacement(output: &File, original: Option<&fs::Metadata>) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(original) = original {
        output.set_permissions(original.permissions())?;
    }
    // Windows Permissions only exposes read-only, which tempfile's persist
    // clears with SetFileAttributesW. Keep the existing replacement behavior.
    #[cfg(not(unix))]
    let _ = original;
    output.sync_all()
}

pub(super) fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
/// Missing data is distinct from an invalid path or an unavailable parent directory.
pub(super) fn open_data_file(path: &Path) -> io::Result<Option<File>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => File::open(path).map(Some),
        Ok(_) => Err(io::Error::other(format!("{} is not a regular file", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound && path.parent().is_some_and(Path::is_dir) => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn ends_with_newline(file: &mut File, end: u64) -> io::Result<bool> {
    if end == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(end - 1))?;
    let mut byte = [0];
    file.read_exact(&mut byte)?;
    Ok(byte[0] == b'\n')
}

pub(super) fn copy_bytes(input: &mut impl Read, output: &mut impl io::Write, len: u64) -> io::Result<()> {
    if io::copy(&mut input.take(len), output)? != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Apply ordered replacements, copying the gaps verbatim. Empty replacements remove rows.
/// Delay seeking over replaced bytes until a gap so adjacent changes cost one seek.
pub(super) fn copy_with_edits<'a>(
    input: &mut (impl Read + Seek),
    output: &mut impl io::Write,
    len: u64,
    edits: impl IntoIterator<Item = (RecordPosition, &'a [u8])>,
) -> io::Result<()> {
    let mut from = 0;
    // An empty edit at EOF copies the final untouched range through the same path.
    for (start, len, bytes) in edits
        .into_iter()
        .map(|(pos, bytes)| (pos.byte_offset, pos.byte_length, bytes))
        .chain(std::iter::once((len, 0, &[][..])))
    {
        let gap = start.checked_sub(from).ok_or(io::ErrorKind::InvalidData)?;
        if gap != 0 {
            input.seek(SeekFrom::Start(from))?;
            copy_bytes(input, output, gap)?;
        }
        output.write_all(bytes)?;
        from = start + len;
    }
    Ok(())
}

pub(super) fn decode<T: DeserializeOwned>(line: &[u8], validate: Validator<T>) -> Result<T, String> {
    let mut value = serde_json::from_slice(line).map_err(|e| format!("invalid JSONL record: {e}"))?;
    validate(&mut value)?;
    Ok(value)
}

fn read_records<T: DeserializeOwned>(
    limits: CollectionOptions,
    validate: fn(&mut T) -> Result<(), &'static str>,
    start: u64,
    file: &mut File,
    len: u64,
    terminated: bool,
    previous_records: usize,
) -> Result<Vec<JsonlEntry<T>>, String> {
    let mut records = BufReader::new(file).take(len).json_lines::<T>();
    let mut remaining = len;
    let mut entries = Vec::new();
    while let Some(record) = records.next() {
        let after = records.get_ref().limit();
        let line = previous_records + entries.len() + 1;
        if (remaining - after).saturating_sub(u64::from(after != 0 || terminated)) > limits.max_line_bytes {
            return Err(format!("line {line}: record exceeds size limit"));
        }
        if line > limits.max_entries {
            return Err("Too many JSONL records".into());
        }
        let mut value = record.map_err(|e| format!("line {line}: invalid JSONL record: {e}"))?;
        validate(&mut value).map_err(|e| format!("line {line}: {e}"))?;
        entries.push(JsonlEntry {
            pending: false,
            value,
            metadata: RecordPosition {
                line_index: line - 1,
                byte_offset: start + len - remaining,
                byte_length: remaining - after,
            },
        });
        remaining = after;
    }
    if remaining != 0 {
        return Err("JSONL file changed during read".into());
    }
    Ok(entries)
}
