use super::*;
use std::{
    fs::File,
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
        line: Vec<u8>,
        decoded: Option<T>,
        done: mpsc::Sender<Result<RecordPosition, InsertError>>,
    },
    Update {
        index: I,
        edit: Box<Edit<T>>,
        done: mpsc::Sender<Result<usize, String>>,
    },
}

pub(super) enum Pass {
    Idle,
    More,
    Busy,
}
impl<I: Hash + Eq + Send + Sync + 'static, T: Serialize + DeserializeOwned + Send + Sync + 'static>
    JsonlCollection<I, T>
{
    /// Publish an insert in memory and enqueue it for the background writer. No file I/O.
    /// Pending entries follow confirmed records; their positions can change on refresh.
    /// Keep the collection alive and wait on the receipt when durability matters.
    /// Dropping the collection cancels outstanding work; a crash can lose pending entries.
    pub fn insert(&self, mut value: T) -> Result<InsertReceipt, InsertError> {
        let data = &self.inner;
        (data.validate)(&mut value).map_err(|e| InsertError::Rejected(e.into()))?;
        let line = data.options.encode(&value)?;
        let decoded = file::decode(&line, data.validate).map_err(InsertError::Rejected)?;
        // Keep the original queued value for lookups; use decoded values as append candidates.
        let decoded = data.policy.equivalent.map(|_| decoded);
        let mut state = data.state.write();
        let last = state.snapshot.entries().last();
        let metadata = position(
            last.map(|e| e.metadata),
            state.needs_separator && last.is_some_and(|e| !e.pending),
            line.len() as u64,
        );
        let queued = {
            let progress = data.progress.lock();
            progress.check_queue().map_err(InsertError::Rejected)?;
            if let Some(e) = progress.load_error.as_ref().filter(|_| data.policy.rotation.is_none()) {
                return Err(InsertError::Rejected(e.clone()));
            }
            progress.pending.len()
        };
        // An older edit can change bytes and whether earlier inserts fit.
        if data.policy.equivalent.is_none() {
            let required = if data.policy.rotation.is_some() || queued != state.snapshot.pending().len() {
                position(None, false, line.len() as u64)
            } else {
                metadata
            };
            check(data.options, required)?;
        }
        let (done, result) = mpsc::channel();
        state.snapshot.push(
            JsonlEntry {
                pending: true,
                value,
                metadata,
            },
            &*data.indexes,
        );
        // Do not hold the progress mutex across the caller's indexer.
        data.progress
            .lock()
            .enqueue(Pending::Insert { line, decoded, done }, &data.wake);
        Ok(InsertReceipt { result })
    }

    /// Queue an edit of all confirmed matches. The edit runs on the writer
    /// against the latest locked file, after any earlier queued writes.
    /// Returning `None` leaves a record unchanged. Do not reenter the collection.
    pub fn update(
        &self,
        index: I,
        edit: impl Fn(&T) -> Option<T> + Send + Sync + 'static,
    ) -> Result<UpdateReceipt, String> {
        let validate = self.inner.validate;
        let options = self.inner.options;
        let edit = Box::new(move |value: &T| {
            let Some(mut value) = edit(value) else { return Ok(None) };
            validate(&mut value)?;
            options.encode(&value).map(Some).map_err(|e| e.to_string())
        });
        let (done, result) = mpsc::channel();
        // Serialize enqueues with pending snapshot publication to preserve FIFO order.
        let _state = self.inner.state.write();
        let mut progress = self.inner.progress.lock();
        progress.check_queue()?;
        progress.enqueue(Pending::Update { index, edit, done }, &self.inner.wake);
        Ok(UpdateReceipt { result })
    }
}
impl<I: Hash + Eq, T: DeserializeOwned> Inner<I, T> {
    pub(super) fn sync_pass(&self, file: &mut FileStamp, force: bool) -> Pass {
        let run: Vec<_> = {
            let progress = self.progress.lock();
            let queue = &progress.pending;
            // Take one edit or the entire leading insert run.
            let n = queue
                .iter()
                .position(|op| matches!(**op, Pending::Update { .. }))
                .unwrap_or(queue.len());
            queue.iter().take(n.max(1)).cloned().collect()
        };
        let Some(first) = run.first() else {
            let _ = self.refresh(file, force);
            return self.next_pass();
        };
        let guard = file::try_lock(&self.path);
        // Read even if another writer holds the lock; refresh under it if we acquired it.
        if self.refresh(file, force).is_err() {
            return Pass::Idle;
        }
        if guard.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock) {
            return Pass::Busy;
        }
        match first.as_ref() {
            Pending::Insert { .. } => {
                let completed = match &guard {
                    Err(e) => (0..run.len())
                        .map(|_| Err(InsertError::Rejected(e.to_string())))
                        .collect(),
                    Ok(lock) => match self.append_run(file, lock, &run) {
                        Some(completed) => completed,
                        None => return Pass::Busy,
                    },
                };
                let _ = self.reconcile(file, false, completed);
            }
            Pending::Update { index, edit, .. } => {
                let result = match &guard {
                    Ok(_) => self.rewrite_matches(file, index, edit),
                    Err(e) => Err(e.to_string()),
                };
                self.finish_write(result, |done, result| {
                    let Pending::Update { done, .. } = done else {
                        unreachable!()
                    };
                    let _ = done.send(result);
                });
                self.updated.notify_all();
            }
        }
        self.next_pass()
    }

    fn append_run(
        &self,
        file: &mut FileStamp,
        lock: &File,
        records: &[Arc<Pending<I, T>>],
    ) -> Option<Vec<Result<RecordPosition, InsertError>>> {
        let mut completed = Vec::with_capacity(records.len());
        let mut last = self.last_position();
        let mut separator = file.needs_separator();
        let mut appended = Snapshot::default();
        // Plan once per run. Definitive rejections don't require reloading the file.
        let mut capacity_checked = self.policy.rotation.is_none();
        let mut rejected_rotation = None;
        for (i, record) in records.iter().enumerate() {
            let Pending::Insert { line, decoded, .. } = record.as_ref() else {
                unreachable!()
            };
            if let Some(pos) = self.confirmed_equivalent(i, &appended) {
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
            let result = append(&self.path, separator, line).map(|()| pos);
            let stop = match &result {
                Ok(pos) => {
                    last = Some(*pos);
                    separator = false;
                    // Match only confirmed values, including decoded writes from this run.
                    if let Some(value) = decoded {
                        appended.push(
                            JsonlEntry {
                                pending: false,
                                value,
                                metadata: *pos,
                            },
                            |v, emit| (self.indexes)(v, emit),
                        );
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

    fn next_pass(&self) -> Pass {
        let progress = self.progress.lock();
        if progress.load_error.is_some() || progress.pending.is_empty() {
            Pass::Idle
        } else {
            Pass::More
        }
    }

    fn confirmed_equivalent(&self, pending_index: usize, appended: &Snapshot<I, &T>) -> Option<RecordPosition> {
        let equivalent = self.policy.equivalent?;
        let state = self.state.read();
        let value = &state.snapshot.pending()[pending_index].value;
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
                            .map(|entry| (entry.value, entry.metadata)),
                    )
                    .find(|(candidate, _)| equivalent(candidate, value))
                    .map(|(_, metadata)| metadata);
            }
        });
        found
    }
}

impl<I, T> Progress<I, T> {
    fn check_queue(&self) -> Result<(), String> {
        if self.stopped {
            return Err("JSONL worker stopped".into());
        }
        if self.pending.len() >= MAX_PENDING {
            return Err("JSONL write queue is full".into());
        }
        Ok(())
    }
    fn enqueue(&mut self, write: Pending<I, T>, wake: &tokio::sync::Notify) {
        if !self.stopped {
            if self.pending.is_empty() {
                self.write_error = None;
                // A failed load waits for a file event or fallback check.
                if self.load_error.is_none() {
                    wake.notify_one();
                }
            }
            self.pending.push_back(Arc::new(write));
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
    let mut out = file::open_append(path, true).map_err(|e| InsertError::Rejected(e.to_string()))?;
    let mut write = || -> io::Result<()> {
        if separator {
            out.write_all(b"\n")?;
        }
        out.write_all(line)?;
        out.sync_all()
    };
    write().map_err(|e| InsertError::Unconfirmed(e.to_string()))
}
