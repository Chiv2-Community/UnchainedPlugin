use super::{
    file::{copy_bytes, ends_with_newline, open_data_file, open_lock, sync_parent, FileIdentity},
    pending::{check, Pending},
    CollectionData, FileStamp, JsonlCollection, JsonlEntry, RecordPosition,
};
use serde::de::DeserializeOwned;
use std::{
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
    /// records, or the number of pending inserts if larger.
    pub minimum_prefix: usize,
}

impl<I: Eq + Hash, T: DeserializeOwned> CollectionData<I, T> {
    pub(super) fn recover_capacity(&self, stamp: &mut FileStamp, source_lock: &File) -> Result<(), RotateError> {
        let Some(policy) = &self.policy.rotation else {
            return Ok(());
        };
        let state = self.state.read();
        // Edits are FIFO barriers for writes, not for counting queued inserts.
        let (count, bytes) = state.pending.iter().fold((0, 0), |(count, bytes), p| match p {
            Pending::Insert { line, .. } => (count + 1, bytes + line.len() as u64),
            Pending::Update { .. } => (count, bytes),
        });
        let entries = state.snapshot.entries();
        let live = &entries[..entries.len() - state.pending_inserts];
        let fits = |live_count, live_bytes, separator| {
            check(
                self.options,
                RecordPosition {
                    line_index: live_count + count - 1,
                    byte_offset: live_bytes,
                    byte_length: bytes + u64::from(separator),
                },
            )
            .is_ok()
        };
        let live_bytes = live
            .last()
            .map_or(0, |e| e.metadata.byte_offset + e.metadata.byte_length);
        if fits(live.len(), live_bytes, stamp.needs_separator()) || !fits(0, 0, false) {
            // If even an empty file cannot fit the queue, let the writer try
            // its head without evicting anything.
            return Ok(());
        }
        let (expired, retained): (Vec<_>, Vec<_>) = live.iter().partition(|entry| (policy.expired)(&entry.value));
        let fits_retained = |retained: &[&JsonlEntry<T>]| {
            fits(
                retained.len(),
                retained.iter().map(|e| e.metadata.byte_length).sum(),
                stamp.needs_separator() && retained.last().is_some_and(|e| e.metadata.line_index + 1 == live.len()),
            )
        };
        let prefix = if fits_retained(&retained) {
            0
        } else {
            policy.minimum_prefix.max(count).min(retained.len())
        };
        if !fits_retained(&retained[prefix..]) {
            return Ok(());
        }
        let selected = expired
            .into_iter()
            .chain(retained.into_iter().take(prefix))
            .map(|e| e.metadata)
            .collect();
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
        sync_parent(dest_parent).map_err(RotateError::Archived)?;
        retained.persist(source).map_err(|e| RotateError::Archived(e.error))?;
        self.refresh(stamp, true)
            .map_err(|e| RotateError::Moved(io::Error::other(e)))?;
        sync_parent(source_parent).map_err(RotateError::Moved)?;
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
