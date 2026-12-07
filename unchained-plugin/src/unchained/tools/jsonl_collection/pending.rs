use super::*;
use std::{fs::OpenOptions, io::Write, sync::mpsc};

/// Completion of one locally visible insert. Dropping the receipt does not cancel it.
#[derive(Debug)]
pub struct InsertReceipt {
    result: mpsc::Receiver<Result<RecordPosition, InsertError>>,
}
impl InsertReceipt {
    /// Block until this insert is confirmed or fails. A confirmed position is relative to that file version.
    pub fn wait(self) -> Result<RecordPosition, InsertError> {
        watch::wait_for(&self.result)
            .unwrap_or_else(|_| Err(InsertError::Unconfirmed("collection closed before confirmation".into())))
    }
}
pub(super) struct Pending {
    line: Arc<[u8]>,
    pub(super) done: mpsc::Sender<Result<RecordPosition, InsertError>>,
}
impl<I: Hash + Eq, T> CollectionState<I, T> {
    pub(super) fn project(&self, len: u64) -> RecordPosition {
        let last = self.snapshot.entries().last();
        position(
            last.map(|e| e.metadata),
            self.needs_separator && last.is_some_and(|e| !e.pending),
            len,
        )
    }
}
impl<I: Hash + Eq, T: DeserializeOwned> CollectionData<I, T> {
    pub(super) fn enqueue(&self, value: T) -> Result<InsertReceipt, InsertError>
    where
        T: Serialize,
    {
        let line: Arc<[u8]> = self.options.encode(&value)?.into();
        let mut state = self.state.write();
        if let Some(e) = &state.load_error {
            return Err(InsertError::Rejected(e.clone()));
        }
        let metadata = state.project(line.len() as u64);
        check(self.options, metadata)?;
        let (done, result) = mpsc::channel();
        state.snapshot.push(
            JsonlEntry {
                pending: true,
                value,
                metadata,
            },
            &*self.indexes,
        );
        state.pending.push_back(Pending { line, done });
        drop(state);
        self.wake.notify_one();
        Ok(InsertReceipt { result })
    }
    /// Return true only for lock contention. Other failures are reported on the receipts.
    pub(super) fn sync_pass(&self, file: &mut FileStamp, force: bool) -> bool {
        if self.state.read().pending.is_empty() {
            let _ = self.refresh(file, force);
            return false;
        }
        let guard = file::try_lock(&self.path);
        // Read even if another writer holds the lock; refresh under it if we acquired it.
        if self.refresh(file, force).is_err() {
            return false;
        }
        let _guard = match guard {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
            Err(e) => {
                let errors = (0..self.state.read().pending.len())
                    .map(|_| Err(InsertError::Rejected(e.to_string())))
                    .collect();
                let _ = self.reconcile(file, false, errors);
                return false;
            }
        };
        let lines: Vec<_> = self.state.read().pending.iter().map(|p| p.line.clone()).collect();
        let mut last = self.last_position();
        let mut separator = file.needs_separator();
        let mut completed = Vec::new();
        for line in lines {
            let result = append(&self.path, self.options, last, separator, &line);
            if let Ok(pos) = result {
                last = Some(pos);
                separator = false;
            }
            let ambiguous = matches!(result, Err(InsertError::Unconfirmed(_)));
            completed.push(result);
            if ambiguous {
                break;
            }
        }
        let _ = self.reconcile(file, false, completed);
        false
    }
}
fn position(last: Option<RecordPosition>, separator: bool, length: u64) -> RecordPosition {
    RecordPosition {
        line_index: last.map_or(0, |p| p.line_index + 1),
        byte_offset: last.map_or(0, |p| p.byte_offset + p.byte_length + u64::from(separator)),
        byte_length: length,
    }
}
fn check(options: CollectionOptions, pos: RecordPosition) -> Result<(), InsertError> {
    if pos.line_index >= options.max_entries {
        return Err(InsertError::MaxEntriesExceeded);
    }
    if pos.byte_length > options.max_file_bytes.saturating_sub(pos.byte_offset) {
        return Err(InsertError::MaxFileBytesExceeded);
    }
    Ok(())
}
pub(super) fn append(
    path: &Path,
    options: CollectionOptions,
    last: Option<RecordPosition>,
    separator: bool,
    line: &[u8],
) -> Result<RecordPosition, InsertError> {
    let pos = position(last, separator, line.len() as u64);
    check(options, pos)?;
    let mut out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| InsertError::Rejected(e.to_string()))?;
    let mut write = || -> std::io::Result<()> {
        if separator {
            out.write_all(b"\n")?;
        }
        out.write_all(line)?;
        out.sync_all()
    };
    write().map_err(|e| InsertError::Unconfirmed(e.to_string()))?;
    Ok(pos)
}
