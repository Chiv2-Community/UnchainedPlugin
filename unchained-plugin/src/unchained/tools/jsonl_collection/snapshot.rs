use std::{collections::HashMap, hash::Hash};
/// Zero-based coordinates in the current file; length includes any line ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordPosition {
    /// Zero-based line number.
    pub line_index: usize,
    /// Offset of the first byte from the start of the file.
    pub byte_offset: u64,
    /// Bytes occupied on disk, including the line ending if present.
    pub byte_length: u64,
}
/// A decoded record and its location in the snapshot that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonlEntry<T> {
    /// Decoded record.
    pub value: T,
    /// Position at the time of the lookup.
    pub metadata: RecordPosition,
}

/// Ordered records with a duplicate-preserving secondary index.
pub struct Snapshot<I, T> {
    entries: Vec<JsonlEntry<T>>,
    by_key: HashMap<I, Vec<usize>>,
}
impl<I, T> Default for Snapshot<I, T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            by_key: HashMap::new(),
        }
    }
}
impl<I: Eq + Hash, T> Snapshot<I, T> {
    /// Borrow every entry in file order.
    pub fn entries(&self) -> &[JsonlEntry<T>] {
        &self.entries
    }
    /// Borrow only entries with this key, in file order.
    pub fn matching(&self, key: &I) -> impl DoubleEndedIterator<Item = &JsonlEntry<T>> {
        self.by_key.get(key).into_iter().flatten().map(|&n| &self.entries[n])
    }
    pub(crate) fn extend(&mut self, entries: Vec<JsonlEntry<T>>, key: fn(&T) -> I) {
        for entry in entries {
            self.by_key
                .entry(key(&entry.value))
                .or_default()
                .push(self.entries.len());
            self.entries.push(entry);
        }
    }
}
