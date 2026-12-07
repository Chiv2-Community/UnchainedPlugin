use super::*;
use std::{
    fs,
    io::Write,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};
use test_case::test_case;

type Numbers = JsonlCollection<u32, u32>;
type Gate = (mpsc::Sender<()>, mpsc::Receiver<()>);
const WAIT: Duration = Duration::from_secs(3);

#[test_case(false; "without rotation")]
#[test_case(true; "with rotation")]
fn undecodable_insert_leaves_files_unchanged(rotate: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"1.0\n").unwrap();
    let c = JsonlCollection::start_with_policy(
        &path,
        |_: &f32| [0],
        CollectionOptions {
            max_entries: if rotate { 1 } else { 2 },
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            rotation: rotate.then(|| RotationPolicy {
                archive: archive.clone(),
                expired: |_| true,
                minimum_prefix: 1,
            }),
            equivalent: None,
        },
    )
    .unwrap();
    let result = c.insert(f32::NAN).and_then(InsertReceipt::wait);
    assert!(matches!(result, Err(InsertError::Rejected(e)) if e.contains("invalid JSONL record")));
    assert_eq!(fs::read(path).unwrap(), b"1.0\n");
    assert!(!archive.exists());
    assert_eq!(c.get_one(&0).unwrap().unwrap().value, 1.0);
}

#[test]
fn flush_times_out_during_observer_callback() {
    static OBSERVER: Mutex<Option<Gate>> = Mutex::new(None);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    fs::write(&path, b"1\n").unwrap();
    let c = Numbers::start(
        &path,
        |n| [*n],
        Default::default(),
        |_| Ok(()),
        |_, _, _, _| {
            if let Some((entered, resume)) = OBSERVER.lock().take() {
                entered.send(()).unwrap();
                resume.recv_timeout(WAIT * 2).unwrap();
            }
        },
        true,
    )
    .unwrap();
    let (entered, observing) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    *OBSERVER.lock() = Some((entered, gate));
    let receipt = c.insert(2).unwrap();
    observing.recv_timeout(WAIT).unwrap();
    thread::scope(|scope| {
        let (done, result) = mpsc::channel();
        let c = &c;
        scope.spawn(move || done.send(c.flush(Duration::from_millis(20))).unwrap());
        let outcome = result.recv_timeout(WAIT);
        resume.send(()).unwrap();
        assert_eq!(outcome.unwrap(), Err("JSONL flush timed out".into()));
    });
    receipt.wait().unwrap();
    assert_eq!(c.flush(WAIT), Ok(()));
}

#[test]
fn flush_yields_the_only_tokio_worker() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    fs::write(&path, b"1\n").unwrap();
    let c = Numbers::open(&path, |n| [*n]).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .build()
        .unwrap();
    let (resume, gate) = mpsc::channel();
    let gate = Mutex::new(gate);
    let receipt = c
        .update(1, move |_| {
            gate.lock().recv_timeout(WAIT * 2).unwrap();
            Some(2)
        })
        .unwrap();
    // The edit cannot finish until flush lets the sole worker run the release task.
    let (result, _collection) = runtime
        .block_on(runtime.spawn(async move {
            let release = tokio::spawn(async move { resume.send(()).unwrap() });
            let result = c.flush(WAIT);
            release.await.unwrap();
            (result, c)
        }))
        .unwrap();
    assert_eq!(result, Ok(()));
    assert_eq!(receipt.wait().unwrap(), 1);
}

#[test]
fn worker_panic_disconnects_receipts_while_enqueue_holds_snapshot() {
    static VALIDATOR: Mutex<Option<Gate>> = Mutex::new(None);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    fs::write(&path, b"1\n").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let (indexing, index_entered) = mpsc::channel();
    let (finish_index, index_gate) = mpsc::channel();
    let index_gate = Mutex::new(index_gate);
    let c = Numbers::start(
        &path,
        move |&n| {
            if n == 3 {
                indexing.send(()).unwrap();
                index_gate.lock().recv_timeout(WAIT * 2).unwrap();
            }
            [n]
        },
        Default::default(),
        |n| {
            if *n == 99 {
                let (entered, resume) = VALIDATOR.lock().take().unwrap();
                entered.send(()).unwrap();
                resume.recv_timeout(WAIT * 2).unwrap();
                panic!("validator panicked");
            }
            Ok(())
        },
        |_, _, _, _| {},
        true,
    )
    .unwrap();
    let update = c.update(1, |_| Some(2)).unwrap();
    let insert = c.insert(2).unwrap();
    let (receipt_done, receipts) = mpsc::channel();
    let receipt_waiter = thread::spawn(move || {
        receipt_done.send((update.wait(), insert.wait())).unwrap();
    });
    let (validating, validator_entered) = mpsc::channel();
    let (panic_worker, validator_gate) = mpsc::channel();
    *VALIDATOR.lock() = Some((validating, validator_gate));
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"99\n")
        .unwrap();
    validator_entered.recv_timeout(WAIT).unwrap();
    thread::scope(|scope| {
        let concurrent = scope.spawn(|| c.insert(3));
        index_entered.recv_timeout(WAIT).unwrap();
        let (done, result) = mpsc::channel();
        let c = &c;
        scope.spawn(move || {
            done.send(c.flush(WAIT * 2)).unwrap();
        });
        panic_worker.send(()).unwrap();
        let outcome = result.recv_timeout(WAIT);
        let receipt_outcomes = receipts.recv_timeout(WAIT);
        finish_index.send(()).unwrap();
        assert_eq!(outcome.unwrap(), Err("JSONL worker stopped".into()));
        let (pending_update, pending_insert) = receipt_outcomes.unwrap();
        assert_eq!(
            pending_update,
            Err("collection closed before update confirmation".into())
        );
        assert!(matches!(pending_insert, Err(InsertError::Unconfirmed(_))));
        assert!(matches!(
            concurrent.join().unwrap().unwrap().wait(),
            Err(InsertError::Unconfirmed(_))
        ));
    });
    receipt_waiter.join().unwrap();
    assert!(!c.has_pending_writes());
    assert!(matches!(c.insert(4), Err(InsertError::Rejected(_))));
    drop(lock);
}

#[test]
fn queued_edit_preserves_other_bytes_and_runs_between_inserts() {
    with_records(b"  8  \n", Default::default(), |c, path| {
        let lock = file::try_lock(path).unwrap();
        let first = c.insert(1).unwrap();
        let update = c.update(1, |n| Some(n + 10)).unwrap();
        let last = c.insert(3).unwrap();
        assert_eq!(
            c.get_all(&1).unwrap().into_iter().map(|e| e.value).collect::<Vec<_>>(),
            [1, 3]
        );
        drop(lock);
        first.wait().unwrap();
        assert_eq!(update.wait().unwrap(), 1);
        last.wait().unwrap();
        assert_eq!(fs::read(path).unwrap(), b"  8  \n11\n3\n");
    });
}

