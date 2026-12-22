use super::*;
use gtk::{gio, prelude::*};

fn uri(path: &Path) -> String {
    gio::File::for_path(path).uri().into()
}

fn annotate(store: &Path, path: &Path, name: &str) -> Item {
    let item = for_edit(store, &uri(path)).unwrap();
    update(store, &item, Some(Annotation::parse(3, name).unwrap())).unwrap();
    for_edit(store, &uri(path)).unwrap()
}

#[test]
fn folder_move_tracks_verified_descendants_and_keeps_unrelated_records() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("store");
    let from = root.path().join("a");
    let to = root.path().join("b");
    let child = "nested/escaped %?#";
    fs::create_dir_all(from.join("nested")).unwrap();
    fs::write(from.join(child), "payload").unwrap();
    let note = annotate(&store, &from.join(child), "Follow");
    let other = root.path().join("a sibling");
    fs::hard_link(from.join(child), &other).unwrap();
    let unrelated = annotate(&store, &other, "Independent");
    add(&store, &uri(&from.join("legacy"))).unwrap();

    track_move(&store, &from, &from, &to, None, || fs::rename(&from, &to)).unwrap();
    assert_eq!(
        for_edit(&store, &uri(&to.join(child))).unwrap().annotation,
        note.annotation
    );
    assert_eq!(for_edit(&store, &uri(&other)).unwrap(), unrelated);
    assert_eq!(list(&store).unwrap(), [uri(&from.join("legacy"))]);
    assert_eq!(all(&store).unwrap().len(), 3);
}

#[test]
fn restart_finishes_verified_moves_once_at_each_publication_boundary() {
    for step in 0..=3 {
        let root = tempfile::tempdir().unwrap();
        let store = root.path().join("store");
        let from = root.path().join("old");
        let to = root.path().join("new");
        fs::write(&from, "original").unwrap();
        let old = uri(&from);
        let new = uri(&to);
        add(&store, &old).unwrap();
        let note = annotate(&store, &from, "Important");
        let lock = journal::prepare(&store, &from, &from, &to, None)
            .unwrap()
            .unwrap();
        if step >= 1 {
            fs::rename(&from, &to).unwrap();
            fs::write(&from, "replacement").unwrap();
        }
        if step >= 2 {
            let mut moved = note.clone();
            moved.uri = new.clone();
            fs::write(
                store.join(key(&new)),
                encode(&moved, true, &moved.annotation),
            )
            .unwrap();
        }
        if step == 3 {
            fs::remove_file(store.join(key(&old))).unwrap();
        }
        drop(lock); // A crashed worker cannot finish or clean up its journal.
        let expected = if step == 0 { &old } else { &new };
        let after = for_edit(&store, expected).unwrap();
        assert!(after.starred);
        assert_eq!(after.annotation, note.annotation);
        assert_eq!(all(&store).unwrap(), std::slice::from_ref(&after));
        assert_eq!(all(&store).unwrap(), [after]);
        assert_eq!(fs::read_dir(&store).unwrap().count(), 1);
        if step >= 1 {
            assert_eq!(
                for_edit(&store, &old).unwrap().annotation,
                Annotation::default()
            );
            assert_eq!(fs::read(&from).unwrap(), b"replacement");
            assert_eq!(fs::read(&to).unwrap(), b"original");
            assert!(unstar(&store, &note).is_err());
        }
    }
}

#[test]
fn restart_keeps_concurrent_edits_at_either_end_and_skips_replaced_files() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("store");
    let from = root.path().join("old");
    let to = root.path().join("new");
    fs::create_dir(&from).unwrap();
    for name in ["source", "destination", "replaced", "ok"] {
        fs::write(from.join(name), name).unwrap();
        annotate(&store, &from.join(name), name);
    }
    let lock = journal::prepare(&store, &from, &from, &to, None)
        .unwrap()
        .unwrap();
    fs::rename(&from, &to).unwrap();
    fs::rename(to.join("replaced"), root.path().join("saved")).unwrap();
    fs::write(to.join("replaced"), "other").unwrap();
    drop(lock);
    // Simulate another writer that doesn't honor the lock.
    let changed = uri(&from.join("source"));
    let occupied = uri(&to.join("destination"));
    for location in [&changed, &occupied] {
        fs::write(
            store.join(key(location)),
            format!("{HEADER}4\nNewer\n{location}"),
        )
        .unwrap();
    }
    let entries = all(&store).unwrap();
    assert_eq!(entries.len(), 5);
    for location in [changed, occupied] {
        assert!(
            entries
                .iter()
                .any(|n| n.uri == location && n.annotation.tags == "Newer")
        );
    }
    for name in ["destination", "replaced"] {
        assert!(
            entries
                .iter()
                .any(|n| n.uri == uri(&from.join(name)) && n.annotation.tags == name)
        );
    }
    assert_eq!(
        for_edit(&store, &uri(&to.join("ok")))
            .unwrap()
            .annotation
            .tags,
        "ok"
    );
    assert_eq!(entries, all(&store).unwrap());
}

