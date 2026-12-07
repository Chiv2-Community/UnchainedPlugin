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
    pending_len: usize,
    // Pending rows are relative to the tail, with a base that advances as rows complete.
    pending_base: usize,
}
impl<I, T> Default for Snapshot<I, T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            by_index: HashMap::new(),
            pending_by_index: HashMap::new(),
            pending_len: 0,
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
                .map(|&n| &self.pending()[n - self.pending_base]),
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
    pub(super) fn confirmed(&self) -> &[JsonlEntry<T>] {
        &self.entries[..self.entries.len() - self.pending_len]
    }
    pub(super) fn pending(&self) -> &[JsonlEntry<T>] {
        &self.entries[self.confirmed().len()..]
    }
    pub(super) fn extend(&mut self, entries: Vec<JsonlEntry<T>>, indexes: &super::Indexer<I, T>) {
        for entry in entries {
            self.push(entry, indexes);
        }
    }
    pub(super) fn push(&mut self, entry: JsonlEntry<T>, mut indexes: impl FnMut(&T, &mut dyn FnMut(I))) {
        let (line, by_index) = if entry.pending {
            (self.pending_base + self.pending_len, &mut self.pending_by_index)
        } else {
            (self.entries.len(), &mut self.by_index)
        };
        indexes(&entry.value, &mut |index| {
            let rows = by_index.entry(index).or_default();
            if rows.back() != Some(&line) {
                rows.push_back(line);
            }
        });
        self.pending_len += usize::from(entry.pending);
        self.entries.push(entry);
    }
    pub(super) fn with_confirmed(&mut self, update: impl FnOnce(&mut Self)) {
        if self.pending_len == 0 {
            update(self);
            return;
        }
        // Keep the observer's snapshot confirmed-only without rebuilding the pending index.
        let mut tail = self.entries.split_off(self.confirmed().len());
        let by_index = std::mem::take(&mut self.pending_by_index);
        let base = std::mem::take(&mut self.pending_base);
        self.pending_len = 0;
        update(self);
        self.pending_by_index = by_index;
        self.pending_base = base;
        self.pending_len = tail.len();
        self.entries.append(&mut tail);
    }
    pub(super) fn rebase_pending(&mut self, separator: bool) {
        let start = self.confirmed().len();
        let (confirmed, pending) = self.entries.split_at_mut(start);
        let Some((first, rest)) = pending.split_first_mut() else {
            return;
        };
        let mut pos = super::pending::position(
            confirmed.last().map(|e| e.metadata),
            separator,
            first.metadata.byte_length,
        );
        // Enqueue projects a contiguous tail, and reconciliation only removes prefixes.
        if pos == first.metadata {
            return;
        }
        first.metadata = pos;
        for entry in rest {
            pos = super::pending::position(Some(pos), false, entry.metadata.byte_length);
            entry.metadata = pos;
        }
    }
    pub(super) fn discard_pending(&mut self, count: usize, indexes: &super::Indexer<I, T>) {
        if count == 0 {
            return;
        }
        let start = self.confirmed().len();
        let end = start + count;
        self.pending_len -= count;
        if end == self.entries.len() {
            self.entries.truncate(start);
            self.pending_by_index.clear();
            self.pending_base = 0;
            return;
        }
        for (line, entry) in self.entries.drain(start..end).enumerate() {
            let row = line + self.pending_base;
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
    }
}