#[test]
fn undecodable_queued_edit_leaves_all_matches_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    fs::write(&path, b"1.0\n2.0\n").unwrap();
    let c = JsonlCollection::open(&path, |_: &f32| [0]).unwrap();
    let lock = file::try_lock(&path).unwrap();
    let edit = c.update(0, |&n| Some(if n == 1.0 { 10.0 } else { f32::NAN })).unwrap();
    let next = c.insert(3.0).unwrap();
    drop(lock);
    assert!(edit.wait().unwrap_err().contains("invalid JSONL record"));
    assert!(c.get_one(&0).is_ok());
    assert_eq!(next.wait().unwrap().line_index, 2);
    assert_eq!(fs::read(&path).unwrap(), b"1.0\n2.0\n3.0\n");
}

#[test]
fn queued_edit_stops_staging_at_the_file_byte_limit() {
    let initial = b"1\n3\n5\n7\n";
    let options = CollectionOptions {
        max_file_bytes: initial.len() as u64,
        ..Default::default()
    };
    with_records(initial, options, |c, path| {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let edit = c
            .update(1, move |n| {
                counter.fetch_add(1, Ordering::Relaxed);
                Some(100 + n)
            })
            .unwrap();
        assert_eq!(
            edit.wait(),
            Err("update not confirmed: JSONL file exceeds size limit".into())
        );
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        assert_eq!(fs::read(path).unwrap(), initial);
    });
}

#[test]
fn queued_edit_counts_unchanged_bytes_against_the_file_byte_limit() {
    let initial = b"1\n22\n";
    let options = CollectionOptions {
        max_file_bytes: initial.len() as u64,
        ..Default::default()
    };
    with_records(initial, options, |c, path| {
        let edit = c.update(1, |_| Some(1111)).unwrap();
        assert_eq!(
            edit.wait(),
            Err("update not confirmed: JSONL file exceeds size limit".into())
        );
        assert_eq!(fs::read(path).unwrap(), initial);
    });
}

#[test]
fn queued_edit_allows_later_shrink_to_offset_earlier_growth() {
    let expected = b"123456\n  2\r\n3\n4";
    let options = CollectionOptions {
        max_file_bytes: expected.len() as u64,
        ..Default::default()
    };
    with_records(b"1\n  2\r\n12345\n4", options, |c, path| {
        let edit = c.update(1, |&n| Some(if n == 1 { 123456 } else { 3 })).unwrap();
        assert_eq!(edit.wait(), Ok(2));
        assert_eq!(fs::read(path).unwrap(), expected);
        assert_eq!(c.get_by_line(3).unwrap().unwrap().metadata.byte_offset, 14);
    });
}

#[test_case(false; "edit")]
#[test_case(true; "insert")]
fn queued_write_validates_the_decoded_value(insert: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    fs::write(&path, b"1.0\n").unwrap();
    let c = JsonlCollection::start(
        &path,
        |_: &Option<f32>| [0],
        Default::default(),
        |value| value.is_some().then_some(()).ok_or("missing value"),
        |_, _, _, _| {},
        true,
    )
    .unwrap();
    if insert {
        assert_eq!(
            c.insert(Some(f32::NAN)).and_then(InsertReceipt::wait),
            Err(InsertError::Rejected("missing value".into()))
        );
    } else {
        let edit = c.update(0, |_| Some(Some(f32::NAN))).unwrap();
        assert_eq!(edit.wait().unwrap_err(), "missing value");
    }
    assert_eq!(fs::read(&path).unwrap(), b"1.0\n");
}

#[test]
fn insert_byte_limit_uses_the_result_of_older_edits() {
    with_records(
        b"1000\n",
        CollectionOptions {
            max_file_bytes: 5,
            ..Default::default()
        },
        |c, path| {
            let lock = file::try_lock(path).unwrap();
            let edit = c.update(0, |_| Some(1)).unwrap();
            let insert = c.insert(22).unwrap();
            drop(lock);
            assert_eq!(edit.wait().unwrap(), 1);
            assert_eq!(insert.wait().unwrap().byte_offset, 2);
            assert_eq!(fs::read(path).unwrap(), b"1\n22\n");
        },
    );
}

#[test]
fn insert_entry_limit_does_not_count_inserts_that_fail_after_an_edit() {
    with_records(
        b"1\n",
        CollectionOptions {
            max_entries: 2,
            max_file_bytes: 8,
            ..Default::default()
        },
        |c, path| {
            let lock = file::try_lock(path).unwrap();
            let edit = c.update(1, |_| Some(12345)).unwrap();
            let too_large = c.insert(22).unwrap();
            let fits = c.insert(2).unwrap();
            drop(lock);
            assert_eq!(edit.wait().unwrap(), 1);
            assert!(matches!(too_large.wait(), Err(InsertError::MaxFileBytesExceeded)));
            assert_eq!(fits.wait().unwrap().line_index, 1);
            assert_eq!(fs::read(path).unwrap(), b"12345\n2\n");
        },
    );
}

#[test_case(b"1\n2\n3\n4\n5\n6\n9", 2, false, b"9\n1\n2\n3\n", b"4\n5\n6\n10\n11\n12\n"; "expiration then pending count")]
#[test_case(b"1\n2\n3\n4\n9\n9\n9", 2, false, b"9\n9\n9", b"1\n2\n3\n4\n10\n11\n12\n"; "expiration alone")]
#[test_case(b"1\n2\n3\n4\n5\n6\n", 2, true, b"1\n2\n3\n", b"4\n5\n6\n10\n11\n12\n"; "counts inserts across queued edits")]
#[test_case(b"1\n2\n3\n4\n5\n6\n", 1000, false, b"1\n2\n3\n4\n5\n6\n", b"10\n11\n12\n"; "clamps minimum to available prefix")]
fn capacity_rechecks_entire_pending_batch(
    initial: &[u8],
    minimum_prefix: usize,
    split: bool,
    expected_archive: &[u8],
    expected_live: &[u8],
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, initial).unwrap();
    let lock = file::try_lock(&path).unwrap();
    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_entries: 7,
            ..Default::default()
        },
        minimum_prefix,
    );
    let first = c.insert(10).unwrap();
    let edit = split.then(|| c.update(1, |n| Some(n + 100)).unwrap());
    let rest = [11, 12].map(|n| c.insert(n).unwrap());
    drop(lock);
    first.wait().unwrap();
    if let Some(edit) = edit {
        assert_eq!(edit.wait().unwrap(), 0);
    }
    for receipt in rest {
        receipt.wait().unwrap();
    }
    assert_eq!(fs::read(&archive).unwrap(), expected_archive);
    assert_eq!(fs::read(&path).unwrap(), expected_live);
}

