use super::*;
use std::{fs, io::Write, path::Path, thread};
use test_case::test_case;

type Numbers = JsonlCollection<u32, u32>;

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

#[test_case(1, [9, 1, 2, 3].as_slice(), [4, 5, 6, 10, 11, 12].as_slice(); "falls back to pending count")]
#[test_case(3, [9, 9, 9].as_slice(), [1, 2, 3, 4, 10, 11, 12].as_slice(); "expiration alone is enough")]
fn capacity_rechecks_entire_pending_batch(expired: usize, expected_archive: &[u32], expected_live: &[u32]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live");
    let archive = dir.path().join("archive");
    serde_jsonlines::write_json_lines(&path, (1..=7 - expired as u32).chain(std::iter::repeat_n(9, expired))).unwrap();
    let lock = file::try_lock(&path).unwrap();
    let c = Numbers::start_with_policy(
        &path,
        |n| [*n],
        CollectionOptions {
            max_entries: 7,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            rotation: Some(RotationPolicy {
                archive: archive.clone(),
                expired: |n| *n == 9,
                minimum_prefix: 2,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    let receipts = [10, 11, 12].map(|n| c.insert(n).unwrap());
    drop(lock);
    for receipt in receipts {
        receipt.wait().unwrap();
    }
    let values = |path: &Path| {
        serde_jsonlines::json_lines(path)
            .unwrap()
            .collect::<Result<Vec<u32>, _>>()
            .unwrap()
    };
    assert_eq!(values(&archive), expected_archive);
    assert_eq!(values(&path), expected_live);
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
    let c = Numbers::start_with_policy(
        &path,
        |n| [*n],
        CollectionOptions {
            max_file_bytes: 2,
            ..Default::default()
        },
        |_| Ok(()),
        |_, _, _, _| {},
        true,
        WritePolicy {
            rotation: Some(RotationPolicy {
                archive: archive.clone(),
                expired: |_| true,
                minimum_prefix: 1000,
            }),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(c.insert(123).unwrap_err(), InsertError::MaxFileBytesExceeded);
    assert!(!archive.exists());
    assert_eq!(fs::read(path).unwrap(), b"1\n");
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