#[test]
fn failed_rename_and_hard_link_are_never_replayed_as_a_move() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("store");
    let from = root.path().join("old");
    let to = root.path().join("new");
    fs::write(&from, "original").unwrap();
    let note = annotate(&store, &from, "Important");
    let result = track_move(&store, &from, &from, &to, None, || {
        Err(io::ErrorKind::Interrupted.into())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(fs::read_dir(&store).unwrap().count(), 1);
    let lock = journal::prepare(&store, &from, &from, &to, None)
        .unwrap()
        .unwrap();
    fs::hard_link(&from, &to).unwrap();
    drop(lock);
    assert_eq!(all(&store).unwrap(), [note]);
    assert_eq!(
        for_edit(&store, &uri(&to)).unwrap().annotation,
        Annotation::default()
    );
}

#[test]
fn corrupt_journal_blocks_writes_without_reverting_a_successful_move() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("store");
    let from = root.path().join("old");
    let to = root.path().join("new");
    fs::write(&from, "original").unwrap();
    let note = annotate(&store, &from, "Important");
    let journal = store.join(".pending-move");
    fs::write(&journal, b"odyssey-note-move-v99").unwrap();
    track_move(&store, &from, &from, &to, None, || fs::rename(&from, &to)).unwrap();
    assert_eq!(fs::read(&to).unwrap(), b"original");
    assert!(update(&store, &note, None).is_err());
    assert_eq!(fs::read(journal).unwrap(), b"odyssey-note-move-v99");
    assert_eq!(all(&store).unwrap(), [note]);
}

