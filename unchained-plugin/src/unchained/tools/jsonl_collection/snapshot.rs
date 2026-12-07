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
    /// True until the writer confirms the record. Pending positions are provisional.
    pub pending: bool,
    /// Decoded record.
    pub value: T,
    /// Position at the time of the lookup.
    pub metadata: RecordPosition,
}

/// Ordered records with a duplicate-preserving secondary index.
pub struct Snapshot<I, T> {
    entries: Vec<JsonlEntry<T>>,
    by_index: HashMap<I, Vec<usize>>,
}
impl<I, T> Default for Snapshot<I, T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            by_index: HashMap::new(),
        }
    }
}
impl<I: Eq + Hash, T> Snapshot<I, T> {
    /// Borrow every entry in file order.
    pub fn entries(&self) -> &[JsonlEntry<T>] {
        &self.entries
    }
    /// Borrow only entries with this index value, in file order.
    pub fn matching(&self, index: &I) -> impl DoubleEndedIterator<Item = &JsonlEntry<T>> {
        self.by_index
            .get(index)
            .into_iter()
            .flatten()
            .map(|&n| &self.entries[n])
    }
    /// Values newly present in a replacement, in incoming order. Identity is
    /// caller-defined; each previous occurrence accounts for one incoming occurrence.
    pub(crate) fn additions<'a, K: Eq + Hash + 'a>(
        &'a self,
        incoming: impl Iterator<Item = &'a T> + 'a,
        identity: impl Fn(&'a T) -> K + 'a,
    ) -> impl Iterator<Item = &'a T> + 'a {
        let mut counts = HashMap::new();
        for entry in &self.entries {
            *counts.entry(identity(&entry.value)).or_insert(0usize) += 1;
        }
        incoming.filter(move |value| match counts.get_mut(&identity(value)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
    }
    pub(super) fn extend(&mut self, entries: Vec<JsonlEntry<T>>, indexes: &super::Indexer<I, T>) {
        for entry in entries {
            self.push(entry, indexes);
        }
    }
    pub(super) fn push(&mut self, entry: JsonlEntry<T>, indexes: &super::Indexer<I, T>) {
        let line = self.entries.len();
        indexes(&entry.value, &mut |index| {
            let rows = self.by_index.entry(index).or_default();
            if rows.last() != Some(&line) {
                rows.push(line);
            }
        });
        self.entries.push(entry);
    }
    pub(super) fn detach_pending(&mut self, n: usize, indexes: &super::Indexer<I, T>) -> Vec<JsonlEntry<T>> {
        let tail = self.entries.split_off(self.entries.len() - n);
        for entry in tail.iter().rev() {
            indexes(&entry.value, &mut |index| {
                if let Some(rows) = self.by_index.get_mut(&index) {
                    if rows.last() == Some(&entry.metadata.line_index) {
                        rows.pop();
                    }
                    if rows.is_empty() {
                        self.by_index.remove(&index);
                    }
                }
            });
        }
        tail
    }
}
