use super::{
    file::{copy_bytes, ends_with_newline, open_data_file, open_lock, sync_parent, FileIdentity},
    pending::{check, position, Pending},
    CollectionData, CollectionState, FileStamp, JsonlCollection, JsonlEntry, RecordPosition, Snapshot,
};
use serde::de::DeserializeOwned;
use std::{
    collections::HashSet,
    fs::File,
    hash::Hash,
    io::{self, BufReader, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::NamedTempFile;

/// Capacity recovery for queued inserts. Only confirmed records can be archived.
pub struct RotationPolicy<T> {
    /// Destination for both recovery passes.
    pub archive: std::path::PathBuf,
    /// Select records to archive first.
    pub expired: fn(&T) -> bool,
    /// If the queue still will not fit, archive a prefix of at least this many
    /// records, or the number of pending inserts that need to append if larger.
    pub minimum_prefix: usize,
}

impl<I: Eq + Hash, T: DeserializeOwned> CollectionData<I, T> {
    pub(super) fn recover_capacity(
        &self,
        stamp: &mut FileStamp,
        source_lock: &File,
        skip: usize,
    ) -> Result<(), RotateError> {
        let Some(policy) = &self.policy.rotation else {
            return Ok(());
        };
        let state = self.state.read();
        let entries = state.snapshot.entries();
        let live = &entries[..entries.len() - state.pending_inserts];
        let end = position(live.last().map(|e| e.metadata), stamp.needs_separator(), 0);
        if !matches!(self.project_appends(&state, skip, end, |_| true), Some((_, false))) {
            return Ok(());
        }
        let (expired, retained): (Vec<_>, Vec<_>) = live.iter().partition(|entry| (policy.expired)(&entry.value));
        let mut prefix = 0;
        let mut bytes = retained.iter().map(|e| e.metadata.byte_length).sum::<u64>();
        loop {
            let rest = &retained[prefix..];
            let separator =
                stamp.needs_separator() && rest.last().is_some_and(|e| e.metadata.line_index + 1 == live.len());
            let end = RecordPosition {
                line_index: rest.len(),
                byte_offset: bytes + u64::from(separator),
                byte_length: 0,
            };
            let Some((count, fits)) = self.project_appends(&state, skip, end, |entry| {
                rest.first()
                    .is_some_and(|first| entry.metadata.line_index >= first.metadata.line_index)
                    && !(policy.expired)(&entry.value)
            }) else {
                return Ok(());
            };
            // Removing a match can turn a duplicate into an append.
            let required = policy.minimum_prefix.max(count).min(retained.len());
            if fits && (prefix == 0 || required <= prefix) {
                break;
            }
            if required <= prefix {
                return Ok(());
            }
            bytes -= retained[prefix..required]
                .iter()
                .map(|e| e.metadata.byte_length)
                .sum::<u64>();
            prefix = required;
        }
        let selected = expired
            .into_iter()
            .chain(retained.into_iter().take(prefix))
            .map(|e| e.metadata)
            .collect::<Vec<_>>();
        if selected.is_empty() {
            return Ok(());
        }
        if let Some(error) = &state.rotation_error {
            return Err(io::Error::other(error.clone()).into());
        }
        drop(state);
        self.rotate_selected(stamp, source_lock, &policy.archive, selected)?;
        if prefix != 0 {
            log::warn!(
                "Archived the first {prefix} unexpired records from {} to make room",
                self.path.display()
            );
        }
        Ok(())
    }

    fn rotate_selected(
        &self,
        stamp: &mut FileStamp,
        source_lock: &File,
        destination: &Path,
        mut selected: Vec<RecordPosition>,
    ) -> Result<usize, RotateError> {
        let source = &self.path;
        let dest = std::path::absolute(destination)?;
        for path in [source, &dest] {
            if path.file_name().is_none() || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lock")) {
                return Err(io::Error::other("expected a data file, not a directory or sidecar path").into());
            }
        }
        if selected.is_empty() {
            return Ok(0);
        }

        let dest_lock = open_lock(&dest)?;
        if FileIdentity::of(source_lock, &source_lock.metadata()?)?
            == FileIdentity::of(&dest_lock, &dest_lock.metadata()?)?
        {
            return Err(io::Error::other("source and destination use the same sidecar").into());
        }
        dest_lock.try_lock().map_err(io::Error::from)?;
        let source_parent = source.parent().unwrap();
        let dest_parent = dest.parent().unwrap();
        let input = File::open(source)?;
        let mut archive = NamedTempFile::new_in(dest_parent)?;
        if let Some(mut old) = open_data_file(&dest)? {
            if FileIdentity::of(&input, &input.metadata()?)? == FileIdentity::of(&old, &old.metadata()?)? {
                return Err(io::Error::other("source and destination refer to the same file").into());
            }
            let end = io::copy(&mut old, &mut archive)?;
            if !ends_with_newline(&mut old, end)? {
                archive.write_all(b"\n")?;
            }
        }
        let mut input = BufReader::new(input);
        // Keep archive order (expired, then prefix); partition the source in file order.
        let unterminated = stamp.needs_separator().then(|| self.last_position()).flatten();
        let mut offset = 0;
        let mut separator = false;
        for pos in &selected {
            if separator {
                archive.write_all(b"\n")?;
            }
            if offset != pos.byte_offset {
                input.seek(SeekFrom::Start(pos.byte_offset))?;
            }
            copy_bytes(&mut input, &mut archive, pos.byte_length)?;
            offset = pos.byte_offset + pos.byte_length;
            separator = Some(*pos) == unterminated;
        }
        selected.sort_unstable_by_key(|pos| pos.line_index);
        input.rewind()?;
        let mut retained = NamedTempFile::new_in(source_parent)?;
        let mut offset = 0;
        for pos in &selected {
            copy_bytes(&mut input, &mut retained, pos.byte_offset - offset)?;
            offset = pos.byte_offset + pos.byte_length;
            input.seek(SeekFrom::Start(offset))?;
        }
        io::copy(&mut input, &mut retained)?;
        drop(input);
        archive.as_file().sync_all()?;
        retained.as_file().sync_all()?;
        archive.persist(&dest).map_err(|e| e.error)?;
        let finish = || -> Result<(), RotateError> {
            sync_parent(dest_parent).map_err(RotateError::Archived)?;
            #[cfg(test)]
            if self
                .fail_remove_after_archive
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                return Err(RotateError::Archived(io::Error::other(
                    "injected source replacement failure",
                )));
            }
            retained.persist(source).map_err(|e| RotateError::Archived(e.error))?;
            self.refresh(stamp, true)
                .map_err(|e| RotateError::Moved(io::Error::other(e)))?;
            sync_parent(source_parent).map_err(RotateError::Moved)
        };
        finish().inspect_err(|error| {
            self.state.write().rotation_error = Some(format!("automatic rotation disabled: {error}"));
        })?;
        Ok(selected.len())
    }
}