#[test]
fn visitor_stops_at_the_first_error_and_releases_the_lock() {
    let root = tempfile::tempdir().unwrap();
    for uri in ["file:///one", "file:///two"] {
        add(root.path(), uri).unwrap();
    }
    let mut seen = 0;
    let result = visit_records(root.path(), |_| {
        seen += 1;
        Err(io::ErrorKind::Interrupted.into())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(seen, 1);
    assert_eq!(all(root.path()).unwrap().len(), 2);
}

#[test]
#[ignore = "requires a private desktop Trash (D-Bus and GVfs)"]
fn alternate_restore_relocates_only_the_verified_trashed_note() {
    use crate::trash;
    crate::tests::in_private_trash_session(
        "places::library::stars::tests::alternate_restore_relocates_only_the_verified_trashed_note",
        |home| {
            let store = super::super::stars_dir();
            let original = home.join("files");
            let recovered = home.join("Recovered");
            fs::create_dir(&original).unwrap();
            fs::write(original.join("child"), "original").unwrap();
            let note = annotate(&store, &original.join("child"), "Keep");
            trash::move_to_trash(&original).unwrap();
            assert!(validate(&note).is_err());
            let start = std::time::Instant::now();
            let (key, generation) = loop {
                if let Some((key, Some(generation))) = trash::disposal_snapshot().unwrap().pop() {
                    break (key, generation);
                }
                assert!(start.elapsed().as_secs() < 5);
                std::thread::sleep(std::time::Duration::from_millis(20));
            };
            fs::create_dir(&original).unwrap();
            fs::write(original.join("child"), "replacement").unwrap();
            // The chosen folder can move while waiting for the notes lock.
            // Watch the lock open to change it after the worker pinned it.
            let chosen = home.join("chosen");
            let displaced = home.join("displaced");
            fs::create_dir(&chosen).unwrap();
            std::thread::scope(|scope| {
                use rustix::fs::inotify;
                let lock = File::open(&store).unwrap();
                lock.lock().unwrap();
                let events = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
                inotify::add_watch(&events, &store, inotify::WatchFlags::OPEN).unwrap();
                let result = scope.spawn(|| trash::restore_to(&key, generation, &chosen));
                let start = std::time::Instant::now();
                while rustix::io::read(&events, &mut [0u8; 512]) == Err(rustix::io::Errno::AGAIN) {
                    assert!(start.elapsed().as_secs() < 5);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                fs::rename(&chosen, &displaced).unwrap();
                fs::create_dir(&chosen).unwrap();
                drop(lock);
                assert!(result.join().unwrap().is_err());
            });
            assert!(!chosen.join("files").exists() && !displaced.join("files").exists());
            let Err(trash::RestoreError::Conflict(conflict)) =
                trash::restore_selected(&key, generation)
            else {
                panic!("expected an occupied original path");
            };
            assert_eq!(all(&store).unwrap(), std::slice::from_ref(&note));
            conflict
                .retry_as(std::ffi::OsStr::new("Recovered"))
                .unwrap();
            assert_eq!(fs::read(original.join("child")).unwrap(), b"replacement");
            assert_eq!(fs::read(recovered.join("child")).unwrap(), b"original");
            let restored = for_edit(&store, &uri(&recovered.join("child"))).unwrap();
            assert_eq!(restored.annotation, note.annotation);
            assert_eq!(all(&store).unwrap(), [restored]);
        },
    );
}

#[test]
fn offline_destination_keeps_the_intent_until_the_verified_file_returns() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("notes");
    let from = tmp.path().join("old");
    let to = tmp.path().join("destination");
    let offline = tmp.path().join("offline");
    fs::write(&from, "original").unwrap();
    let note = annotate(&dir, &from, "Important");
    let lock = journal::prepare(&dir, &from, &from, &to, None)
        .unwrap()
        .unwrap();
    fs::rename(&from, &to).unwrap();
    fs::rename(&to, &offline).unwrap();
    drop(lock);
    assert_eq!(all(&dir).unwrap(), std::slice::from_ref(&note));
    assert!(dir.join(".pending-move").exists());
    fs::rename(&offline, &to).unwrap();
    assert_eq!(
        for_edit(&dir, &uri(&to)).unwrap().annotation,
        note.annotation
    );
    assert!(!dir.join(".pending-move").exists());
}

#[test]
fn cancelled_directory_scan_is_discarded_and_completed_scans_are_reused() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("notes");
    let from = tmp.path().join("empty");
    let to = tmp.path().join("destination");
    fs::create_dir(&from).unwrap();
    for n in 0..8 {
        let file = tmp.path().join(format!("other{n}"));
        fs::write(&file, "original").unwrap();
        annotate(&dir, &file, "Important");
    }
    let mut index = MoveIndex::default();
    let visits = std::cell::Cell::new(0);
    let mut attempt = |limit| {
        visits.set(0);
        journal::prepare(
            &dir,
            &from,
            &from,
            &to,
            Some((&mut index, &|| {
                visits.set(visits.get() + 1);
                if visits.get() == limit {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            })),
        )
    };
    assert_eq!(attempt(3).unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(visits.get(), 3);
    assert!(!dir.join(".pending-move").exists());
    assert!(attempt(0).unwrap().is_none());
    assert_eq!(visits.get(), 8);
    assert!(attempt(0).unwrap().is_none());
    assert!(visits.get() <= 1);
    fs::write(from.join("new"), "original").unwrap();
    annotate(&dir, &from.join("new"), "New");
    assert!(attempt(0).unwrap().is_some());
    assert_eq!(visits.get(), 9);
}

#[test]
fn folder_tags_follow_verified_moves_but_never_a_replacement() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join("notes");
    let from = root.path().join("from");
    let to = root.path().join("to");
    fs::create_dir(&from).unwrap();
    fs::write(from.join("child"), "untouched").unwrap();
    let note = annotate(&store, &from, "Clients");
    track_move(&store, &from, &from, &to, None, || fs::rename(&from, &to)).unwrap();
    assert_eq!(
        for_edit(&store, &uri(&to)).unwrap().annotation,
        note.annotation
    );
    assert_eq!(all(&store).unwrap().len(), 1);
    fs::rename(&to, &from).unwrap();
    fs::create_dir(&to).unwrap();
    assert!(for_edit(&store, &uri(&to)).is_err());
}

#[test]
fn remote_tags_require_a_volume_object_and_birth_timestamp() {
    let info = gio::FileInfo::new();
    info.set_file_type(gio::FileType::Directory);
    info.set_attribute_string("id::filesystem", "share-1");
    info.set_attribute_string("id::file", "remote-1");
    info.set_attribute_uint64("time::created", 500);
    assert_eq!(
        remote_identity(&info).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
    info.set_attribute_uint32("time::created-usec", 234);
    let original = remote_identity(&info).unwrap();
    info.set_attribute_uint64("time::modified", 700);
    info.set_attribute_string("etag::value", "after-edit");
    assert_eq!(remote_identity(&info).unwrap(), original);
    info.set_attribute_string("id::file", "remote-2");
    assert_ne!(remote_identity(&info).unwrap(), original);
    info.set_attribute_string("id::file", "remote-1");
    info.set_attribute_string("id::filesystem", "share-2");
    assert_ne!(remote_identity(&info).unwrap(), original);
    info.set_attribute_string("id::filesystem", "share-1");
    info.set_attribute_uint32("time::created-usec", 235);
    assert_ne!(remote_identity(&info).unwrap(), original);
    info.set_is_symlink(true);
    assert!(remote_identity(&info).is_err());
}

#[test]
fn simultaneous_stars_with_the_same_starting_record_are_idempotent() {
    let root = tempfile::tempdir().unwrap();
    let before = Item::recent("sftp://offline.invalid/reports".to_owned());
    write(root.path(), &before, true, Annotation::default()).unwrap();
    write(root.path(), &before, true, Annotation::default()).unwrap();
    assert_eq!(all(root.path()).unwrap().len(), 1);
}