#[test_case(b"1\n", 2, &[2, 2], None, b"", b"1\n2\n", &[1, 1]; "queued duplicates fit")]
#[test_case(b"1\n", 2, &[2, 2], Some(99), b"", b"1\n2\n", &[1, 1]; "unrelated edit preserves equivalence")]
#[test_case(b"1\n", 2, &[2, 2], Some(2), b"1\n", b"3\n2\n", &[0, 1]; "edit can invalidate equivalence")]
#[test_case(b"1\n", 1, &[1], None, b"", b"1\n", &[0]; "existing equivalent without rotation")]
#[test_case(b"1\n2\n3\n", 3, &[4, 2], None, b"1\n", b"2\n3\n4\n", &[2, 0]; "retained equivalent reduces prefix")]
#[test_case(b"1\n2\n3\n", 4, &[4, 2], Some(2), b"1\n2\n", b"3\n4\n2\n", &[1, 2]; "edit invalidates a confirmed equivalent")]
#[test_case(b"1\n2\n3\n4\n", 4, &[5, 6, 2], None, b"1\n2\n3\n", b"4\n5\n6\n2\n", &[1, 2, 3]; "removed equivalent expands prefix")]
#[test_case(b"9\n1\n", 2, &[2, 9], None, b"9\n1\n", b"2\n9\n", &[0, 1]; "expired equivalent needs appending")]
fn equivalence_reduces_append_demand(
    live: &[u8],
    max_entries: usize,
    queued: &[u32],
    edit_index: Option<u32>,
    archived: &[u8],
    expected: &[u8],
    positions: &[usize],
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, live).unwrap();
    let lock = file::try_lock(&path).unwrap();
    let c = Numbers::start_with_policy(
        &path,
        |n| [*n],
        CollectionOptions {
            max_entries,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            rotation: (max_entries != 1).then(|| rotation(&archive, 1)),
            equivalent: Some(u32::eq),
        },
    )
    .unwrap();
    let first = c.insert(queued[0]).unwrap();
    let edit = edit_index.map(|index| c.update(index, |n| Some(n + 1)).unwrap());
    let receipts: Vec<_> = queued[1..].iter().map(|&n| c.insert(n).unwrap()).collect();
    drop(lock);
    assert_eq!(first.wait().unwrap().line_index, positions[0]);
    if let Some(edit) = edit {
        edit.wait().unwrap();
    }
    for (receipt, &line) in receipts.into_iter().zip(&positions[1..]) {
        assert_eq!(receipt.wait().unwrap().line_index, line);
    }
    assert_eq!(fs::read(&path).unwrap(), expected);
    if archived.is_empty() {
        assert!(!archive.exists());
    } else {
        assert_eq!(fs::read(&archive).unwrap(), archived);
    }
}

#[test]
fn equivalent_receipts_include_separator_added_in_same_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    fs::write(&path, b"0").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let c = Numbers::start_with_policy(
        &path,
        |n| [*n],
        Default::default(),
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            rotation: None,
            equivalent: Some(u32::eq),
        },
    )
    .unwrap();
    let receipts = [0, 1, 0].map(|n| c.insert(n).unwrap());
    drop(lock);
    let positions = receipts.map(|receipt| receipt.wait().unwrap());
    assert_eq!(fs::read(path).unwrap(), b"0\n1\n");
    assert_eq!(
        positions,
        [
            c.get_one(&0).unwrap().unwrap().metadata,
            c.get_one(&1).unwrap().unwrap().metadata,
            c.get_one(&0).unwrap().unwrap().metadata
        ]
    );
}

#[test]
fn equivalent_insert_is_confirmed_before_rotation() {
    type Gate = (mpsc::Sender<()>, mpsc::Receiver<()>);
    static ROTATING: Mutex<Option<Gate>> = Mutex::new(None);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"1\n2\n").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let mut rotation = rotation(&archive, 1);
    rotation.expired = |_| {
        if let Some((started, resume)) = ROTATING.lock().take() {
            started.send(()).unwrap();
            let _ = resume.recv();
        }
        false
    };
    let c = Numbers::start_with_policy(
        &path,
        |n| [*n],
        CollectionOptions {
            max_entries: 2,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            equivalent: Some(u32::eq),
            rotation: Some(rotation),
        },
    )
    .unwrap();
    let first = c.insert(1).unwrap();
    let second = c.insert(3).unwrap();
    let (started, rotating) = mpsc::channel();
    let (resume, paused) = mpsc::channel::<()>();
    *ROTATING.lock() = Some((started, paused));
    let (done, receipt) = mpsc::channel();
    let waiter = thread::spawn(move || done.send(first.wait()));
    drop(lock);
    rotating.recv_timeout(Duration::from_secs(3)).unwrap();
    let first = receipt.recv_timeout(Duration::from_secs(3));
    drop(resume);
    assert_eq!(first.unwrap().unwrap().line_index, 0);
    waiter.join().unwrap().unwrap();
    assert_eq!(second.wait().unwrap().line_index, 1);
    assert_eq!(fs::read(archive).unwrap(), b"1\n");
    assert_eq!(fs::read(path).unwrap(), b"2\n3\n");
}

#[test]
fn prefix_expansion_reuses_indexes() {
    const N: u32 = 512;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    let initial: String = (1..=N).map(|n| format!("{n}\n")).collect();
    fs::write(&path, &initial).unwrap();
    let lock = file::try_lock(&path).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut rotation = rotation(&archive, 1);
    rotation.expired = |_| false;
    let c = Numbers::start_with_policy(
        &path,
        move |n| {
            counter.fetch_add(1, Ordering::Relaxed);
            [*n]
        },
        CollectionOptions {
            max_entries: N as usize,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            equivalent: Some(u32::eq),
            rotation: Some(rotation),
        },
    )
    .unwrap();
    // Every extra removed record turns one queued duplicate into an append.
    let receipts: Vec<_> = std::iter::once(N + 1)
        .chain(1..N)
        .map(|n| c.insert(n).unwrap())
        .collect();
    drop(lock);
    for (line, receipt) in receipts.into_iter().enumerate() {
        assert_eq!(receipt.wait().unwrap().line_index, line);
    }
    assert_eq!(fs::read_to_string(archive).unwrap(), initial);
    let indexed = calls.load(Ordering::Relaxed);
    assert!(indexed <= 10 * N as usize, "indexed {indexed} times");
}

