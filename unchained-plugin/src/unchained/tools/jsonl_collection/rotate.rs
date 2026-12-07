use super::{
    file::{
        copy_bytes, ends_with_newline, open_append, open_data_file, open_lock, sync_parent, sync_replacement,
        FileIdentity,
    },
    has_lock_suffix,
    pending::{check, position, Pending},
    CollectionData, FileStamp, JsonlCollection, JsonlEntry, RecordPosition, Snapshot,
};
use serde::de::DeserializeOwned;
use std::{
    collections::HashMap,
    fs::File,
    hash::Hash,
    io::{self, BufReader, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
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
    pub(super) fn recover_capacity(&self, stamp: &mut FileStamp, source_lock: &File) -> Result<(), RotateError> {
        let Some(policy) = &self.policy.rotation else {
            return Ok(());
        };
        let state = self.state.read();
        let live = state.snapshot.confirmed();
        // Edits after the last insert cannot change append demand.
        let queue_end = state
            .pending
            .iter()
            .rposition(|op| matches!(op, Pending::Insert { .. }))
            .expect("capacity recovery starts at an insert")
            + 1;
        let ops = || state.pending.iter().take(queue_end).enumerate();
        // Cache query keys and decoded append candidates across prefix trials.
        let mut keys = Vec::new();
        keys.resize_with(self.policy.equivalent.map_or(0, |_| queue_end), || None);
        // Once expired rows are excluded, a prefix keeps a match iff it keeps the last match.
        let mut last_matches = vec![None; keys.len()];
        let mut candidates = Snapshot::<I, std::sync::Arc<T>>::default();
        // Cutoffs are stable across trials; zero marks candidates not appended in this trial.
        let mut active_until = vec![0; keys.len()];
        let mut candidate_cutoffs = vec![usize::MAX; keys.len()];
        // Discovery order can differ from queue order. Zero means not yet decoded.
        let mut discovered_at = vec![0; keys.len()];
        let mut predecessors = vec![(0, Vec::new()); keys.len()];
        let mut compared_for = vec![usize::MAX; keys.len()];
        // A confirmed match is usable only before the first edit to any of its indexes.
        let mut edited_live = Vec::new();
        let mut edits = HashMap::<&I, Vec<usize>>::new();
        if self.policy.equivalent.is_some() {
            for (i, op) in ops() {
                if let Pending::Update { index, .. } = op {
                    edits.entry(index.as_ref()).or_default().push(i);
                }
            }
            for (&index, positions) in &edits {
                for entry in state.snapshot.matching_confirmed(index) {
                    if edited_live.is_empty() {
                        edited_live.resize(live.len(), usize::MAX);
                    }
                    let row = entry.metadata.line_index;
                    edited_live[row] = edited_live[row].min(positions[0]);
                }
            }
        }
        // Reserve across edits without running their callbacks out of FIFO order.
        let mut project = |first, expires: Option<&[bool]>| {
            let equivalent = self.policy.equivalent;
            let mut pending = state.snapshot.pending().iter();
            active_until.fill(0);
            let (mut count, mut bytes) = (0, 0);
            for (i, op) in ops() {
                let Pending::Insert { line, decoded } = op else {
                    continue;
                };
                let value = &pending.next().expect("one entry per pending insert").value;
                let metadata = position(None, false, line.len() as u64);
                if check(self.options, metadata).is_err() {
                    continue;
                }
                if let Some(eq) = equivalent {
                    let keys = keys[i].get_or_insert_with(|| {
                        let mut keys = Vec::new();
                        (self.indexes)(value, &mut |key| keys.push(key));
                        keys
                    });
                    let confirmed = |key| {
                        state.snapshot.matching_confirmed(key).filter(|e| {
                            let row = e.metadata.line_index;
                            expires.is_none_or(|expires| !expires[row])
                                && edited_live.get(row).is_none_or(|&edit| i < edit)
                        })
                    };
                    let has_confirmed = if expires.is_some() {
                        last_matches[i]
                            .get_or_insert_with(|| {
                                keys.iter()
                                    .filter_map(|key| {
                                        confirmed(key)
                                            .rev()
                                            .find(|e| eq(&e.value, value))
                                            .map(|e| e.metadata.line_index)
                                    })
                                    .max()
                            })
                            .is_some_and(|last| last >= first)
                    } else {
                        keys.iter().any(|key| confirmed(key).any(|e| eq(&e.value, value)))
                    };
                    if has_confirmed {
                        continue;
                    }
                    let has_predecessor = if expires.is_some() {
                        let (scanned, matches) = &mut predecessors[i];
                        // Only scan newly decoded candidates. Keep equivalent predecessors even
                        // if inactive now; FIFO replay decides eligibility in each trial.
                        for key in keys.iter() {
                            for e in candidates
                                .matching_confirmed(key)
                                .rev()
                                .take_while(|e| discovered_at[e.metadata.line_index] > *scanned)
                            {
                                let row = e.metadata.line_index;
                                if row < i && compared_for[row] != i {
                                    // Shared keys can expose the same pair more than once.
                                    compared_for[row] = i;
                                    if eq(e.value.as_ref(), value) {
                                        matches.push(row);
                                    }
                                }
                            }
                        }
                        *scanned = candidates.entries().len();
                        matches.iter().any(|&row| i < active_until[row])
                    } else {
                        keys.iter().any(|key| {
                            candidates
                                .matching_confirmed(key)
                                .any(|e| i < active_until[e.metadata.line_index] && eq(e.value.as_ref(), value))
                        })
                    };
                    if has_predecessor {
                        continue;
                    }
                    if discovered_at[i] == 0 {
                        self.index_append(
                            &mut candidates,
                            decoded.as_ref().expect("decoded equivalent candidate").clone(),
                            RecordPosition {
                                line_index: i,
                                ..metadata
                            },
                            |key| {
                                // Only edits after insertion can invalidate this candidate.
                                if let Some(&edit) = edits
                                    .get(key)
                                    .and_then(|positions| positions.get(positions.partition_point(|&edit| edit <= i)))
                                {
                                    candidate_cutoffs[i] = candidate_cutoffs[i].min(edit);
                                }
                            },
                        );
                        discovered_at[i] = candidates.entries().len();
                    }
                    active_until[i] = candidate_cutoffs[i];
                }
                count += 1;
                bytes += metadata.byte_length;
            }
            (count, bytes)
        };
        let fits = |end: RecordPosition, count, bytes| {
            count == 0
                || (count <= self.options.max_entries.saturating_sub(end.line_index)
                    && bytes <= self.options.max_file_bytes.saturating_sub(end.byte_offset))
        };
        let end = position(live.last().map(|e| e.metadata), stamp.needs_separator(), 0);
        let (count, bytes) = project(0, None);
        if fits(end, count, bytes) {
            return Ok(());
        }
        let mut expires = vec![false; live.len()];
        let (expired, retained): (Vec<_>, Vec<_>) = live.iter().partition(|entry| {
            let expired = (policy.expired)(&entry.value);
            expires[entry.metadata.line_index] = expired;
            expired
        });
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
            let first = rest.first().map_or(live.len(), |entry| entry.metadata.line_index);
            let (count, append_bytes) = project(first, Some(&expires));
            // Removing a match can turn a duplicate into an append.
            let required = policy.minimum_prefix.max(count).min(retained.len());
            if fits(end, count, append_bytes) && (prefix == 0 || required <= prefix) {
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
        let dest = rotation_destination(&self.path, &policy.archive)?;
        self.rotate_selected(stamp, source_lock, &dest, selected, true)?;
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
        dest: &Path,
        mut selected: Vec<RecordPosition>,
        require_append: bool,
    ) -> Result<usize, RotateError> {
        let source = &self.path;
        if selected.is_empty() {
            return Ok(0);
        }

        if require_append {
            // Probe without creating a file. Close the handle before replacing it.
            drop(open_append(source, false)?);
        }

        let dest_lock = open_lock(dest)?;
        if FileIdentity::of(source_lock, &source_lock.metadata()?)?
            == FileIdentity::of(&dest_lock, &dest_lock.metadata()?)?
        {
            return Err(io::Error::other("source and destination use the same sidecar").into());
        }
        dest_lock.try_lock().map_err(io::Error::from)?;
        let source_parent = source.parent().unwrap();
        let dest_parent = dest.parent().unwrap();
        let input = File::open(source)?;
        let source_meta = input.metadata()?;
        let mut archive = NamedTempFile::new_in(dest_parent)?;
        let archive_meta = if let Some(mut old) = open_data_file(dest)? {
            let meta = old.metadata()?;
            if FileIdentity::of(&input, &source_meta)? == FileIdentity::of(&old, &meta)? {
                return Err(io::Error::other("source and destination refer to the same file").into());
            }
            let end = io::copy(&mut old, &mut archive)?;
            if !ends_with_newline(&mut old, end)? {
                archive.write_all(b"\n")?;
            }
            Some(meta)
        } else {
            None
        };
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
        for span in selected.chunk_by(|a, b| a.byte_offset + a.byte_length == b.byte_offset) {
            copy_bytes(&mut input, &mut retained, span[0].byte_offset - offset)?;
            let last = span[span.len() - 1];
            offset = last.byte_offset + last.byte_length;
            input.seek(SeekFrom::Start(offset))?;
        }
        io::copy(&mut input, &mut retained)?;
        drop(input);
        sync_replacement(archive.as_file(), archive_meta.as_ref())?;
        sync_replacement(retained.as_file(), Some(&source_meta))?;
        if require_append {
            // The same mode can grant different access on the replacement inode.
            drop(open_append(retained.path(), false)?);
        }
        archive.persist(dest).map_err(|e| e.error)?;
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
    let dest = rotation_destination(&data.path, destination)?;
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
    data.rotate_selected(&mut stamp, &source_lock, &dest, selected, false)
}

fn rotation_destination(source: &Path, destination: &Path) -> io::Result<PathBuf> {
    let dest = std::path::absolute(destination)?;
    for path in [source, &dest] {
        if path.file_name().is_none_or(has_lock_suffix) {
            return Err(io::Error::other(
                "expected a data file, not a directory or sidecar path",
            ));
        }
    }
    Ok(dest)
}
