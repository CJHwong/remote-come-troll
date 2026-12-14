use rc_troll_config::ConfigWatcher;
use std::{fs, sync::mpsc, time::Duration};

// FSEvents can deliver a change several seconds late when the machine is busy.
// The test checks order and content, so it only needs a wider bound than 5 s.
const DELIVERY_LIMIT: Duration = Duration::from_secs(30);

#[test]
fn follows_first_creation_atomic_replacement_deletion_and_recreation() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("absent").join("nested");
    let path = directory.join("custom.toml");
    let (send, receive) = mpsc::channel();
    let observed = path.clone();
    let watcher = ConfigWatcher::new(Some(&path), move || {
        let text = fs::read_to_string(&observed).ok();
        let _ = send.send(text);
    })
    .unwrap();
    let expect = |text: Option<&str>| {
        assert_eq!(
            receive.recv_timeout(DELIVERY_LIMIT).unwrap().as_deref(),
            text
        )
    };
    assert!(receive.recv_timeout(Duration::from_millis(300)).is_err());
    assert!(!directory.exists());
    fs::create_dir_all(&directory).unwrap();
    fs::write(&path, "first").unwrap();
    expect(Some("first"));
    let save = directory.join("new.tmp");
    fs::write(&save, "second").unwrap();
    fs::rename(save, &path).unwrap();
    expect(Some("second"));
    fs::remove_file(&path).unwrap();
    expect(None);
    fs::remove_dir(&directory).unwrap();
    fs::create_dir(&directory).unwrap();
    fs::write(&path, "third").unwrap();
    expect(Some("third"));
    fs::write(directory.join("unrelated"), "ignored").unwrap();
    assert!(receive.recv_timeout(Duration::from_millis(500)).is_err());
    drop(watcher);
    fs::write(path, "after drop").unwrap();
    assert!(receive.recv().is_err());
}

#[test]
fn observes_edits_through_a_symlink_and_retargeted_link() {
    let dir = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let file = target.path().join("config");
    fs::write(&file, "before").unwrap();
    let link = dir.path().join("selected");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    let (tx, rx) = mpsc::channel();
    let observed = link.clone();
    let _watch = ConfigWatcher::new(Some(&link), move || {
        let _ = tx.send(fs::read_to_string(&observed).ok());
    })
    .unwrap();
    fs::write(&file, "written").unwrap();
    assert_eq!(
        rx.recv_timeout(DELIVERY_LIMIT).unwrap().as_deref(),
        Some("written")
    );
    let other = target.path().join("other");
    fs::write(&other, "other").unwrap();
    let replacement = dir.path().join("replacement");
    std::os::unix::fs::symlink(&other, &replacement).unwrap();
    fs::rename(replacement, &link).unwrap();
    assert_eq!(
        rx.recv_timeout(DELIVERY_LIMIT).unwrap().as_deref(),
        Some("other")
    );
    fs::write(other, "updated").unwrap();
    assert_eq!(
        rx.recv_timeout(DELIVERY_LIMIT).unwrap().as_deref(),
        Some("updated")
    );
}
