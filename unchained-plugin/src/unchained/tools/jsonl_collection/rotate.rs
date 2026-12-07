use super::{
    file::{copy_bytes, ends_with_newline, open_data_file, FileIdentity},
    mutation::LockedWrite,
    JsonlCollection, JsonlEntry,
};
use serde::de::DeserializeOwned;
use std::{
    fs::File,
    hash::Hash,
    io::{self, BufReader, Write},
    path::Path,
};
use tempfile::NamedTempFile;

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
    predicate: impl FnMut(&JsonlEntry<T>) -> bool,
) -> Result<usize, RotateError> {
    let data = &collection.inner;
    let _source_lock = super::file::try_lock(&data.path)?;
    let mut stamp = data.file.lock();
    data.refresh(&mut stamp, false).map_err(io::Error::other)?;
    LockedWrite {
        data,
        stamp: &mut stamp,
    }
    .rotate(destination, predicate)
}

impl<I: Eq + Hash, T: DeserializeOwned> LockedWrite<'_, I, T> {
    pub(crate) fn rotate(
        &mut self,
        destination: &Path,
        mut predicate: impl FnMut(&JsonlEntry<T>) -> bool,
    ) -> Result<usize, RotateError> {
        let source = &self.data.path;
        let dest = std::path::absolute(destination)?;
        for path in [source, &dest] {
            if path.file_name().is_none() || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lock")) {
                return Err(io::Error::other("expected a data file, not a directory or sidecar path").into());
            }
        }
        let selected: Vec<_> = self
            .data
            .state
            .read()
            .snapshot
            .entries()
            .iter()
            .filter(|e| !e.pending && predicate(e))
            .map(|e| e.metadata)
            .collect();
        if selected.is_empty() {
            return Ok(0);
        }

        let _dest_lock = super::file::try_lock(&dest)?;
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
        let mut retained = NamedTempFile::new_in(source_parent)?;
        let mut offset = 0;
        for pos in &selected {
            copy_bytes(&mut input, &mut retained, pos.byte_offset - offset)?;
            copy_bytes(&mut input, &mut archive, pos.byte_length)?;
            offset = pos.byte_offset + pos.byte_length;
        }
        io::copy(&mut input, &mut retained)?;
        drop(input);
        archive.as_file().sync_all()?;
        retained.as_file().sync_all()?;
        archive.persist(&dest).map_err(|e| e.error)?;
        sync_parent(dest_parent).map_err(RotateError::Archived)?;
        retained.persist(source).map_err(|e| RotateError::Archived(e.error))?;
        self.data
            .refresh(self.stamp, true)
            .map_err(|e| RotateError::Moved(io::Error::other(e)))?;
        sync_parent(source_parent).map_err(RotateError::Moved)?;
        Ok(selected.len())
    }
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
