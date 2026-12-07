//! Incremental reads and sidecar-locked appends.
use super::{CollectionLimits, InsertError, JsonlEntry, RecordPosition};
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
fn get_file_metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta)),
        Ok(_) => Err(format!("JSONL file {} is not a regular file", path.display())),
        Err(err) if err.kind() == io::ErrorKind::NotFound && path.parent().is_some_and(Path::is_dir) => Ok(None),
        Err(err) => Err(format!("Cannot inspect {}: {err}", path.display())),
    }
}

fn ends_with_newline(file: &mut File, end: u64) -> io::Result<bool> {
    if end == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(end - 1))?;
    let mut byte = [0];
    file.read_exact(&mut byte)?;
    Ok(byte == [b'\n'])
}

fn read_records<T: DeserializeOwned>(
    limits: CollectionLimits,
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
pub(super) struct FileStamp {
    pub(super) published: bool,
    id: Option<FileIdentity>,
    pub modified_time: Option<SystemTime>,
    terminated: bool,
}

pub(super) struct Update<T> {
    pub replace: bool,
    pub entries: Vec<JsonlEntry<T>>,
}

impl FileStamp {
    pub(super) fn read_changes<T: DeserializeOwned>(
        &mut self,
        path: &Path,
        limits: CollectionLimits,
        last: Option<RecordPosition>,
        full: bool,
        validate: fn(&mut T) -> Result<(), &'static str>,
    ) -> Result<Option<Update<T>>, String> {
        let end = last.map_or(0, |p| p.byte_offset + p.byte_length);
        let count = last.map_or(0, |p| p.line_index + 1);
        let Some(_) = get_file_metadata(path)? else {
            self.id = None;
            if self.modified_time.is_some() {
                return Err(format!("JSONL file {} disappeared; restore the file", path.display()));
            }
            return Ok(full.then(|| Update {
                replace: true,
                entries: Vec::new(),
            }));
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
        let same = self.id == Some(id);
        if !full && same && len == end && self.modified_time == Some(modified_time) {
            return Ok(None);
        }
        let append = !full
            && same
            && len > end
            && self.terminated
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
        *self = Self {
            published: self.published,
            id: Some(id),
            modified_time: Some(modified_time),
            terminated,
        };
        Ok(Some(Update {
            replace: !append,
            entries,
        }))
    }
    // Caller holds the sidecar lock and reconciled the snapshot under that lock.
    pub(super) fn append<T: Serialize>(
        &self,
        path: &Path,
        limits: CollectionLimits,
        last: Option<RecordPosition>,
        value: &T,
    ) -> Result<(), InsertError> {
        let end = last.map_or(0, |p| p.byte_offset + p.byte_length);
        let count = last.map_or(0, |p| p.line_index + 1);
        let mut line = limits.encode(value)?;
        if end != 0 && !self.terminated {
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
impl CollectionLimits {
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
