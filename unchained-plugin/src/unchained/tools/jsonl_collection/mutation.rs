//! Nonblocking writer operations for callers that schedule their own retries.
use super::*;
use std::{
    fs::File,
    io::{self, Write},
};
pub(crate) enum WriteStatus {
    Busy,
    LoadFailed(String),
    Done,
}
/// Reconciled source protected by its sidecar lock for the duration of `try_write`.
pub(crate) struct LockedWrite<'a, I, T> {
    pub(super) data: &'a CollectionData<I, T>,
    pub(super) stamp: &'a mut FileStamp,
}
impl<I: Eq + Hash, T: DeserializeOwned + Serialize> LockedWrite<'_, I, T> {
    pub(crate) fn insert(&mut self, mut value: T) -> Result<RecordPosition, InsertError> {
        (self.data.validate)(&mut value).map_err(|e| InsertError::Rejected(e.into()))?;
        let line = self.data.options.encode(&value)?;
        let pos = pending::append(
            &self.data.path,
            self.data.options,
            self.data.last_position(),
            self.stamp.needs_separator(),
            &line,
        )?;
        self.data.refresh(self.stamp, false).map_err(InsertError::Unconfirmed)?;
        Ok(pos)
    }
}
impl<I: Eq + Hash, T: DeserializeOwned + Serialize> CollectionData<I, T> {
    pub(crate) fn try_update(&self, index: &I, edit: impl Fn(&T) -> Option<T>) -> Result<WriteStatus, String> {
        self.try_write(|_| {
            let mut edits = Vec::new();
            for entry in self.state.read().snapshot.matching(index) {
                if let Some(mut value) = edit(&entry.value) {
                    (self.validate)(&mut value)?;
                    edits.push(Edit {
                        position: entry.metadata,
                        bytes: self.options.encode(&value).map_err(|e| e.to_string())?,
                    });
                }
            }
            if edits.is_empty() {
                return Ok(WriteStatus::Done);
            }
            self.rewrite(edits).map(|()| WriteStatus::Done)
        })
    }
    pub(crate) fn try_write(
        &self,
        write: impl FnOnce(&mut LockedWrite<I, T>) -> Result<WriteStatus, String>,
    ) -> Result<WriteStatus, String> {
        let _guard = match file::try_lock(&self.path) {
            Ok(guard) => guard,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(WriteStatus::Busy),
            Err(e) => return Err(e.to_string()),
        };
        let mut file = self.file.lock();
        if let Err(error) = self.refresh(&mut file, false) {
            return Ok(WriteStatus::LoadFailed(error));
        }
        let saved = write(&mut LockedWrite {
            data: self,
            stamp: &mut file,
        });
        let loaded = self.refresh(&mut file, false);
        let status = saved?;
        loaded?;
        Ok(status)
    }
    fn rewrite(&self, edits: Vec<Edit>) -> Result<(), String> {
        let rewrite = || -> io::Result<()> {
            let mut input = File::open(&self.path)?;
            let mut output = tempfile::NamedTempFile::new_in(self.path.parent().expect("absolute path"))?;
            let mut at = 0;
            let mut len = input.metadata()?.len();
            for Edit { position: pos, bytes } in edits {
                len = len
                    .checked_sub(pos.byte_length)
                    .and_then(|n| n.checked_add(bytes.len() as u64))
                    .ok_or(io::ErrorKind::InvalidData)?;
                let skip = pos.byte_offset - at;
                super::file::copy_bytes(&mut input, &mut output, skip)?;
                use std::io::{Seek, SeekFrom};
                at = pos.byte_offset + pos.byte_length;
                input.seek(SeekFrom::Start(at))?;
                output.write_all(&bytes)?;
            }
            if len > self.options.max_file_bytes {
                return Err(io::Error::other("JSONL file exceeds size limit"));
            }
            io::copy(&mut input, &mut output)?;
            output.as_file().sync_all()?;
            output.persist(&self.path)?;
            Ok(())
        };
        rewrite().map_err(|e| e.to_string())
    }
}
struct Edit {
    position: RecordPosition,
    bytes: Vec<u8>,
}
