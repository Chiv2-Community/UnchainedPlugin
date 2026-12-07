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

/// Borrowed lookup result. Results from a single lookup share one snapshot read lock.
/// Drop all results before calling back into the collection, waiting for persistence, or awaiting.
#[must_use]
pub struct EntryRef<'a, I, T> {
    snapshot: std::rc::Rc<parking_lot::MappedRwLockReadGuard<'a, Snapshot<I, T>>>,
    line: usize,
}
impl<I, T> std::ops::Deref for EntryRef<'_, I, T> {
    type Target = JsonlEntry<T>;
    fn deref(&self) -> &Self::Target {
        &self.snapshot.entries[self.line]
    }
}
impl<I, T: std::fmt::Debug> std::fmt::Debug for EntryRef<'_, I, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, f)
    }
}
impl<'a, I, T> EntryRef<'a, I, T> {
    pub(super) fn at(
        snapshot: &std::rc::Rc<parking_lot::MappedRwLockReadGuard<'a, Snapshot<I, T>>>,
        entry: &JsonlEntry<T>,
    ) -> Self {
        Self {
            snapshot: snapshot.clone(),
            line: entry.metadata.line_index,
        }
    }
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
    pub(super) fn extend(&mut self, entries: Vec<JsonlEntry<T>>, index_of: fn(&T) -> I) {
        for entry in entries {
            self.push(entry, index_of);
        }
    }
    pub(super) fn push(&mut self, entry: JsonlEntry<T>, index_of: fn(&T) -> I) {
        self.by_index
            .entry(index_of(&entry.value))
            .or_default()
            .push(self.entries.len());
        self.entries.push(entry);
    }
    pub(super) fn detach_pending(&mut self, n: usize, index_of: fn(&T) -> I) -> Vec<JsonlEntry<T>> {
        let tail = self.entries.split_off(self.entries.len() - n);
        for entry in tail.iter().rev() {
            let index = index_of(&entry.value);
            let rows = self.by_index.get_mut(&index).unwrap();
            rows.pop();
            if rows.is_empty() {
                self.by_index.remove(&index);
            }
        }
        tail
    }
}