#[test]
fn prefix_expansion_does_not_rescan_edit_buckets() {
    use std::hash::Hasher;

    const N: u32 = 64;
    static MIDDLE_HASHES: AtomicUsize = AtomicUsize::new(0);
    static TRAILING_HASHES: AtomicUsize = AtomicUsize::new(0);

    struct Key(u32, Option<&'static AtomicUsize>);
    impl PartialEq for Key {
        fn eq(&self, other: &Self) -> bool {
            self.0 == other.0
        }
    }
    impl Eq for Key {}
    impl Hash for Key {
        fn hash<H: Hasher>(&self, state: &mut H) {
            if let Some(counter) = self.1 {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            self.0.hash(state);
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    let initial: String = (1..=N).map(|n| format!("{n}\n")).collect();
    fs::write(&path, &initial).unwrap();
    let lock = file::try_lock(&path).unwrap();
    let mut rotation = rotation(&archive, 1);
    rotation.expired = |_| false;
    let c = JsonlCollection::start_with_policy(
        &path,
        |&n| [Key(n, None), Key(0, None)],
        CollectionOptions {
            max_entries: N as usize,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            equivalent: Some(u32::eq),
            rotation: Some(rotation),
        },
    )
    .unwrap();
    let first = c.insert(N + 1).unwrap();
    let middle = c.update(Key(N + 1, Some(&MIDDLE_HASHES)), |n| Some(n + 1)).unwrap();
    let rest: Vec<_> = (1..N).map(|n| c.insert(n).unwrap()).collect();
    let trailing = c.update(Key(0, Some(&TRAILING_HASHES)), |_| None).unwrap();
    drop(lock);

    assert_eq!(first.wait().unwrap().line_index, 0);
    assert_eq!(middle.wait().unwrap(), 1);
    for (line, receipt) in (1..N).zip(rest) {
        assert_eq!(receipt.wait().unwrap().line_index, line as usize);
    }
    assert_eq!(trailing.wait().unwrap(), 0);
    assert_eq!(fs::read_to_string(archive).unwrap(), initial);
    assert_eq!(c.get_one(&Key(N + 2, None)).unwrap().unwrap().value, N + 2);
    assert!(MIDDLE_HASHES.load(Ordering::Relaxed) < 10);
    // The trailing edit key is only looked up when the edit actually runs.
    assert_eq!(TRAILING_HASHES.load(Ordering::Relaxed), 1);
}

#[test]
fn prefix_expansion_bounds_shared_bucket_comparisons() {
    const LIVE: u32 = 2000;
    const INSERTS: u32 = 128;
    static COMPARISONS: AtomicUsize = AtomicUsize::new(0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    let archived: String = (1..=INSERTS).map(|n| format!("{n}\n")).collect();
    let retained: String = (INSERTS + 1..=LIVE).map(|n| format!("{n}\n")).collect();
    fs::write(&path, format!("{archived}{retained}")).unwrap();
    let lock = file::try_lock(&path).unwrap();
    let mut rotation = rotation(&archive, 1);
    rotation.expired = |_| false;
    let c = Numbers::start_with_policy(
        &path,
        |_| [0],
        CollectionOptions {
            max_entries: LIVE as usize,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            equivalent: Some(|a, b| {
                COMPARISONS.fetch_add(1, Ordering::Relaxed);
                a == b
            }),
            rotation: Some(rotation),
        },
    )
    .unwrap();
    let queued: Vec<_> = std::iter::once(LIVE + 1).chain(1..INSERTS).collect();
    let receipts: Vec<_> = queued.iter().map(|&n| c.insert(n).unwrap()).collect();
    drop(lock);
    for (line, receipt) in (LIVE - INSERTS..LIVE).zip(receipts) {
        assert_eq!(receipt.wait().unwrap().line_index, line as usize);
    }
    assert_eq!(fs::read_to_string(archive).unwrap(), archived);
    let appended: String = queued.iter().map(|n| format!("{n}\n")).collect();
    assert_eq!(fs::read_to_string(path).unwrap(), format!("{retained}{appended}"));
    let comparisons = COMPARISONS.load(Ordering::Relaxed);
    // Allow confirmed scans and one pass over predecessor pairs, not one per prefix.
    let limit = (2 * LIVE * INSERTS + 3 * INSERTS * INSERTS) as usize;
    assert!(comparisons <= limit, "{comparisons} equivalence comparisons");
}

#[test_case(true, None, b"10\n7\n", b"8\n9\n1\n", [1, 2, 2]; "late predecessor saves space")]
#[test_case(true, Some(false), b"10\n7\n8\n", b"9\n3\n2\n", [0, 1, 2]; "later edit invalidates late predecessor")]
#[test_case(true, Some(true), b"10\n7\n", b"8\n9\n1\n", [1, 2, 2]; "earlier edit preserves late predecessor")]
#[test_case(false, None, b"10\n7\n8\n", b"9\n1\n2\n", [0, 1, 2]; "equivalence requires a shared index")]
fn prefix_expansion_matches_late_predecessors(
    shared: bool,
    edit_before_candidate: Option<bool>,
    archived: &[u8],
    expected: &[u8],
    positions: [usize; 3],
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"10\n7\n8\n").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let mut rotation = rotation(&archive, 1);
    rotation.expired = |_| false;
    let c = Numbers::start_with_policy(
        &path,
        move |&n| {
            let group = if n == 1 || n == 10 || (shared && n == 2) { 0 } else { n };
            [group, n + 100]
        },
        CollectionOptions {
            max_entries: 3,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            equivalent: Some(|&existing, &queued| existing == queued || matches!((existing, queued), (10, 1) | (1, 2))),
            rotation: Some(rotation),
        },
    )
    .unwrap();
    // 1 becomes an append only after 10 is removed; 2 was already tested without it.
    let first = c.insert(9).unwrap();
    let before = (edit_before_candidate == Some(true)).then(|| c.update(101, |_| Some(3)).unwrap());
    let late = c.insert(1).unwrap();
    let after = (edit_before_candidate == Some(false)).then(|| c.update(101, |_| Some(3)).unwrap());
    let last = c.insert(2).unwrap();
    drop(lock);
    assert_eq!(first.wait().unwrap().line_index, positions[0]);
    if let Some(before) = before {
        assert_eq!(before.wait().unwrap(), 0);
    }
    assert_eq!(late.wait().unwrap().line_index, positions[1]);
    if let Some(after) = after {
        assert_eq!(after.wait().unwrap(), 1);
    }
    assert_eq!(last.wait().unwrap().line_index, positions[2]);
    assert_eq!(fs::read(archive).unwrap(), archived);
    assert_eq!(fs::read(path).unwrap(), expected);
}

#[test]
fn partial_publication_blocks_further_automatic_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"9\n1\n").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_entries: 2,
            ..Default::default()
        },
        1,
    );
    c.inner.fail_remove_after_archive.store(true, Ordering::Relaxed);
    let first = c.insert(2).unwrap();
    let queued = c.insert(3).unwrap();
    drop(lock);
    assert!(matches!(first.wait(), Err(InsertError::Unconfirmed(_))));
    assert!(matches!(queued.wait(), Err(InsertError::Rejected(_))));
    assert!(matches!(c.insert(4).unwrap().wait(), Err(InsertError::Rejected(_))));
    assert_eq!(fs::read(&path).unwrap(), b"9\n1\n");
    assert_eq!(fs::read(&archive).unwrap(), b"9\n1\n");
}

#[test]
fn busy_archive_allows_fitting_fifo_prefix_before_retry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"1\n2\n3\n").unwrap();
    let source_lock = file::try_lock(&path).unwrap();
    let archive_lock = file::try_lock(&archive).unwrap();
    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_file_bytes: 11,
            ..Default::default()
        },
        1,
    );
    let [fits, blocked, later] = [4, 100, 5].map(|n| c.insert(n).unwrap());
    drop(source_lock);
    eventually(|| c.get_one(&4).unwrap().is_some_and(|entry| !entry.pending));
    assert_eq!(fits.wait().unwrap().byte_offset, 6);
    assert!(c.get_one(&100).unwrap().unwrap().pending);
    assert!(c.get_one(&5).unwrap().unwrap().pending);
    assert_eq!(fs::read(&path).unwrap(), b"1\n2\n3\n4\n");
    assert!(!archive.exists());
    drop(archive_lock);
    assert_eq!(blocked.wait().unwrap().byte_offset, 4);
    assert_eq!(later.wait().unwrap().byte_offset, 8);
    assert_eq!(fs::read(archive).unwrap(), b"1\n2\n");
    assert_eq!(fs::read(path).unwrap(), b"3\n4\n100\n5\n");
}