impl<I: Eq + Hash, T: DeserializeOwned> CollectionData<I, T> {
    // Reserve for inserts across edits without running user edits out of FIFO order.
    fn project_appends(
        &self,
        state: &CollectionState<I, T>,
        skip: usize,
        mut end: RecordPosition,
        retained: impl Fn(&JsonlEntry<T>) -> bool,
    ) -> Option<(usize, bool)> {
        let mut pending = state
            .snapshot
            .entries()
            .iter()
            .rev()
            .take(state.pending_inserts)
            .rev()
            .skip(skip);
        let mut count = 0;
        let mut fits = true;
        let mut appended = Snapshot::default();
        let mut edited_live = HashSet::new();
        let mut edited_appended = HashSet::new();
        for op in state.pending.iter().skip(skip) {
            let line = match op {
                Pending::Insert { line, .. } => line,
                Pending::Update { index, .. } => {
                    if self.policy.equivalent.is_some() {
                        // Don't assume that a match survives a queued edit to its index.
                        edited_live.extend(
                            state
                                .snapshot
                                .matching(index)
                                .take_while(|e| !e.pending)
                                .map(|e| e.metadata.line_index),
                        );
                        edited_appended.extend(appended.matching(index.as_ref()).map(|e| e.metadata.line_index));
                    }
                    continue;
                }
            };
            let value = &pending.next().expect("one entry per pending insert").value;
            if self
                .equivalent_position(
                    &state.snapshot,
                    value,
                    &appended,
                    |e| !edited_live.contains(&e.metadata.line_index) && retained(e),
                    |e| !edited_appended.contains(&e.metadata.line_index),
                )
                .is_some()
                || check(self.options, position(None, false, line.len() as u64)).is_err()
            {
                continue;
            }
            count += 1;
            end.byte_length = line.len() as u64;
            fits &= check(self.options, end).is_ok();
            if self.policy.equivalent.is_some() && !self.index_append(&mut appended, line, end) {
                return None;
            }
            end = position(Some(end), false, 0);
        }
        Some((count, fits))
    }
}

/// Which files were published before a rotation failed.
#[derive(Debug)]
pub enum RotateError {
    /// Neither data file was replaced.
    Rejected(io::Error),
    /// The destination was replaced; the source still contains the originals.
    Archived(io::Error),
    /// Both replacements succeeded, but synchronization or snapshot refresh failed.
    Moved(io::Error),
}

impl std::fmt::Display for RotateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(e) => write!(f, "rotation rejected: {e}"),
            Self::Archived(e) => write!(f, "records archived but not removed: {e}"),
            Self::Moved(e) => write!(f, "records moved but not confirmed: {e}"),
        }
    }
}
impl std::error::Error for RotateError {}
impl From<io::Error> for RotateError {
    fn from(e: io::Error) -> Self {
        Self::Rejected(e)
    }
}

pub(super) fn rotate<I: Eq + Hash, T: DeserializeOwned>(
    collection: &JsonlCollection<I, T>,
    destination: &Path,
    mut predicate: impl FnMut(&JsonlEntry<T>) -> bool,
) -> Result<usize, RotateError> {
    let data = &collection.inner;
    let source_lock = super::file::try_lock(&data.path)?;
    let mut stamp = data.file.lock();
    data.refresh(&mut stamp, false).map_err(io::Error::other)?;
    let selected = data
        .state
        .read()
        .snapshot
        .entries()
        .iter()
        .filter(|e| !e.pending && predicate(e))
        .map(|e| e.metadata)
        .collect();
    data.rotate_selected(&mut stamp, &source_lock, destination, selected)
}
