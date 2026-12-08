//! Atomic edits of confirmed records under the collection's writer lock.
use super::*;
use std::{fs::File, io};
impl<K: Eq + Hash, I: Eq + Hash, T: DeserializeOwned> Inner<K, I, T> {
    pub(super) fn rewrite_matches(
        &self,
        stamp: &mut FileStamp,
        index: &I,
        edit: impl Fn(&T) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<usize, String> {
        let mut edits = Vec::new();
        let mut remaining_bytes = self.options.max_file_bytes;
        let mut replaced_bytes = 0;
        for entry in self.state.read().confirmed.matching(index) {
            if let Some(bytes) = edit(&entry.value)? {
                let decoded = file::decode(&bytes, self.validate)?;
                if self.policy.key.is_some_and(|key| key(&decoded) != key(&entry.value)) {
                    return Err("update cannot change the record key".into());
                }
                remaining_bytes = remaining_bytes
                    .checked_sub(bytes.len() as u64)
                    .ok_or_else(|| format!("update not confirmed: {}", InsertError::MaxFileBytesExceeded))?;
                replaced_bytes += entry.metadata.byte_length;
                edits.push((entry.metadata, bytes));
            }
        }
        if edits.is_empty() {
            return Ok(0);
        }
        let result = self
            .rewrite(&edits, replaced_bytes, remaining_bytes)
            .map_err(|e| e.to_string());
        // Replacement or directory sync can fail after publication. Read before
        // completing the receipt or allowing the next queued write.
        let refreshed = self.refresh(stamp, result.is_err());
        result
            .and(refreshed)
            .map_err(|e| format!("update not confirmed: {e}"))?;
        Ok(edits.len())
    }
    fn rewrite(
        &self,
        edits: &[(RecordPosition, Vec<u8>)],
        replaced_bytes: u64,
        remaining_bytes: u64,
    ) -> io::Result<()> {
        let mut input = File::open(&self.path)?;
        let meta = input.metadata()?;
        let len = meta.len();
        // Check the final size, not the net growth of a prefix of edits.
        let unchanged = len.checked_sub(replaced_bytes).ok_or(io::ErrorKind::InvalidData)?;
        if unchanged > remaining_bytes {
            return Err(io::Error::other(InsertError::MaxFileBytesExceeded));
        }
        let parent = self.path.parent().expect("absolute path");
        let mut output = tempfile::NamedTempFile::new_in(parent)?;
        file::copy_with_edits(
            &mut input,
            &mut output,
            len,
            edits.iter().map(|(pos, bytes)| (*pos, bytes.as_slice())),
        )?;
        drop(input);
        file::sync_replacement(output.as_file(), Some(&meta))?;
        output.persist(&self.path)?;
        file::sync_parent(parent)
    }
}
