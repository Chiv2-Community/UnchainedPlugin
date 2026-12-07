//! Atomic edits of confirmed records under the collection's writer lock.
use super::*;
use std::{
    fs::File,
    io::{self, Write},
};
/// Reconciled source protected by its sidecar lock.
pub(super) struct LockedWrite<'a, I, T> {
    pub(super) data: &'a CollectionData<I, T>,
    pub(super) stamp: &'a mut FileStamp,
}
impl<I: Eq + Hash, T: DeserializeOwned> CollectionData<I, T> {
    pub(super) fn rewrite_matches(
        &self,
        index: &I,
        edit: impl Fn(&T) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<usize, String> {
        let mut edits = Vec::new();
        for entry in self.state.read().snapshot.matching(index).filter(|e| !e.pending) {
            if let Some(bytes) = edit(&entry.value)? {
                edits.push(Edit {
                    position: entry.metadata,
                    bytes,
                });
            }
        }
        let count = edits.len();
        if count != 0 {
            self.rewrite(edits)?;
        }
        Ok(count)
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
