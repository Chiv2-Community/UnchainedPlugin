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
    Insert { line: Arc<[u8]>, decoded: Option<Arc<T>> },
    Update { index: Arc<I>, edit: Arc<Edit<T>> },
}

pub(super) enum Completion {
    Insert(mpsc::Sender<Result<RecordPosition, InsertError>>),
    Update(mpsc::Sender<Result<usize, String>>),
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

    fn reserve_write(&self) -> Result<(), String> {
        if self.pending.len() >= MAX_PENDING {
            return Err("JSONL write queue is full".into());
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
        let decoded = file::decode(&line, self.validate).map_err(InsertError::Rejected)?;
        // Keep the original queued value for lookups; use decoded values as append candidates.
        let decoded = self.policy.equivalent.map(|_| Arc::new(decoded));
        let mut state = self.state.write();
        let metadata = state.project(line.len() as u64);
        {
            let progress = self.progress.lock();
            if progress.stopped {
                return Err(InsertError::Rejected("JSONL worker stopped".into()));
            }
            if let Some(e) = progress.load_error.as_ref().filter(|_| self.policy.rotation.is_none()) {
                return Err(InsertError::Rejected(e.clone()));
            }
        }
        // With equivalence, only the locked worker can decide whether this insert needs space.
        if self.policy.equivalent.is_none() {
            let required = if self.policy.rotation.is_some() || state.pending.len() != state.pending_inserts {
                // An older edit can change bytes and whether earlier inserts fit.
                position(None, false, line.len() as u64)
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
        let mut progress = self.progress.lock();
        state.pending.push_back(Pending::Insert { line, decoded });
        state.pending_inserts += 1;
        // If the worker exited during indexing, return a disconnected receipt.
        progress.enqueue(Completion::Insert(done));
        drop(progress);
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
        let mut progress = self.progress.lock();
        if progress.stopped {
            return Err("JSONL worker stopped".into());
        }
        state.reserve_write()?;
        state.pending.push_back(Pending::Update {
            index: Arc::new(index),
            edit: Arc::new(edit),
        });
        progress.enqueue(Completion::Update(done));
        drop(progress);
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
                let records: Vec<_> = state
                    .pending
                    .iter()
                    .map_while(|pending| match pending {
                        Pending::Insert { line, decoded } => Some((line.clone(), decoded.clone())),
                        Pending::Update { .. } => None,
                    })
                    .collect();
                drop(state);
                let completed = match &guard {
                    Err(e) => (0..records.len())
                        .map(|_| Err(InsertError::Rejected(e.to_string())))
                        .collect(),
                    Ok(lock) => match self.append_run(file, lock, records) {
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
                let Some(Pending::Update { .. }) = state.pending.pop_front() else {
                    unreachable!("completed update must be the first queued write");
                };
                self.finish_write(result, |done, result| {
                    let Completion::Update(done) = done else { unreachable!() };
                    let _ = done.send(result);
                });
                self.updated.notify_all();
            }
        }
        self.after_write()
    }

    fn append_run(
        &self,
        file: &mut FileStamp,
        lock: &File,
        records: Vec<(Arc<[u8]>, Option<Arc<T>>)>,
    ) -> Option<Vec<Result<RecordPosition, InsertError>>> {
        let mut completed = Vec::with_capacity(records.len());
        let mut last = self.last_position();
        let mut separator = file.needs_separator();
        let mut unterminated = separator.then_some(last).flatten();
        let mut appended = Snapshot::default();
        // Plan once per run. Definitive rejections don't require reloading the file.
        let mut capacity_checked = self.policy.rotation.is_none();
        let mut rejected_rotation = None;
        for (i, (line, decoded)) in records.into_iter().enumerate() {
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
                    Err(e @ RotateError::Rejected(_)) => rejected_rotation = Some(e),
                    Err(e) => {
                        completed.push(Err(InsertError::Unconfirmed(e.to_string())));
                        break;
                    }
                }
            }
            let pos = position(last, separator, line.len() as u64);
            if let Err(error) = check(self.options, pos) {
                let error = match &rejected_rotation {
                    // Confirm the fitting prefix before retrying this insert.
                    Some(RotateError::Rejected(e)) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Some(rotation) => InsertError::Rejected(rotation.to_string()),
                    None => error,
                };
                completed.push(Err(error));
                continue;
            }
            let result = append(&self.path, separator, &line).map(|()| pos);
            let stop = match &result {
                Ok(pos) => {
                    last = Some(*pos);
                    separator = false;
                    // Match only confirmed values, including decoded writes from this run.
                    if let Some(value) = decoded {
                        self.index_append(&mut appended, value, *pos);
                    }
                    false
                }
                Err(InsertError::Unconfirmed(_)) => true,
                Err(_) => false,
            };
            completed.push(result);
            if stop {
                break;
            }
        }
        (!completed.is_empty()).then_some(completed)
    }

    fn after_write(&self) -> Pass {
        let progress = self.progress.lock();
        if progress.load_error.is_some() {
            Pass::LoadFailed
        } else if progress.receipts.is_empty() {
            Pass::Idle
        } else {
            Pass::More
        }
    }

    fn confirmed_equivalent(&self, pending_index: usize, appended: &Snapshot<I, Arc<T>>) -> Option<RecordPosition> {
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
                    .map(|entry| (&entry.value, entry.metadata))
                    .chain(
                        appended
                            .matching_confirmed(&index)
                            .map(|entry| (&*entry.value, entry.metadata)),
                    )
                    .find(|(candidate, _)| equivalent(candidate, value))
                    .map(|(_, metadata)| metadata);
            }
        });
        found
    }

    pub(super) fn index_append(&self, appended: &mut Snapshot<I, Arc<T>>, value: Arc<T>, metadata: RecordPosition) {
        appended.push(
            JsonlEntry {
                pending: false,
                value,
                metadata,
            },
            &|value, emit| (self.indexes)(value, emit),
        );
    }
}

impl Progress {
    fn enqueue(&mut self, done: Completion) {
        if !self.stopped {
            if self.receipts.is_empty() {
                self.write_error = None;
            }
            self.receipts.push_back(done);
        }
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
fn append(path: &Path, separator: bool, line: &[u8]) -> Result<(), InsertError> {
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
    write().map_err(|e| InsertError::Unconfirmed(e.to_string()))
}
