//! Incremental reads and sidecar-locked appends.
use super::{CollectionOptions, InsertError, JsonlEntry, RecordPosition};
use serde::{de::DeserializeOwned, Serialize};
use serde_jsonlines::BufReadExt;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
    time::SystemTime,
};

pub(super) fn sidecar(path: &Path) -> io::Result<File> {
    // Atomic replacement changes the data file's identity. Keep its lock at a stable path.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_added_extension("lock"))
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
    Ok(byte == [b'\n'])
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
            if matches!(self, Self::Present { .. } | Self::Disappeared) {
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
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        // Identity, size, timestamp and bytes must describe the same open file across rename-over.
        let id = FileIdentity::of(&file, &meta).map_err(|e| e.to_string())?;
        let modified_time = meta.modified().map_err(|e| e.to_string())?;
        let len = meta.len();
        if len > limits.max_file_bytes {
            return Err("JSONL file exceeds size limit".into());
        }
        let same = matches!(self,Self::Present{id:old,..} if *old==id);
        if !full && same && len == end && matches!(self,Self::Present{modified,..} if *modified==modified_time) {
            return Ok(Update::Unchanged);
        }
        let append = !full
            && same
            && len > end
            && matches!(self, Self::Present { terminated: true, .. })
            && ends_with_newline(&mut file, end).map_err(|e| e.to_string())?;
        let start = if append { end } else { 0 };
        let previous_records = if append { count } else { 0 };
        let terminated = ends_with_newline(&mut file, len).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        let entries = match read_records(
            limits,
            validate,
            start,
            &mut file,
            len - start,
            terminated,
            previous_records,
        ) {
            Err(_) if append => return self.read_changes(path, limits, last, true, validate),
            result => result.map_err(|e| format!("JSONL file {}: {e}", path.display()))?,
        };
        let records = previous_records + entries.len();
        if same && records == 0 && count != 0 {
            return Err("JSONL file cleared in place; restore or atomically replace it".into());
        }
        *self = Self::Present {
            id,
            modified: modified_time,
            terminated,
        };
        Ok(if append {
            Update::Append(entries)
        } else {
            Update::Replace(entries)
        })
    }
    // Caller holds the sidecar lock and reconciled the snapshot under that lock.
    pub(super) fn append<T: Serialize>(
        &self,
        path: &Path,
        limits: CollectionOptions,
        last: Option<RecordPosition>,
        value: &T,
    ) -> Result<(), InsertError> {
        let end = last.map_or(0, |p| p.byte_offset + p.byte_length);
        let count = last.map_or(0, |p| p.line_index + 1);
        let mut line = limits.encode(value)?;
        if end != 0 && matches!(self, Self::Present { terminated: false, .. }) {
            line.insert(0, b'\n');
        }
        if count >= limits.max_entries {
            return Err(InsertError::MaxEntriesExceeded);
        }
        if line.len() as u64 > limits.max_file_bytes - end {
            return Err(InsertError::MaxFileBytesExceeded);
        }
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .map_err(|e| InsertError::Rejected(e.to_string()))?;
        file.write_all(&line)
            .and_then(|()| file.sync_all())
            .map_err(|e| InsertError::Unconfirmed(e.to_string()))
    }
}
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