#[test]
fn rejected_archive_still_allows_fitting_inserts_in_fifo_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("missing/archive");
    fs::write(&path, b"1\n2\n3\n").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_file_bytes: 10,
            ..Default::default()
        },
        1,
    );
    let [first, fitting, last] = [1000, 4, 10].map(|n| c.insert(n).unwrap());
    drop(lock);
    for receipt in [first, last] {
        assert!(matches!(receipt.wait(), Err(InsertError::Rejected(e)) if e.starts_with("rotation rejected:")));
    }
    assert_eq!(fitting.wait().unwrap().byte_offset, 6);
    assert_eq!(fs::read(path).unwrap(), b"1\n2\n3\n4\n");
    assert!(!archive.exists());
}

#[test]
fn rejected_capacity_run_does_not_reindex_each_pending_tail() {
    const N: u32 = 1024;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"1\n").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let c = Numbers::start_with_policy(
        &path,
        move |n| {
            counter.fetch_add(1, Ordering::Relaxed);
            [*n]
        },
        CollectionOptions {
            max_entries: 1,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            rotation: Some(rotation(&archive, 1)),
            ..Default::default()
        },
    )
    .unwrap();
    let receipts: Vec<_> = (2..=N + 1).map(|n| c.insert(n).unwrap()).collect();
    drop(lock);
    for receipt in receipts {
        assert_eq!(receipt.wait(), Err(InsertError::MaxEntriesExceeded));
    }
    assert!(!archive.exists());
    let indexed = calls.load(Ordering::Relaxed);
    assert!(indexed <= 4 * N as usize, "indexed {indexed} times");
}

#[test]
fn interleaved_appends_keep_the_remaining_pending_indexes() {
    const N: u32 = 512;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    fs::write(&path, b"0\n").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let c = Numbers::start_with_policy(
        &path,
        move |&n| {
            counter.fetch_add(1, Ordering::Relaxed);
            [n, 0, n]
        },
        Default::default(),
        |_| Ok(()),
        |previous, incoming, replaced, startup| {
            if !startup {
                assert!(!replaced);
                let [entry] = incoming else {
                    panic!("expected one append")
                };
                assert_eq!(previous.entries().len(), entry.metadata.line_index);
                assert!(previous.matching(&entry.value).next().is_none());
                assert_eq!(previous.matching(&0).next_back().unwrap().value, entry.value - 1);
            }
        },
        true,
        Default::default(),
    )
    .unwrap();
    let (started, editing) = mpsc::channel();
    let (resume, paused) = mpsc::channel::<()>();
    let paused = Mutex::new(paused);
    let first = c.insert(1).unwrap();
    let edit = c
        .update(1, move |_| {
            started.send(()).unwrap();
            let _ = paused.lock().recv_timeout(WAIT * 2);
            None
        })
        .unwrap();
    let rest: Vec<_> = (2..=N)
        .map(|n| (c.insert(n).unwrap(), c.update(n, |_| None).unwrap()))
        .collect();
    calls.store(0, Ordering::Relaxed);
    drop(lock);
    editing.recv_timeout(WAIT).unwrap();
    let matches = c.get_all(&0).unwrap();
    assert_eq!(matches.len(), N as usize + 1);
    assert!(!matches[1].pending);
    assert!(matches[2].pending);
    assert_eq!(c.get_all(&2).unwrap(), matches[2..3]);
    assert_eq!(matches[2].metadata.byte_offset, 4);
    drop(resume);
    for ((insert, edit), expected) in std::iter::once((first, edit)).chain(rest).zip(&matches[1..]) {
        assert_eq!(insert.wait().unwrap(), expected.metadata);
        assert_eq!(edit.wait().unwrap(), 0);
    }
    assert_eq!(c.get_all(&0).unwrap().last().unwrap().value, N);
    let indexed = calls.load(Ordering::Relaxed);
    assert!(indexed <= 2 * N as usize, "worker indexed {indexed} times");
}

#[test]
fn interleaved_rejections_keep_the_remaining_pending_indexes() {
    const N: u32 = 512;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"1").unwrap();
    let lock = file::try_lock(&path).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let c = Numbers::start_with_policy(
        &path,
        move |n| {
            counter.fetch_add(1, Ordering::Relaxed);
            [*n, 0, *n]
        },
        CollectionOptions {
            max_entries: 1,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            rotation: Some(rotation(&archive, 1)),
            ..Default::default()
        },
    )
    .unwrap();
    let (started, editing) = mpsc::channel();
    let (resume, paused) = mpsc::channel::<()>();
    let paused = Mutex::new(paused);
    let first = c.insert(20).unwrap();
    let edit = c
        .update(1, move |_| {
            started.send(()).unwrap();
            let _ = paused.lock().recv();
            None
        })
        .unwrap();
    let rest: Vec<_> = (21..=N + 19)
        .map(|n| (c.insert(n).unwrap(), c.update(1, |_| None).unwrap()))
        .collect();
    drop(lock);
    editing.recv_timeout(Duration::from_secs(3)).unwrap();
    let matches = c.get_all(&0).unwrap();
    drop(resume);
    assert_eq!(matches.len(), N as usize);
    assert_eq!(matches[1].value, 21);
    assert_eq!(
        matches[1].metadata,
        RecordPosition {
            line_index: 1,
            byte_offset: 2,
            byte_length: 3
        }
    );
    assert_eq!(first.wait(), Err(InsertError::MaxEntriesExceeded));
    assert_eq!(edit.wait().unwrap(), 0);
    for (i, (insert, edit)) in rest.into_iter().enumerate() {
        if i == N as usize - 2 {
            // The last insert fits after rotating the remaining confirmed record.
            assert_eq!(insert.wait().unwrap().line_index, 0);
        } else {
            assert_eq!(insert.wait(), Err(InsertError::MaxEntriesExceeded));
        }
        assert_eq!(edit.wait().unwrap(), 0);
    }
    assert_eq!(c.get_all(&0).unwrap()[0].value, N + 19);
    assert_eq!(fs::read(archive).unwrap(), b"1");
    let indexed = calls.load(Ordering::Relaxed);
    assert!(indexed <= 4 * N as usize, "indexed {indexed} times");
}

#[test_case(b"9\n1\n2\n       3"; "expiration and prefix insufficient")]
#[test_case(b"1\n2\n       3"; "prefix insufficient")]
fn insufficient_rotation_leaves_both_files_unchanged(initial: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, initial).unwrap();
    fs::write(&archive, b"8").unwrap();
    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_file_bytes: initial.len() as u64,
            ..Default::default()
        },
        2,
    );
    assert_eq!(
        c.insert(u32::MAX).unwrap().wait(),
        Err(InsertError::MaxFileBytesExceeded)
    );
    assert_eq!(fs::read(&path).unwrap(), initial);
    assert_eq!(fs::read(&archive).unwrap(), b"8");
}

#[test_case(false; "same path")]
#[test_case(true; "hardlinked sidecars")]
fn archive_sidecar_alias_rejects_without_retry(hardlink: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = if hardlink {
        dir.path().join("archive")
    } else {
        path.clone()
    };
    fs::write(&path, b"9\n").unwrap();
    fs::write(path.with_added_extension("lock"), b"").unwrap();
    if hardlink {
        fs::hard_link(path.with_added_extension("lock"), archive.with_added_extension("lock")).unwrap();
    }
    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_entries: 1,
            ..Default::default()
        },
        1000,
    );
    let receipt = c.insert(2).unwrap();
    let error = c.flush(Duration::from_secs(3)).unwrap_err();
    assert!(error.contains("same sidecar"), "{error}");
    assert!(matches!(receipt.wait(), Err(InsertError::Rejected(_))));
    assert_eq!(fs::read(&path).unwrap(), b"9\n");
    if hardlink {
        assert!(!archive.exists());
    }
}

