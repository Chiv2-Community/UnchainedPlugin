use super::*;
use std::{fs::OpenOptions, io::Write, sync::mpsc};

const MAX_PENDING: usize = 1024;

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
/// Completion of a queued update. Dropping the receipt does not cancel it.
#[derive(Debug)]
pub struct UpdateReceipt {
    result: mpsc::Receiver<Result<usize, String>>,
}
impl UpdateReceipt {
    /// Wait for the confirmed number of rewritten records.
    pub fn wait(self) -> Result<usize, String> {
        watch::wait_for(&self.result).map_err(|_| "collection closed before update confirmation".to_string())?
    }
}

type Edit<T> = dyn Fn(&T) -> Result<Option<Vec<u8>>, String> + Send + Sync;

pub(super) enum Pending<I, T> {
    Insert {
        line: Arc<[u8]>,
        done: mpsc::Sender<Result<RecordPosition, InsertError>>,
    },
    Update {
        index: Arc<I>,
        edit: Arc<Edit<T>>,
        done: mpsc::Sender<Result<usize, String>>,
    },
}

pub(super) enum Pass {
    Idle,
    More,
    Busy,
    LoadFailed,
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

    fn reserve_write(&mut self) -> Result<(), String> {
        if self.pending.len() >= MAX_PENDING {
            return Err("JSONL write queue is full".into());
        }
        if self.pending.is_empty() {
            self.write_error = None;
        }
        Ok(())
    }
}
impl<I: Hash + Eq, T: DeserializeOwned> CollectionData<I, T> {
    pub(super) fn enqueue(&self, value: T) -> Result<InsertReceipt, InsertError>
    where
        T: Serialize,
    {
        let line: Arc<[u8]> = self.options.encode(&value)?.into();
        let mut state = self.state.write();
        let metadata = state.project(line.len() as u64);
        if self.policy.rotation.is_some() {
            // Never queue (and later rotate for) a record that cannot fit by itself.
            check(self.options, position(None, false, line.len() as u64))?;
        } else {
            if let Some(e) = &state.load_error {
                return Err(InsertError::Rejected(e.clone()));
            }
            check(self.options, metadata)?;
        }
        state.reserve_write().map_err(InsertError::Rejected)?;
        let (done, result) = mpsc::channel();
        state.snapshot.push(
            JsonlEntry {
                pending: true,
                value,
                metadata,
            },
            &*self.indexes,
        );
        state.pending.push_back(Pending::Insert { line, done });
        state.pending_inserts += 1;
        drop(state);
        self.wake.notify_one();
        Ok(InsertReceipt { result })
    }

    pub(super) fn enqueue_update(
        &self,
        index: I,
        edit: impl Fn(&T) -> Result<Option<Vec<u8>>, String> + Send + Sync + 'static,
    ) -> Result<UpdateReceipt, String> {
        let (done, result) = mpsc::channel();
        let mut state = self.state.write();
        state.reserve_write()?;
        state.pending.push_back(Pending::Update {
            index: Arc::new(index),
            edit: Arc::new(edit),
            done,
        });
        drop(state);
        self.wake.notify_one();
        Ok(UpdateReceipt { result })
    }

    pub(super) fn sync_pass(&self, file: &mut FileStamp, force: bool) -> Pass {
        if self.state.read().pending.is_empty() {
            return if self.refresh(file, force).is_ok() {
                Pass::Idle
            } else {
                Pass::LoadFailed
            };
        }
        let guard = file::try_lock(&self.path);
        // Read even if another writer holds the lock; refresh under it if we acquired it.
        if self.refresh(file, force).is_err() {
            return Pass::LoadFailed;
        }
        if guard
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
        {
            return Pass::Busy;
        }
        let state = self.state.read();
        match state.pending.front().expect("only the watcher drains writes") {
            Pending::Insert { line, .. } => {
                let line = line.clone();
                let entries = state.snapshot.entries();
                let value = &entries[entries.len() - state.pending_inserts].value;
                let same = self.confirmed_equivalent(&state.snapshot, value);
                drop(state);
                let result = match (&guard, same) {
                    (Err(e), _) => Err(InsertError::Rejected(e.to_string())),
                    (Ok(_), Some(pos)) => Ok(pos),
                    (Ok(_), None) => {
                        if let Err(e) = self.recover_capacity(file) {
                            if matches!(&e, RotateError::Rejected(e) if e.kind() == std::io::ErrorKind::WouldBlock) {
                                return Pass::Busy;
                            }
                            let _ = self.reconcile(file, false, Some(Err(InsertError::Rejected(e.to_string()))));
                            return self.after_write();
                        }
                        append(
                            &self.path,
                            self.options,
                            self.last_position(),
                            file.needs_separator(),
                            &line,
                        )
                    }
                };
                let _ = self.reconcile(file, false, Some(result));
            }
            Pending::Update { index, edit, .. } => {
                let (index, edit) = (index.clone(), edit.clone());
                drop(state);
                let result = match &guard {
                    Ok(_) => self.rewrite_matches(&index, &*edit).and_then(|count| {
                        self.refresh(file, false)
                            .map_err(|e| format!("update not confirmed: {e}"))?;
                        Ok(count)
                    }),
                    Err(e) => Err(e.to_string()),
                };
                let mut state = self.state.write();
                let Some(Pending::Update { done, .. }) = state.pending.pop_front() else {
                    unreachable!("completed update must be the first queued write");
                };
                self.record_write_error(&mut state, &result);
                let _ = done.send(result);
                drop(state);
                self.notify_progress();
            }
        }
        self.after_write()
    }

    fn after_write(&self) -> Pass {
        let state = self.state.read();
        if state.load_error.is_some() {
            Pass::LoadFailed
        } else if state.pending.is_empty() {
            Pass::Idle
        } else {
            Pass::More
        }
    }

    fn confirmed_equivalent(&self, snapshot: &Snapshot<I, T>, value: &T) -> Option<RecordPosition> {
        let equivalent = self.policy.equivalent?;
        let mut found = None;
        (self.indexes)(value, &mut |index| {
            if found.is_none() {
                found = snapshot
                    .matching(&index)
                    .find(|entry| !entry.pending && equivalent(&entry.value, value))
                    .map(|entry| entry.metadata);
            }
        });
        found
    }
}
pub(super) fn position(last: Option<RecordPosition>, separator: bool, length: u64) -> RecordPosition {
    RecordPosition {
        line_index: last.map_or(0, |p| p.line_index + 1),
        byte_offset: last.map_or(0, |p| p.byte_offset + p.byte_length + u64::from(separator)),
        byte_length: length,
    }
}
pub(super) fn check(options: CollectionOptions, pos: RecordPosition) -> Result<(), InsertError> {
    if pos.line_index >= options.max_entries {
        return Err(InsertError::MaxEntriesExceeded);
    }
    if pos.byte_length > options.max_file_bytes.saturating_sub(pos.byte_offset) {
        return Err(InsertError::MaxFileBytesExceeded);
    }
    Ok(())
}
fn append(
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
