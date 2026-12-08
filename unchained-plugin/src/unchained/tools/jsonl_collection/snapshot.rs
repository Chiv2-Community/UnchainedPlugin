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

/// Read-only view in file order. Observers see only confirmed records.
pub struct Snapshot<'a, K, I, T> {
    pub(super) key_of: Option<fn(&T) -> K>,
    pub(super) by_key: &'a HashMap<K, usize>,
    pub(super) confirmed: &'a Rows<I, T>,
    pub(super) pending: Option<&'a Rows<I, T>>,
}
impl<K: Eq + Hash, I: Eq + Hash, T> Snapshot<'_, K, I, T> {
    /// First confirmed row with this primary key in the current file.
    pub fn confirmed_by_key(&self, key: &K) -> Option<&JsonlEntry<T>> {
        self.by_key.get(key).map(|&i| &self.confirmed.entries[i])
    }

    /// First confirmed row for this key, or the earliest queued insert if none is saved.
    pub fn get_by_key(&self, key: &K) -> Option<&JsonlEntry<T>> {
        self.confirmed_by_key(key).or_else(|| {
            let key_of = self.key_of?;
            self.pending?.entries.iter().find(|entry| key_of(&entry.value) == *key)
        })
    }

    /// Iterate over confirmed records followed by locally queued inserts.
    pub fn entries(&self) -> impl DoubleEndedIterator<Item = &JsonlEntry<T>> {
        self.confirmed
            .entries
            .iter()
            .chain(self.pending.into_iter().flat_map(|rows| &rows.entries))
    }
    /// Borrow only entries with this index value, in file order.
    pub fn matching<'a>(&'a self, index: &I) -> impl DoubleEndedIterator<Item = &'a JsonlEntry<T>> {
        self.confirmed
            .matching(index)
            .chain(self.pending.map(|rows| rows.matching(index)).into_iter().flatten())
    }
    /// Values newly present in a replacement, in incoming order. Identity is
    /// caller-defined; each previous occurrence accounts for one incoming occurrence.
    pub fn additions<'a, Id: Eq + Hash + 'a>(
        &'a self,
        incoming: impl Iterator<Item = &'a T> + 'a,
        identity: impl Fn(&'a T) -> Id + 'a,
    ) -> impl Iterator<Item = &'a T> + 'a {
        let mut counts = self.entries().counts_by(|entry| identity(&entry.value));
        incoming.filter(move |value| match counts.get_mut(&identity(value)) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        })
    }
}

pub(super) struct Rows<I, T> {
    pub(super) entries: Vec<JsonlEntry<T>>,
    by_index: HashMap<I, VecDeque<usize>>,
    // Stable row numbers avoid reindexing the queue when a prefix completes.
    base: usize,
}
impl<I, T> Default for Rows<I, T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            by_index: HashMap::new(),
            base: 0,
        }
    }
}
impl<I: Eq + Hash, T> Rows<I, T> {
    pub(super) fn matching(&self, index: &I) -> impl DoubleEndedIterator<Item = &JsonlEntry<T>> {
        self.by_index
            .get(index)
            .into_iter()
            .flatten()
            .map(|&n| &self.entries[n - self.base])
    }
    pub(super) fn push(&mut self, entry: JsonlEntry<T>, mut indexes: impl FnMut(&T, &mut dyn FnMut(I))) {
        let line = self.base + self.entries.len();
        indexes(&entry.value, &mut |index| {
            let rows = self.by_index.entry(index).or_default();
            if rows.back() != Some(&line) {
                rows.push_back(line);
            }
        });
        self.entries.push(entry);
    }
    pub(super) fn rebase_pending(&mut self, mut last: Option<RecordPosition>, separator: bool) {
        for (i, entry) in self.entries.iter_mut().enumerate() {
            let pos = super::pending::position(last, i == 0 && separator, entry.metadata.byte_length);
            // The pending tail is contiguous, so the remaining positions are already right.
            if pos == entry.metadata {
                break;
            }
            entry.metadata = pos;
            last = Some(pos);
        }
    }
    pub(super) fn discard_pending(&mut self, count: usize, indexes: &super::Indexer<I, T>) {
        if count == 0 {
            return;
        }
        if count == self.entries.len() {
            self.entries.clear();
            self.by_index.clear();
            self.base = 0;
            return;
        }
        for (line, entry) in self.entries.drain(..count).enumerate() {
            let row = line + self.base;
            indexes(&entry.value, &mut |index| {
                if let Entry::Occupied(mut bucket) = self.by_index.entry(index) {
                    if bucket.get().front() == Some(&row) {
                        bucket.get_mut().pop_front();
                    }
                    if bucket.get().is_empty() {
                        bucket.remove();
                    }
                }
            });
        }
        self.base += count;
    }
}