#[test]
fn full_insert_run_reconciles_once_and_deduplicates_in_order() {
    const N: u32 = 1024;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    fs::write(&path, b"0").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let lock = file::try_lock(&path).unwrap();
    let c = Numbers::start_with_policy(
        &path,
        move |n| {
            counter.fetch_add(1, Ordering::Relaxed);
            [*n]
        },
        Default::default(),
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            equivalent: Some(u32::eq),
            ..Default::default()
        },
    )
    .unwrap();
    let values = [0, 1, 0, 1].into_iter().chain((4..N).map(|i| i / 2));
    let receipts: Vec<_> = values.map(|n| (n, c.insert(n).unwrap())).collect();
    drop(lock);
    for (value, receipt) in receipts {
        let pos = receipt.wait().unwrap();
        assert_eq!(pos.line_index, value as usize);
        assert_eq!(pos.byte_length, value.to_string().len() as u64 + 1);
    }
    assert!(c
        .read(|s| s.entries().iter().filter(|e| !e.pending).map(|e| e.value).eq(0..N / 2))
        .unwrap());
    let indexed = calls.load(Ordering::Relaxed);
    assert!(indexed <= 8 * N as usize, "indexed {indexed} times");
}

#[test]
fn write_failure_does_not_block_reads_or_later_writes() {
    with_records(b"1\n", Default::default(), |c, path| {
        let lock = path.with_added_extension("lock");
        fs::create_dir(&lock).unwrap();
        assert!(c.insert(2).unwrap().wait().is_err());
        assert_eq!(c.get_one(&1).unwrap().unwrap().value, 1);
        assert!(c.get_one(&0).unwrap().is_none());
        fs::remove_dir(lock).unwrap();
        c.insert(2).unwrap().wait().unwrap();
        c.flush(Duration::from_secs(2)).unwrap();
    });
}

#[test]
fn insert_too_large_for_empty_file_does_not_rotate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"1\n").unwrap();
    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_file_bytes: 2,
            ..Default::default()
        },
        1000,
    );
    assert_eq!(c.insert(123).unwrap_err(), InsertError::MaxFileBytesExceeded);
    assert!(!archive.exists());
    assert_eq!(fs::read(path).unwrap(), b"1\n");
}

fn with_rotation(path: &Path, archive: &Path, options: CollectionOptions, minimum_prefix: usize) -> Numbers {
    Numbers::start_with_policy(
        path,
        |n| [*n],
        options,
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            rotation: Some(rotation(archive, minimum_prefix)),
            ..Default::default()
        },
    )
    .unwrap()
}

fn rotation(archive: &Path, minimum_prefix: usize) -> RotationPolicy<u32> {
    RotationPolicy {
        archive: archive.to_owned(),
        expired: |n| *n == 9,
        minimum_prefix,
    }
}

fn with_records(bytes: &[u8], options: CollectionOptions, test: impl FnOnce(&Numbers, &Path)) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    fs::write(&path, bytes).unwrap();
    let records = Numbers::open_with_options(&path, |v| [v % 2], options).unwrap();
    test(&records, &path);
}

#[test_case(|c| c.get_one(&1), Some(5); "index")]
#[test_case(|c| c.get_one_where(&1,|e|e.value<5), Some(3); "index and predicate")]
#[test_case(|c| c.find(|e|e.value<5), Some(4); "predicate alone")]
#[test_case(|c| c.get_one(&9), None; "absent index")]
fn one_returns_last_match(query: fn(&Numbers) -> Result<Option<JsonlEntry<u32>>, String>, expected: Option<u32>) {
    with_records(b"1\n2\n3\n4\n5", Default::default(), |c, _| {
        assert_eq!(query(c).unwrap().map(|e| e.value), expected)
    });
}
#[test_case(|c| c.get_all(&1), &[1,3,5]; "index")]
#[test_case(|c| c.get_all_where(&1, |e| e.value>1), &[3,5]; "index and predicate")]
#[test_case(|c| c.filter(|e| e.value>1), &[2,3,4,5]; "predicate alone")]
fn many_returns_matches_in_file_order(query: fn(&Numbers) -> Result<Vec<JsonlEntry<u32>>, String>, expected: &[u32]) {
    with_records(b"1\n2\n3\n4\n5", Default::default(), |c, _| {
        assert_eq!(
            query(c).unwrap().into_iter().map(|e| e.value).collect::<Vec<_>>(),
            expected
        )
    });
}
#[test_case(b" 1\r\n",4; "CRLF")]
#[test_case(b"1\n",2; "LF")]
#[test_case(b"1",2; "missing separator")]
fn insert_publishes_actual_byte_ranges(initial: &[u8], offset: u64) {
    with_records(initial, Default::default(), |c, _| {
        let position = c.insert(22).unwrap().wait().unwrap();
        assert_eq!(
            position,
            RecordPosition {
                line_index: 1,
                byte_offset: offset,
                byte_length: 3
            }
        );
        assert_eq!(c.get_by_line(0).unwrap().unwrap().metadata.byte_length, offset);
    });
}
#[test]
fn replacement_invalidates_old_positions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    fs::write(&path, "12\n34\n").unwrap();
    let c = JsonlCollection::open(&path, |n: &u32| [*n]).unwrap();
    let mut new = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    new.write_all(b"5\n").unwrap();
    new.persist(&path).unwrap();
    eventually(|| c.get_one(&5).unwrap().is_some());
    assert!(c.get_by_line(1).unwrap().is_none());
    assert!(c.get_one(&12).unwrap().is_none());
    assert_eq!(c.get_by_line(0).unwrap().unwrap().metadata.byte_length, 2);
}

#[test]
fn queued_update_rewrites_adjacent_runs_and_preserves_gaps() {
    with_records(b" 2\r\n1\n33\n 5\r\n7\n9\r\n4", Default::default(), |c, path| {
        let receipt = c.update(1, |&n| (n != 5).then_some(n + 10)).unwrap();
        assert_eq!(receipt.wait().unwrap(), 4);
        assert_eq!(fs::read(path).unwrap(), b" 2\r\n11\n43\n 5\r\n17\n19\n4");
        let last = c.get_by_line(6).unwrap().unwrap();
        assert_eq!(last.value, 4);
        assert_eq!(last.metadata.byte_offset, 20);
        assert_eq!(last.metadata.byte_length, 1);
    });
}

#[cfg(unix)]
#[test]
fn queued_update_preserves_permissions() {
    use std::os::unix::fs::PermissionsExt;

    with_records(b"1\n", Default::default(), |c, path| {
        fs::set_permissions(path, fs::Permissions::from_mode(0o660)).unwrap();
        assert_eq!(c.update(1, |_| Some(2)).unwrap().wait().unwrap(), 1);
        assert_eq!(fs::read(path).unwrap(), b"2\n");
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o660);
    });
}

