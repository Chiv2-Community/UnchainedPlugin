use super::*;
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    sync::mpsc,
};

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
        if self.policy.rotation.is_none() {
            if let Some(e) = &state.load_error {
                return Err(InsertError::Rejected(e.clone()));
            }
        }
        // With equivalence, only the locked worker can decide whether this insert needs space.
        if self.policy.equivalent.is_none() {
            let required = if self.policy.rotation.is_some() {
                position(None, false, line.len() as u64)
            } else if state.pending.len() != state.pending_inserts {
                // An older edit can change the byte offset, but not the record count.
                RecordPosition {
                    byte_offset: 0,
                    ..metadata
                }
            } else {
                metadata
            };
            check(self.options, required)?;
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
        if guard.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock) {
            return Pass::Busy;
        }
        let state = self.state.read();
        match state.pending.front().expect("only the watcher drains writes") {
            Pending::Insert { .. } => {
                let lines: Vec<_> = state
                    .pending
                    .iter()
                    .map_while(|pending| match pending {
                        Pending::Insert { line, .. } => Some(line.clone()),
                        Pending::Update { .. } => None,
                    })
                    .collect();
                drop(state);
                let completed = match &guard {
                    Err(e) => (0..lines.len())
                        .map(|_| Err(InsertError::Rejected(e.to_string())))
                        .collect(),
                    Ok(lock) => match self.append_run(file, lock, &lines) {
                        Some(completed) => completed,
                        None => return Pass::Busy,
                    },
                };
                let _ = self.reconcile(file, false, completed);
            }
            Pending::Update { index, edit, .. } => {
                let (index, edit) = (index.clone(), edit.clone());
                drop(state);
                let result = match &guard {
                    Ok(_) => self.rewrite_matches(file, &index, &*edit),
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

    fn append_run(
        &self,
        file: &mut FileStamp,
        lock: &File,
        lines: &[Arc<[u8]>],
    ) -> Option<Vec<Result<RecordPosition, InsertError>>> {
        let mut completed = Vec::with_capacity(lines.len());
        let mut last = self.last_position();
        let mut separator = file.needs_separator();
        let mut unterminated = separator.then_some(last).flatten();
        let mut appended = Snapshot::default();
        // Plan once per run. Definitive rejections don't require reloading the file.
        let mut capacity_checked = self.policy.rotation.is_none();
        let mut rejected_rotation = None;
        for (i, line) in lines.iter().enumerate() {
            if let Some(mut pos) = self.confirmed_equivalent(i, &appended) {
                if !separator && Some(pos) == unterminated {
                    // The first append supplied this record's missing LF.
                    pos.byte_length += 1;
                }
                completed.push(Ok(pos));
                continue;
            }
            if let Err(e) = check(self.options, position(None, false, line.len() as u64)) {
                completed.push(Err(e));
                continue;
            }
            if !capacity_checked {
                // Confirm equivalent positions before a rotation can replace their file version.
                if !completed.is_empty() {
                    break;
                }
                capacity_checked = true;
                match self.recover_capacity(file, lock) {
                    Ok(()) => {
                        last = self.last_position();
                        separator = file.needs_separator();
                        unterminated = separator.then_some(last).flatten();
                    }
                    Err(RotateError::Rejected(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                        return None;
                    }
                    Err(e @ RotateError::Rejected(_)) => rejected_rotation = Some(e.to_string()),
                    Err(e) => {
                        completed.push(Err(InsertError::Unconfirmed(e.to_string())));
                        break;
                    }
                }
            }
            let result = append(&self.path, self.options, last, separator, line).map_err(|error| {
                match (&rejected_rotation, error) {
                    (Some(rotation), InsertError::MaxEntriesExceeded | InsertError::MaxFileBytesExceeded) => {
                        InsertError::Rejected(rotation.clone())
                    }
                    (_, error) => error,
                }
            });
            let stop = match &result {
                Ok(pos) => {
                    last = Some(*pos);
                    separator = false;
                    // Match only confirmed values, including decoded writes from this run.
                    self.policy.equivalent.is_some() && !self.index_append(&mut appended, line, *pos)
                }
                Err(InsertError::Unconfirmed(_)) => true,
                Err(_) => false,
            };
            completed.push(result);
            if stop {
                break;
            }
        }
        Some(completed)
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

    fn confirmed_equivalent(&self, pending_index: usize, appended: &Snapshot<I, T>) -> Option<RecordPosition> {
        let equivalent = self.policy.equivalent?;
        let state = self.state.read();
        let entries = state.snapshot.entries();
        let value = &entries[entries.len() - state.pending_inserts + pending_index].value;
        let mut found = None;
        (self.indexes)(value, &mut |index| {
            if found.is_none() {
                found = state
                    .snapshot
                    .matching_confirmed(&index)
                    .chain(appended.matching_confirmed(&index))
                    .find(|entry| equivalent(&entry.value, value))
                    .map(|entry| entry.metadata);
            }
        });
        found
    }

    pub(super) fn index_append(&self, appended: &mut Snapshot<I, T>, line: &[u8], metadata: RecordPosition) -> bool {
        let Ok(mut value) = serde_json::from_slice(line) else {
            return false;
        };
        if (self.validate)(&mut value).is_err() {
            return false;
        }
        appended.push(
            JsonlEntry {
                pending: false,
                value,
                metadata,
            },
            &*self.indexes,
        );
        true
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
    let mut write = || -> io::Result<()> {
        if separator {
            out.write_all(b"\n")?;
        }
        out.write_all(line)?;
        out.sync_all()
    };
    write().map_err(|e| InsertError::Unconfirmed(e.to_string()))?;
    Ok(pos)
}
