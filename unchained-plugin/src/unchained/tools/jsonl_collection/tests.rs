use super::*;
use std::{fs, io::Write, path::Path, thread};
use test_case::test_case;

type Numbers = JsonlCollection<u32, u32>;
fn with_records(bytes: &[u8], options: CollectionOptions, test: impl FnOnce(&Numbers, &Path)) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    fs::write(&path, bytes).unwrap();
    let records = Numbers::open_with_options(&path, |v| v % 2, options).unwrap();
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
    let c = JsonlCollection::open(&path, |n: &u32| *n).unwrap();
    let mut new = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    new.write_all(b"5\n").unwrap();
    new.persist(&path).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while c.get_one(&5).unwrap().is_none() {
        assert!(std::time::Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(c.get_by_line(1).unwrap().is_none());
    assert!(c.get_one(&12).unwrap().is_none());
    assert_eq!(c.get_by_line(0).unwrap().unwrap().metadata.byte_length, 2);
}
#[test]
fn competing_collections_append_distinct_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    let open = || JsonlCollection::open(&path, |v: &u32| *v).unwrap();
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
        let lock = sidecar(path).unwrap();
        lock.lock().unwrap();
        let receipt = c.insert(3).unwrap();
        let entry = c.get_one(&1).unwrap().unwrap();
        assert!(entry.pending);
        assert_eq!(entry.value, 3);
        assert_eq!(fs::read(path).unwrap(), b"1\n");
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(b"2\n")
            .unwrap();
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
            let lock = sidecar(path).unwrap();
            lock.lock().unwrap();
            let receipt = c.insert(3).unwrap();
            fs::OpenOptions::new()
                .append(true)
                .open(path)
                .unwrap()
                .write_all(b"2\n")
                .unwrap();
            drop(lock);
            assert_eq!(receipt.wait(), Err(InsertError::MaxEntriesExceeded));
            assert!(c.find(|e| e.value == 3).unwrap().is_none());
        },
    );
}