#[test]
fn competing_collections_append_distinct_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    let open = || JsonlCollection::open(&path, |v: &u32| [*v]).unwrap();
    let a = open();
    let b = open();
    thread::scope(|s| {
        let x = s.spawn(|| a.insert(1).unwrap().wait().unwrap());
        let second = b.insert(2).unwrap().wait().unwrap();
        assert_ne!(x.join().unwrap().line_index, second.line_index);
    });
    assert_eq!(open().filter(|_| true).unwrap().len(), 2);
}

#[test_case(CollectionOptions{max_entries:1,..Default::default()},InsertError::MaxEntriesExceeded; "entry count")]
#[test_case(CollectionOptions{max_file_bytes:2,..Default::default()},InsertError::MaxFileBytesExceeded; "file bytes")]
#[test_case(CollectionOptions{max_line_bytes:1,..Default::default()},InsertError::EntryLineByteLimitExceeded; "line bytes")]
fn rejected_insert_leaves_file_unchanged(options: CollectionOptions, expected: InsertError) {
    with_records(b"1\n", options, |c, path| {
        assert_eq!(c.insert(22).unwrap_err(), expected);
        assert_eq!(fs::read(path).unwrap(), b"1\n");
    });
}
#[test_case(CollectionOptions{max_entries:1,..Default::default()}; "entry count")]
#[test_case(CollectionOptions{max_file_bytes:4,..Default::default()}; "file bytes")]
#[test_case(CollectionOptions{max_line_bytes:1,..Default::default()}; "line bytes")]
fn over_limit_file_does_not_publish_a_partial_snapshot(options: CollectionOptions) {
    with_records(b"1\n22\n", options, |c, _| assert!(c.get_by_line(0).is_err()));
}
#[test_case(None,b" 1\r\n3\n"; "new archive")]
#[test_case(Some(b"0"),b"0\n 1\r\n3\n"; "unterminated archive")]
#[test_case(Some(b"0\n"),b"0\n 1\r\n3\n"; "terminated archive")]
fn rotation_partitions_original_bytes(prefix: Option<&[u8]>, expected: &[u8]) {
    with_records(b" 1\r\n2\n3\n4", Default::default(), |c, path| {
        let archive = path.with_extension("archive");
        if let Some(prefix) = prefix {
            fs::write(&archive, prefix).unwrap();
        }
        assert_eq!(c.rotate(&archive, |e| e.value % 2 == 1).unwrap(), 2);
        assert_eq!(fs::read(&archive).unwrap(), expected);
        assert_eq!(fs::read(path).unwrap(), b"2\n4");
    });
}

#[test]
fn automatic_rotation_preserves_archive_order_across_adjacent_spans() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    let initial = b"1\r\n9\n2\n3\n9";
    fs::write(&path, initial).unwrap();
    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_file_bytes: initial.len() as u64,
            ..Default::default()
        },
        1,
    );
    c.insert(444).unwrap().wait().unwrap();
    assert_eq!(fs::read(&archive).unwrap(), b"9\n9\n1\r\n");
    assert_eq!(fs::read(&path).unwrap(), b"2\n3\n444\n");
}

#[cfg(unix)]
#[test_case(false; "new archive")]
#[test_case(true; "existing archive")]
fn automatic_rotation_rejects_read_only_source(existing: bool) {
    use std::{io::ErrorKind, os::unix::fs::PermissionsExt};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    fs::write(&path, b"9\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o440)).unwrap();
    match fs::OpenOptions::new().append(true).open(&path) {
        Ok(_) => return, // Privileged runners can bypass Unix mode bits.
        Err(e) => assert_eq!(e.kind(), ErrorKind::PermissionDenied),
    }
    if existing {
        fs::write(&archive, b"0\n").unwrap();
        fs::set_permissions(&archive, fs::Permissions::from_mode(0o640)).unwrap();
    }

    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_entries: 1,
            ..Default::default()
        },
        1,
    );
    assert!(matches!(
        c.insert(2).unwrap().wait(),
        Err(InsertError::Rejected(e)) if e.starts_with("rotation rejected:")
    ));
    assert_eq!(fs::read(&path).unwrap(), b"9\n");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o440);
    if existing {
        assert_eq!(fs::read(&archive).unwrap(), b"0\n");
        assert_eq!(fs::metadata(&archive).unwrap().permissions().mode() & 0o777, 0o640);
    } else {
        assert_eq!(fs::read(&archive).unwrap_err().kind(), ErrorKind::NotFound);
    }
}

#[cfg(unix)]
#[test_case(false; "new archive")]
#[test_case(true; "existing archive")]
fn automatic_rotation_preserves_permissions(existing: bool) {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    fs::write(&path, b"1\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();
    let (archive_mode, archive_bytes): (_, &[u8]) = if existing {
        fs::write(&archive, b"0\n").unwrap();
        fs::set_permissions(&archive, fs::Permissions::from_mode(0o640)).unwrap();
        (0o640, b"0\n1\n")
    } else {
        let default = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        (mode(default.path()), b"1\n")
    };

    let c = with_rotation(
        &path,
        &archive,
        CollectionOptions {
            max_entries: 1,
            ..Default::default()
        },
        1,
    );
    c.insert(2).unwrap().wait().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"2\n");
    assert_eq!(fs::read(&archive).unwrap(), archive_bytes);
    assert_eq!((mode(&path), mode(&archive)), (0o660, archive_mode));
}

#[test]
fn rotation_reindexes_remaining_entries_before_returning() {
    with_records(b"1\n2\n3", Default::default(), |c, path| {
        c.rotate(path.with_extension("archive"), |e| e.metadata.line_index < 2)
            .unwrap();
        let remaining = c.get_one(&1).unwrap().unwrap();
        assert_eq!(remaining.value, 3);
        assert_eq!(
            remaining.metadata,
            RecordPosition {
                line_index: 0,
                byte_offset: 0,
                byte_length: 1
            }
        );
        assert!(c.get_one(&0).unwrap().is_none());
    });
}
#[test]
fn empty_selection_does_not_create_an_archive() {
    with_records(b"1\n", Default::default(), |c, path| {
        let dest = path.with_extension("archive");
        assert_eq!(c.rotate(&dest, |_| false).unwrap(), 0);
        assert!(!dest.exists());
    });
}
#[test_case("records"; "same path")]
#[test_case("alias"; "hard link")]
#[test_case("absent/archive"; "missing archive directory")]
#[test_case("archive.lock"; "lock suffix")]
#[test_case("archive.LoCk"; "mixed case lock suffix")]
#[test_case(".lock"; "whole lock filename")]
#[test_case(".LoCk"; "whole mixed case lock filename")]
fn rejected_rotation_preserves_source(dest: &str) {
    with_records(b"2\n", Default::default(), |c, path| {
        fs::hard_link(path, path.with_file_name("alias")).unwrap();
        assert!(matches!(
            c.rotate(path.with_file_name(dest), |_| true),
            Err(RotateError::Rejected(_))
        ));
        assert_eq!(fs::read(path).unwrap(), b"2\n");
    });
}

