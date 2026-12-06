use super::*;
use std::{fs, io::Write, thread};
#[test]
fn shared_index_values_keep_order_and_actual_file_positions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("records");
    fs::write(&path, b" 1\r\n2\n3").unwrap();
    let c = JsonlCollection::open(&path, |n: &u32| n % 2).unwrap();
    assert_eq!(c.get_one(&1).unwrap().unwrap().value, 3);
    assert_eq!(
        c.get_by_line(0).unwrap().unwrap().metadata,
        RecordPosition {
            line_index: 0,
            byte_offset: 0,
            byte_length: 4
        }
    );
    assert_eq!(c.get_by_line(2).unwrap().unwrap().metadata.byte_length, 1);
    assert_eq!(
        c.insert(5).unwrap(),
        RecordPosition {
            line_index: 3,
            byte_offset: 8,
            byte_length: 2
        }
    );
    assert_eq!(c.get_by_line(2).unwrap().unwrap().metadata.byte_length, 2);
    assert_eq!(c.get_one_where(&1, |e| e.value < 5).unwrap().unwrap().value, 3);
    assert_eq!(
        c.get_all(&1).unwrap().iter().map(|e| e.value).collect::<Vec<_>>(),
        [1, 3, 5]
    );
    assert_eq!(c.get_all_where(&1, |e| e.value > 1).unwrap().len(), 2);
    assert_eq!(c.find(|e| e.value < 5).unwrap().unwrap().value, 3);
    assert_eq!(
        c.filter(|e| e.value < 5)
            .unwrap()
            .iter()
            .map(|e| e.value)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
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
        thread::yield_now();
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
        let x = s.spawn(|| a.insert(1).unwrap());
        let second = b.insert(2).unwrap();
        assert_ne!(x.join().unwrap().line_index, second.line_index);
    });
    assert_eq!(open().filter(|_| true).unwrap().len(), 2);
}

#[test]
fn custom_limits_apply_to_inserts_and_external_records() {
    for limits in [
        CollectionLimits {
            max_entries: 1,
            ..Default::default()
        },
        CollectionLimits {
            max_file_bytes: 2,
            ..Default::default()
        },
        CollectionLimits {
            max_line_bytes: 1,
            ..Default::default()
        },
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records");
        let open = || {
            JsonlCollection::open_with_options(
                &path,
                |v: &u32| *v,
                CollectionOptions {
                    limits,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let small = open();
        small.insert(1).unwrap();
        assert!(matches!(small.insert(22), Err(InsertError::Rejected(_))));
        assert_eq!(fs::read(&path).unwrap(), b"1\n");
        let larger = JsonlCollection::open(&path, |v: &u32| *v).unwrap();
        larger.insert(22).unwrap();
        assert!(open().get_one(&1).is_err());
    }
}
