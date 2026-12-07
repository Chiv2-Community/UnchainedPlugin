use itertools::Itertools;
use std::{
    collections::{hash_map::Entry, HashMap, VecDeque},
    hash::Hash,
};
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
    by_index: HashMap<I, VecDeque<usize>>,
    pending_by_index: HashMap<I, VecDeque<usize>>,
    // Pending index rows stay stable when a completed prefix is discarded.
    pending_base: usize,
}
impl<I, T> Default for Snapshot<I, T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            by_index: HashMap::new(),
            pending_by_index: HashMap::new(),
            pending_base: 0,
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
        self.matching_confirmed(index).chain(
            self.pending_by_index
                .get(index)
                .into_iter()
                .flatten()
                .map(|&n| &self.entries[n - self.pending_base]),
        )
    }
    /// Values newly present in a replacement, in incoming order. Identity is
    /// caller-defined; each previous occurrence accounts for one incoming occurrence.
    pub fn additions<'a, K: Eq + Hash + 'a>(
        &'a self,
        incoming: impl Iterator<Item = &'a T> + 'a,
        identity: impl Fn(&'a T) -> K + 'a,
    ) -> impl Iterator<Item = &'a T> + 'a {
        let mut counts = self.entries.iter().counts_by(|entry| identity(&entry.value));
        incoming.filter(move |value| match counts.get_mut(&identity(value)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
    }
    pub(super) fn matching_confirmed(&self, index: &I) -> impl DoubleEndedIterator<Item = &JsonlEntry<T>> {
        self.by_index
            .get(index)
            .into_iter()
            .flatten()
            .map(|&n| &self.entries[n])
    }
    pub(super) fn extend(&mut self, entries: Vec<JsonlEntry<T>>, indexes: &super::Indexer<I, T>) {
        for entry in entries {
            self.push(entry, indexes);
        }
    }
    pub(super) fn push(&mut self, entry: JsonlEntry<T>, indexes: &(impl Fn(&T, &mut dyn FnMut(I)) + ?Sized)) {
        let (line, by_index) = if entry.pending {
            (self.entries.len() + self.pending_base, &mut self.pending_by_index)
        } else {
            (self.entries.len(), &mut self.by_index)
        };
        indexes(&entry.value, &mut |index| {
            let rows = by_index.entry(index).or_default();
            if rows.back() != Some(&line) {
                rows.push_back(line);
            }
        });
        self.entries.push(entry);
    }
    pub(super) fn detach_pending(&mut self, n: usize) -> Vec<JsonlEntry<T>> {
        self.pending_by_index.clear();
        self.pending_base = 0;
        self.entries.split_off(self.entries.len() - n)
    }
    pub(super) fn discard_pending(&mut self, pending: usize, count: usize, indexes: &super::Indexer<I, T>) {
        let start = self.entries.len() - pending;
        let end = start + count;
        if end == self.entries.len() {
            self.entries.truncate(start);
            self.pending_by_index.clear();
            self.pending_base = 0;
            return;
        }
        let bytes = self.entries[end].metadata.byte_offset - self.entries[start].metadata.byte_offset;
        for (line, entry) in self.entries.drain(start..end).enumerate() {
            let row = start + line + self.pending_base;
            indexes(&entry.value, &mut |index| {
                if let Entry::Occupied(mut bucket) = self.pending_by_index.entry(index) {
                    if bucket.get().front() == Some(&row) {
                        bucket.get_mut().pop_front();
                    }
                    if bucket.get().is_empty() {
                        bucket.remove();
                    }
                }
            });
        }
        self.pending_base += count;
        for entry in &mut self.entries[start..] {
            entry.metadata.line_index -= count;
            entry.metadata.byte_offset -= bytes;
        }
    }
}
