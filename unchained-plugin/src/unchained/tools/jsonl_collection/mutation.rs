//! Atomic edits of confirmed records under the collection's writer lock.
use super::*;
use std::{
    fs::File,
    io::{self, Seek, SeekFrom, Write},
};
impl<I: Eq + Hash, T: DeserializeOwned> CollectionData<I, T> {
    pub(super) fn rewrite_matches(
        &self,
        stamp: &mut FileStamp,
        index: &I,
        edit: impl Fn(&T) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<usize, String> {
        let mut edits = Vec::new();
        let mut remaining_bytes = self.options.max_file_bytes;
        let mut replaced_bytes = 0;
        for entry in self.state.read().snapshot.matching_confirmed(index) {
            if let Some(bytes) = edit(&entry.value)? {
                file::decode(&bytes, self.validate)?;
                remaining_bytes = remaining_bytes
                    .checked_sub(bytes.len() as u64)
                    .ok_or_else(|| format!("update not confirmed: {}", InsertError::MaxFileBytesExceeded))?;
                replaced_bytes += entry.metadata.byte_length;
                edits.push(Edit {
                    position: entry.metadata,
                    bytes,
                });
            }
        }
        let count = edits.len();
        if count == 0 {
            return Ok(0);
        }
        let result = self.rewrite(edits, replaced_bytes, remaining_bytes);
        // Replacement or directory sync can fail after publication. Read before
        // completing the receipt or allowing the next queued write.
        let refreshed = self.refresh(stamp, result.is_err());
        result?;
        refreshed.map_err(|e| format!("update not confirmed: {e}"))?;
        Ok(count)
    }
    fn rewrite(&self, edits: Vec<Edit>, replaced_bytes: u64, remaining_bytes: u64) -> Result<(), String> {
        let rewrite = || -> io::Result<()> {
            let mut input = File::open(&self.path)?;
            let meta = input.metadata()?;
            let len = meta.len();
            // Check the final size, not the net growth of a prefix of edits.
            let unchanged = len.checked_sub(replaced_bytes).ok_or(io::ErrorKind::InvalidData)?;
            if unchanged > remaining_bytes {
                return Err(io::Error::other(InsertError::MaxFileBytesExceeded));
            }
            let last = edits.last().expect("nonempty edits").position;
            let tail = len
                .checked_sub(last.byte_offset + last.byte_length)
                .ok_or(io::ErrorKind::InvalidData)?;
            let parent = self.path.parent().expect("absolute path");
            let mut output = tempfile::NamedTempFile::new_in(parent)?;
            let mut at = 0;
            for span in edits.chunk_by(|a, b| a.position.byte_offset + a.position.byte_length == b.position.byte_offset)
            {
                file::copy_bytes(&mut input, &mut output, span[0].position.byte_offset - at)?;
                for edit in span {
                    output.write_all(&edit.bytes)?;
                }
                let last = span[span.len() - 1].position;
                at = last.byte_offset + last.byte_length;
                input.seek(SeekFrom::Start(at))?;
            }
            file::copy_bytes(&mut input, &mut output, tail)?;
            drop(input);
            file::sync_replacement(output.as_file(), Some(&meta))?;
            output.persist(&self.path)?;
            file::sync_parent(parent)
        };
        rewrite().map_err(|e| format!("update not confirmed: {e}"))
    }
}
struct Edit {
    position: RecordPosition,
    bytes: Vec<u8>,
}
