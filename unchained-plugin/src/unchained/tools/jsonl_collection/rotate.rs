use super::{
    file::{
        copy_bytes, ends_with_newline, open_append, open_data_file, open_lock, sync_parent, sync_replacement,
        FileIdentity,
    },
    has_lock_suffix,
    pending::Pending,
    CollectionState, FileStamp, Inner, JsonlCollection, JsonlEntry, RecordPosition,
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

// Precompute which records can satisfy each queued insert. Prefix trials then replay
// only the FIFO append decisions, without calling the indexer or equivalence predicate.
#[derive(Default)]
struct PlannedInsert {
    bytes: u64,
    last_live: Option<usize>,
    last_unexpired: Option<usize>,
    predecessors: Vec<usize>,
}

fn append_demand(plan: &[PlannedInsert], first_retained: Option<usize>) -> (usize, u64) {
    let mut appended = Vec::with_capacity(plan.len());
    let (mut count, mut bytes) = (0, 0);
    for insert in plan {
        let live_match = match first_retained {
            None => insert.last_live.is_some(),
            Some(first) => insert.last_unexpired.is_some_and(|last| last >= first),
        };
        let append = !live_match && !insert.predecessors.iter().any(|&i| appended[i]);
        appended.push(append);
        if append {
            count += 1;
            bytes += insert.bytes;
        }
    }
    (count, bytes)
}

impl<I: Eq + Hash, T: DeserializeOwned> Inner<I, T> {
    fn plan_inserts(
        &self,
        state: &CollectionState<I, T>,
        expired: &[bool],
        eq: fn(&T, &T) -> bool,
    ) -> Vec<PlannedInsert> {
        let mut plan = Vec::new();
        let mut pending = state.snapshot.pending().iter();
        let mut candidates: HashMap<I, Vec<(usize, &T, usize)>> = HashMap::new();
        let mut edits = HashMap::<&I, Vec<usize>>::new();
        let mut live_cutoffs = HashMap::new();
        let last = state
            .pending
            .iter()
            .rposition(|op| matches!(op, Pending::Insert { .. }))
            .unwrap();
        for (i, op) in state.pending.iter().take(last).enumerate() {
            if let Pending::Update { index, .. } = op {
                edits.entry(index).or_default().push(i);
            }
        }
        for (&key, times) in &edits {
            for entry in state.snapshot.matching_confirmed(key) {
                let cutoff = live_cutoffs.entry(entry.metadata.line_index).or_insert(times[0]);
                *cutoff = (*cutoff).min(times[0]);
            }
        }
        for (i, op) in state.pending.iter().enumerate() {
            let Pending::Insert { line, decoded } = op else {
                continue;
            };
            let value = &pending.next().unwrap().value;
            let bytes = line.len() as u64;
            if self.options.max_entries == 0 || bytes > self.options.max_file_bytes {
                continue;
            }
            let mut insert = PlannedInsert {
                bytes,
                ..Default::default()
            };
            (self.indexes)(value, &mut |key| {
                for entry in state.snapshot.matching_confirmed(&key).rev() {
                    let row = entry.metadata.line_index;
                    if live_cutoffs.get(&row).is_some_and(|&cutoff| cutoff <= i) || !eq(&entry.value, value) {
                        continue;
                    }
                    insert.last_live = insert.last_live.max(Some(row));
                    if !expired[row] {
                        insert.last_unexpired = insert.last_unexpired.max(Some(row));
                        break;
                    }
                }
                if let Some(bucket) = candidates.get(&key) {
                    insert.predecessors.extend(
                        bucket
                            .iter()
                            .filter_map(|&(n, previous, until)| (i < until && eq(previous, value)).then_some(n)),
                    );
                }
            });
            insert.predecessors.sort_unstable();
            insert.predecessors.dedup();
            // Queries use the enqueued value; a prior append matches by its decoded value.
            let decoded = decoded.as_deref().expect("equivalence requires a decoded candidate");
            let mut keys = Vec::new();
            (self.indexes)(decoded, &mut |key| keys.push(key));
            let until = keys
                .iter()
                .filter_map(|key| {
                    let times = edits.get(key)?;
                    times.get(times.partition_point(|&t| t <= i))
                })
                .copied()
                .min()
                .unwrap_or(usize::MAX);
            for key in keys {
                candidates.entry(key).or_default().push((plan.len(), decoded, until));
            }
            plan.push(insert);
        }
        plan
    }

    pub(super) fn recover_capacity(&self, stamp: &mut FileStamp, source_lock: &File) -> Result<(), RotateError> {
        let Some(policy) = &self.policy.rotation else {
            return Ok(());
        };
        let state = self.state.read();
        let live = state.snapshot.confirmed();
        let fits = |rows, size, (count, bytes): (usize, u64)| {
            count == 0
                || (count <= self.options.max_entries.saturating_sub(rows)
                    && bytes <= self.options.max_file_bytes.saturating_sub(size))
        };
        let live_bytes = live
            .last()
            .map_or(0, |e| e.metadata.byte_offset + e.metadata.byte_length)
            + u64::from(stamp.needs_separator());
        // If even the undeduplicated batch fits, no capacity planning is needed.
        let demand = (
            state.snapshot.pending().len(),
            state.snapshot.pending().iter().map(|e| e.metadata.byte_length).sum(),
        );
        if fits(live.len(), live_bytes, demand) {
            return Ok(());
        }
        let expires: Vec<_> = live.iter().map(|e| (policy.expired)(&e.value)).collect();
        let plan = self.policy.equivalent.map(|eq| self.plan_inserts(&state, &expires, eq));
        let demand_for = |first| plan.as_deref().map_or(demand, |plan| append_demand(plan, first));
        if fits(live.len(), live_bytes, demand_for(None)) {
            return Ok(());
        }
        let (expired, retained): (Vec<_>, Vec<_>) = live.iter().partition(|e| expires[e.metadata.line_index]);
        let mut prefix = 0;
        let mut bytes = retained.iter().map(|e| e.metadata.byte_length).sum::<u64>();
        loop {
            let rest = &retained[prefix..];
            let separator =
                stamp.needs_separator() && rest.last().is_some_and(|e| e.metadata.line_index + 1 == live.len());
            let first = rest.first().map_or(live.len(), |e| e.metadata.line_index);
            let demand = demand_for(Some(first));
            let required = policy.minimum_prefix.max(demand.0).min(retained.len());
            if fits(rest.len(), bytes + u64::from(separator), demand) && (prefix == 0 || required <= prefix) {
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