#[test]
fn invalid_rotation_destination_is_rejected_before_locking_or_selection() {
    with_records(b"2\n", Default::default(), |c, path| {
        let mut called = false;
        let result = c.rotate(path.with_file_name(".lock"), |_| {
            called = true;
            false
        });
        assert!(matches!(result, Err(RotateError::Rejected(_))));
        assert_eq!((path.with_added_extension("lock").exists(), called), (false, false));
    });
}

#[test]
fn pending_insert_is_visible_and_rebased_after_a_competing_append() {
    with_records(b"1\n", Default::default(), |c, path| {
        let lock = file::try_lock(path).unwrap();
        let receipt = c.insert(3).unwrap();
        let entry = c.get_one(&1).unwrap().unwrap();
        assert!(entry.pending);
        assert_eq!(entry.value, 3);
        assert_eq!(fs::read(path).unwrap(), b"1\n");
        serde_jsonlines::append_json_lines(path, [2]).unwrap();
        drop(lock);
        let pos = receipt.wait().unwrap();
        assert_eq!(pos.line_index, 2);
        assert!(!c.get_by_line(2).unwrap().unwrap().pending);
        assert_eq!(fs::read(path).unwrap(), b"1\n2\n3\n");
    });
}

#[test_case(b"2\n", 2; "same origin")]
#[test_case(b"12", 3; "separator shifts the tail")]
fn pending_tail_after_replacing_confirmed_prefix(replacement: &[u8], offset: u64) {
    with_records(b"1\n", Default::default(), |c, path| {
        let lock = file::try_lock(path).unwrap();
        let first = c.insert(33).unwrap();
        let second = c.insert(555).unwrap();
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
        temp.write_all(replacement).unwrap();
        temp.persist(path).unwrap();
        eventually(|| c.get_by_line(0).unwrap().unwrap().value != 1);
        let tail = c.get_all(&1).unwrap();
        let expected = [
            RecordPosition {
                line_index: 1,
                byte_offset: offset,
                byte_length: 3,
            },
            RecordPosition {
                line_index: 2,
                byte_offset: offset + 3,
                byte_length: 4,
            },
        ];
        assert!(tail.iter().all(|entry| entry.pending));
        assert!(tail.iter().map(|entry| entry.metadata).eq(expected));
        drop(lock);
        assert_eq!([first.wait().unwrap(), second.wait().unwrap()], expected);
    });
}

#[test]
fn writer_rechecks_capacity_after_competing_append() {
    with_records(
        b"1\n",
        CollectionOptions {
            max_entries: 2,
            ..Default::default()
        },
        |c, path| {
            let lock = file::try_lock(path).unwrap();
            let receipt = c.insert(3).unwrap();
            serde_jsonlines::append_json_lines(path, [2]).unwrap();
            drop(lock);
            assert_eq!(receipt.wait(), Err(InsertError::MaxEntriesExceeded));
            assert!(c.find(|e| e.value == 3).unwrap().is_none());
        },
    );
}

#[test]
fn one_entry_can_be_found_under_multiple_distinct_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    let c = JsonlCollection::open(&path, |n: &u32| [0, *n, *n]).unwrap();
    let lock = file::try_lock(&path).unwrap();
    let receipt = c.insert(3).unwrap();
    for index in [0, 3] {
        let rows = c.get_all(&index).unwrap();
        assert!(matches!(rows.as_slice(), [entry] if entry.pending && entry.value == 3));
    }
    drop(lock);
    receipt.wait().unwrap();
    let entry = c.get_by_line(0).unwrap().unwrap();
    assert_eq!(c.get_all(&3).unwrap(), [entry.clone()]);
    assert_eq!(c.get_all(&0).unwrap(), [entry]);
    assert!(c.get_by_line(1).unwrap().is_none());
}

fn eventually(mut check: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !check() {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn additions_match_each_previous_occurrence_only_once() {
    with_records(b"1\n1\n2\n", Default::default(), |c, _| {
        let incoming = [11, 21, 31, 3];
        let added = c
            .read(|s| s.additions(incoming.iter(), |n| n % 10).copied().collect::<Vec<_>>())
            .unwrap();
        assert_eq!(added, [31, 3]);
    });
}

#[test]
fn a_missing_file_can_be_created_after_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new");
    let c = Numbers::open(&path, |n| [*n]).unwrap();
    assert!(c.get_one(&1).unwrap().is_none());
    fs::write(path, b"1\n").unwrap();
    eventually(|| c.get_one(&1).unwrap().is_some());
}

#[test_case(b"1\n"; "old offset falls inside a record")]
#[test_case(b"1\n2\n"; "tail exceeds the limit only with the stale prefix count")]
fn edited_prefix_reloads_from_zero(initial: &[u8]) {
    let options = CollectionOptions {
        max_entries: 2,
        ..Default::default()
    };
    with_records(initial, options, |c, path| {
        fs::write(path, b"123\n4\n").unwrap();
        eventually(|| {
            c.read(|s| s.entries().iter().map(|e| e.value).eq([123, 4]))
                .unwrap_or(false)
        });
    });
}

#[cfg(target_os = "linux")]
#[test]
fn fallback_picks_up_an_edit_through_an_unwatched_name() {
    let options = CollectionOptions {
        check_interval: Duration::from_millis(30),
        ..Default::default()
    };
    with_records(b"1\n", options, |c, path| {
        let alias = path.with_extension("alias");
        fs::hard_link(path, &alias).unwrap();
        fs::write(&alias, b"2\n").unwrap();
        fs::File::options()
            .write(true)
            .open(alias)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        eventually(|| c.get_one(&0).is_ok_and(|row| row.is_some()));
    });
}

#[test_case(None; "removed")]
#[test_case(Some(b""); "cleared in place")]
fn lost_snapshot_requires_repair(contents: Option<&[u8]>) {
    with_records(b"1\n", Default::default(), |c, path| {
        match contents {
            None => fs::remove_file(path).unwrap(),
            Some(bytes) => fs::write(path, bytes).unwrap(),
        }
        eventually(|| c.get_by_line(0).is_err());
        tempfile::NamedTempFile::new_in(path.parent().unwrap())
            .unwrap()
            .persist(path)
            .unwrap();
        eventually(|| matches!(c.get_by_line(0), Ok(None)));
    });
}

#[test_case(true; "atomic repair reusing the last valid file identity")]
#[test_case(false; "in-place truncation of the rejected replacement")]
fn empty_repair_is_compared_to_the_last_observed_file(replace: bool) {
    with_records(b"1\n", Default::default(), |c, path| {
        // Keep A available so the test can reproduce identity reuse deterministically.
        let original = path.with_extension("original");
        fs::hard_link(path, &original).unwrap();
        let mut bad = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
        bad.write_all(b"{broken\n").unwrap();
        bad.persist(path).unwrap();
        eventually(|| c.get_by_line(0).is_err_and(|e| e.contains("invalid JSONL")));

        if replace {
            fs::write(&original, b"").unwrap();
            fs::rename(original, path).unwrap();
            eventually(|| matches!(c.get_by_line(0), Ok(None)));
        } else {
            fs::write(path, b"").unwrap();
            eventually(|| c.get_by_line(0).is_err_and(|e| e.contains("cleared in place")));
        }
    });
}
