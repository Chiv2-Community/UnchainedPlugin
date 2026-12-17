use super::*;
use std::thread;

fn eventually(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(Instant::now() < deadline, "document did not converge");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn two_writers_preserve_each_others_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared/settings.json");
    let first = JsonFile::<Vec<u32>>::open(&path).unwrap();
    let second = JsonFile::<Vec<u32>>::open(&path).unwrap();
    thread::scope(|scope| {
        for (file, id) in [(&first, 1), (&second, 2)] {
            scope.spawn(move || {
                file.edit(|items| {
                    items.push(id);
                    Ok(())
                })
                .unwrap()
            });
        }
    });
    eventually(|| first.snapshot().unwrap().len() == 2 && second.snapshot().unwrap().len() == 2);
    assert_eq!(first.snapshot(), second.snapshot());
    let mut stored: Vec<u32> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    stored.sort();
    assert_eq!(stored, [1, 2]);
}

#[test]
fn rejected_edit_changes_neither_disk_nor_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("value.json");
    let file = JsonFile::<u32>::open(&path).unwrap();
    let before = file.snapshot().unwrap();
    let result = file.edit(|value| {
        *value = 7;
        Err("denied".into())
    });
    assert_eq!(result.unwrap_err(), "denied");
    assert!(Arc::ptr_eq(&before, &file.snapshot().unwrap()));
    assert_eq!(fs::read_to_string(path).unwrap().trim(), "0");
}

#[test]
fn missing_file_is_read_only_until_opened_for_sync() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("value.json");
    assert_eq!(JsonFileOptions::<u32>::default().read(&path).unwrap(), 0);
    assert!(!path.exists());
    let file = JsonFile::<u32>::open(&path).unwrap();
    file.edit(|n| {
        *n = 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(*file.snapshot().unwrap(), 1);
    fs::remove_file(&path).unwrap();
    eventually(|| file.snapshot().as_deref() == Ok(&0));
}

#[test]
fn invalid_file_blocks_edits_until_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("value.json");
    fs::write(&path, "{").unwrap();
    let file = JsonFile::<u32>::open(&path).unwrap();
    assert!(file.snapshot().is_err());
    assert!(file.edit(|_| panic!("invalid document")).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    fs::write(&path, "42").unwrap();
    eventually(|| file.snapshot().as_deref() == Ok(&42));
}

#[test]
fn periodic_reload_recovers_without_a_directory_notification() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("value.json");
    let other = dir.path().join("other.json");
    fs::write(&path, "1").unwrap();
    fs::hard_link(&path, &other).unwrap();
    let mut options = JsonFileOptions::<u32>::default();
    options.check_interval = Duration::from_millis(50);
    let file = JsonFile::open_with_options(&path, options).unwrap();
    fs::write(other, "2").unwrap();
    eventually(|| file.snapshot().as_deref() == Ok(&2));
}

#[test]
fn oversized_input_and_output_are_not_committed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("value.json");
    let mut options = JsonFileOptions::<u32>::default();
    options.max_bytes = 3;
    let file = JsonFile::open_with_options(&path, options).unwrap();
    assert!(file
        .edit(|value| {
            *value = 1234;
            Ok(())
        })
        .is_err());
    assert_eq!(fs::read_to_string(&path).unwrap().trim(), "0");
    fs::write(&path, "1234").unwrap();
    eventually(|| file.snapshot().is_err());
}
