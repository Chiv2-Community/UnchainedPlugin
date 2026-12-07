use super::{file::FileIdentity, sidecar, JsonlCollection, JsonlEntry};
use serde::de::DeserializeOwned;
use std::{
    fs::{self, File},
    hash::Hash,
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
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

fn lock(path: &Path) -> io::Result<File> {
    let lock = sidecar(path)?;
    lock.try_lock()?;
    Ok(lock)
}

fn copy_bytes(input: &mut impl Read, output: &mut impl Write, len: u64) -> io::Result<()> {
    if io::copy(&mut input.take(len), output)? != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

impl<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Send + Sync + 'static> JsonlCollection<I, T> {
    /// Move matching entries to `destination` in file order and return the number moved.
    /// `predicate` sees current source positions; for example, `|e| e.metadata.line_index < 1000`.
    /// Do not call back into the collection from the predicate.
    ///
    /// An existing destination must be a regular JSONL file. Its bytes are preserved and
    /// the moved records are appended, inserting a separating LF if needed. Archive size
    /// is independent of the source limits. No matches leave both data files unchanged.
    /// On success, source positions and the index reflect the remaining records.
    ///
    /// Uses both sidecar locks; contention returns [`RotateError::Rejected`]. Each file
    /// is replaced atomically, destination first. An interruption between replacements
    /// can leave duplicates; reconcile before retrying [`RotateError::Archived`].
    pub fn rotate(
        &self,
        destination: impl AsRef<Path>,
        mut predicate: impl FnMut(&JsonlEntry<T>) -> bool,
    ) -> Result<usize, RotateError> {
        let source = &self.inner.path;
        let dest = std::path::absolute(destination)?;
        for path in [source, &dest] {
            if path.file_name().is_none() || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lock")) {
                return Err(io::Error::other("expected a data file, not a directory or sidecar path").into());
            }
        }
        let _source_lock = lock(source)?;
        let mut stamp = self.inner.file.lock();
        self.inner.refresh(&mut stamp, false).map_err(io::Error::other)?;
        let selected: Vec<_> = self
            .inner
            .state
            .read()
            .snapshot
            .entries()
            .iter()
            .filter(|e| predicate(e))
            .map(|e| e.metadata)
            .collect();
        if selected.is_empty() {
            return Ok(0);
        }

        let _dest_lock = lock(&dest)?;
        let source_parent = source.parent().unwrap();
        let dest_parent = dest.parent().unwrap();
        let input = File::open(source)?;
        let mut archive = NamedTempFile::new_in(dest_parent)?;
        match fs::symlink_metadata(&dest) {
            Ok(meta) if meta.is_file() => {
                let mut old = File::open(&dest)?;
                if FileIdentity::of(&input, &input.metadata()?)? == FileIdentity::of(&old, &old.metadata()?)? {
                    return Err(io::Error::other("source and destination refer to the same file").into());
                }
                if io::copy(&mut old, &mut archive)? != 0 {
                    old.seek(SeekFrom::End(-1))?;
                    let mut last = [0];
                    old.read_exact(&mut last)?;
                    if last != [b'\n'] {
                        archive.write_all(b"\n")?;
                    }
                }
            }
            Ok(_) => return Err(io::Error::other("archive is not a regular file").into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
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
        self.inner
            .refresh(&mut stamp, true)
            .map_err(|e| RotateError::Moved(io::Error::other(e)))?;
        sync_parent(source_parent).map_err(RotateError::Moved)?;
        Ok(selected.len())
    }
}
