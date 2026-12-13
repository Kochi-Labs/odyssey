use super::*;
use std::{
    collections::BTreeMap,
    os::unix::fs::{PermissionsExt, symlink},
    time::{Duration, Instant},
};

#[test]
fn trash_keys_and_alternate_names_are_single_raw_components() {
    for name in ["", ".", "..", "x/", "x/.", "/name", "x/name", "x\0y"] {
        assert!(!is_basename(Path::new(name)), "{name:?}");
    }
    assert!(is_basename(Path::new(OsStr::from_bytes(b"file\xff"))));
}

fn listing(home: &Path) -> BTreeMap<PathBuf, (PathBuf, Generation)> {
    let enumerator = gio::File::for_uri("trash:///")
        .enumerate_children(
            "standard::name,trash::orig-path,unix::device,unix::inode,standard::target-uri",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .unwrap();
    let mut rows = BTreeMap::new();
    while let Some(info) = enumerator.next_file(gio::Cancellable::NONE).unwrap() {
        if let Some(original) = original_path(&info).filter(|path| path.starts_with(home)) {
            rows.insert(
                info.name(),
                (original, Generation::from_info(&info).unwrap()),
            );
        }
    }
    rows
}

fn wait_for_rows(home: &Path, count: usize) -> BTreeMap<PathBuf, (PathBuf, Generation)> {
    let start = Instant::now();
    loop {
        let rows = listing(home);
        if rows.len() == count {
            return rows;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "Trash rows: {rows:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "requires a private desktop Trash (D-Bus and GVfs)"]
fn restore_to_after_original_parent_disappears() {
    crate::tests::in_private_trash_session(
        "trash::tests::restore_to_after_original_parent_disappears",
        |home| {
            let parent = home.join("Downloads");
            let recovery = home.join("Recovered Files");
            fs::create_dir(&parent).unwrap();
            fs::create_dir(&recovery).unwrap();
            let name = OsStr::from_bytes(b"download-\xff");
            let original = parent.join(name);
            fs::write(&original, b"first").unwrap();
            move_to_trash(&original).unwrap();
            let (key, (_, generation)) = wait_for_rows(home, 1).pop_first().unwrap();
            let item = TrashItem::resolve(&key).unwrap();
            fs::rename(&parent, home.join("Moved Downloads")).unwrap();
            assert!(restore_selected(&key, generation).is_err());
            assert!(restore_to(&key, generation, &parent).is_err());
            assert!(restore_to(&key, generation, item.record.parent().unwrap()).is_err());
            let destination = recovery.join(name);
            fs::write(&destination, b"keep").unwrap();
            let Err(RestoreError::Conflict(collision)) = restore_to(&key, generation, &recovery)
            else {
                panic!("expected a conflict at the chosen destination")
            };
            assert_eq!(collision.occupied, destination);
            let moved = home.join("Renamed Recovery Folder");
            fs::rename(&recovery, &moved).unwrap();
            symlink(item.payload.parent().unwrap(), &recovery).unwrap();
            assert!(collision.retry_as(OsStr::new("unexpected")).is_err());
            assert!(!recovery.join("unexpected").exists());
            assert!(item.record.is_file() && item.payload.is_file());
            fs::remove_file(&recovery).unwrap();
            fs::rename(&moved, &recovery).unwrap();
            assert_eq!(fs::read(&destination).unwrap(), b"keep");
            assert_eq!(fs::read(&item.payload).unwrap(), b"first");
            assert!(item.record.is_file());
            fs::remove_file(&destination).unwrap();
            restore_to(&key, generation, &recovery).unwrap();
            assert_eq!(fs::read(&destination).unwrap(), b"first");
            assert!(!item.record.exists());
            wait_for_rows(home, 0);

            move_to_trash(&destination).unwrap();
            let (new_key, (_, next)) = wait_for_rows(home, 1).pop_first().unwrap();
            assert_eq!(new_key, key);
            assert!(restore_to(&key, generation, &recovery).is_err());
            assert!(collision.retry_as(OsStr::new("stale")).is_err());
            fs::write(&destination, b"keep again").unwrap();
            let Err(RestoreError::Conflict(retry)) = restore_to(&key, next, &recovery) else {
                panic!("expected conflict with new generation")
            };
            retry.retry_as(OsStr::new("alternate")).unwrap();
            assert_eq!(fs::read(recovery.join("alternate")).unwrap(), b"first");
            assert_eq!(fs::read(destination).unwrap(), b"keep again");
            wait_for_rows(home, 0);
        },
    );
}

#[test]
#[ignore = "requires a private desktop Trash (D-Bus and GVfs)"]
fn discard_uses_confirmed_generations_and_leaves_new_arrivals() {
    crate::tests::in_private_trash_session(
        "trash::tests::discard_uses_confirmed_generations_and_leaves_new_arrivals",
        |home| {
            let gone = home.join("remove-me");
            let stale = home.join("same-name");
            let late = home.join("arrived-later");
            fs::create_dir(&gone).unwrap();
            fs::write(gone.join("nested"), b"old").unwrap();
            fs::write(&stale, b"original").unwrap();
            move_to_trash(&gone).unwrap();
            move_to_trash(&stale).unwrap();
            let expected = wait_for_rows(home, 2);
            // Only discard keys from our private fixture, even if the desktop
            // has also mounted another volume with its own Trash.
            let confirmed: Vec<_> = disposal_snapshot()
                .unwrap()
                .into_iter()
                .filter(|(key, generation)| {
                    expected
                        .get(key)
                        .is_some_and(|(_, id)| Some(*id) == *generation)
                })
                .collect();
            assert_eq!(confirmed.len(), 2);
            let stale_key = expected
                .iter()
                .find(|(_, (path, _))| path == &stale)
                .unwrap()
                .0;
            let pinned = disposal::Confirmed::pin(TrashItem::resolve(stale_key).unwrap()).unwrap();
            restore_selected(stale_key, expected[stale_key].1).unwrap();
            fs::write(&stale, b"replacement").unwrap();
            move_to_trash(&stale).unwrap();
            // Restore + re-trash reused the payload inode and public key. The
            // confirmation still holds the old .trashinfo, so deletion must fail.
            assert!(pinned.discard().is_err());
            fs::write(&late, b"keep").unwrap();
            move_to_trash(&late).unwrap();
            wait_for_rows(home, 3);
            let mut failed = Vec::new();
            for (key, generation) in confirmed {
                if discard(&key, generation).is_err() {
                    failed.push(key);
                }
            }
            assert_eq!(failed.as_slice(), std::slice::from_ref(stale_key));
            let remaining = wait_for_rows(home, 2);
            for (key, (path, generation)) in remaining {
                restore_selected(&key, generation).unwrap();
                let content = fs::read(&path).unwrap();
                assert_eq!(
                    content,
                    if path == stale {
                        b"replacement".as_slice()
                    } else {
                        b"keep"
                    }
                );
            }
            assert!(!gone.exists());
            wait_for_rows(home, 0);
        },
    );
}

#[test]
#[ignore = "requires a private desktop Trash (D-Bus and GVfs)"]
fn desktop_trash_round_trip() {
    crate::tests::in_private_trash_session("trash::tests::desktop_trash_round_trip", |home| {
        let work = home.join("downloads");
        fs::create_dir(&work).unwrap();
        let file = work.join(OsStr::from_bytes(b"download-\xff.part"));
        let folder = work.join("folder");
        let link = work.join("link");
        fs::write(&file, b"download bytes").unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside"), b"nested").unwrap();
        symlink("missing-target", &link).unwrap();

        let results =
            [&file, &work.join("absent"), &folder, &link].map(|item| move_to_trash(item).is_ok());
        assert_eq!(results, [true, false, true, true]);
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
        // Even if a volume refuses trash, its original file must survive.
        // Root bypasses directory permissions, so exercise this as a normal user.
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            let denied = work.join("denied");
            fs::create_dir(&denied).unwrap();
            let keep = denied.join("keep.part");
            fs::write(&keep, b"incomplete").unwrap();
            fs::set_permissions(&denied, fs::Permissions::from_mode(0o555)).unwrap();
            let result = move_to_trash(&keep);
            fs::set_permissions(&denied, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(result.is_err());
            assert_eq!(fs::read(keep).unwrap(), b"incomplete");
        }
        let rows = wait_for_rows(home, 3);
        let key = |path: &Path| {
            rows.iter()
                .find(|(_, (original, _))| original == path)
                .unwrap()
                .0
        };
        let file_key = key(&file);
        let selected_generation = rows[file_key].1;
        let pending = TrashItem::resolve(file_key).unwrap();
        // A permissions failure in the sidecar directory leaves the complete
        // metadata/payload pair available for a later retry.
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            let info_dir = pending.record.parent().unwrap();
            let mode = fs::metadata(info_dir).unwrap().permissions();
            fs::set_permissions(info_dir, fs::Permissions::from_mode(0o555)).unwrap();
            let blocked = restore_selected(file_key, selected_generation);
            fs::set_permissions(info_dir, mode).unwrap();
            assert!(matches!(blocked, Err(RestoreError::Other(_))));
            assert!(pending.record.is_file() && pending.payload.exists());
            assert!(!file.exists());
        }
        // An occupant appears after the original location has been resolved.
        fs::write(&file, b"existing occupant").unwrap();
        let clash = match pending.publish(file_key, &file) {
            Err(RestoreError::Conflict(clash)) => clash,
            result => panic!("expected a recoverable conflict, got {result:?}"),
        };
        assert_eq!(clash.occupied, file);
        assert_eq!(fs::read(&file).unwrap(), b"existing occupant");
        assert_eq!(fs::read(&pending.payload).unwrap(), b"download bytes");
        assert!(pending.record.is_file());
        assert!(clash.retry_as(OsStr::new("../escape")).is_err());
        let already_taken = work.join("another occupant");
        fs::write(&already_taken, b"keep both").unwrap();
        let Err(RestoreError::Conflict(again)) = clash.retry_as(OsStr::new("another occupant"))
        else {
            panic!("a second occupied destination must offer a new choice")
        };
        assert_eq!(again.occupied, already_taken);
        assert_eq!(fs::read(&already_taken).unwrap(), b"keep both");
        let alternate = OsStr::from_bytes(b"recovered-\xfe.part");
        clash.retry_as(alternate).unwrap();
        assert_eq!(fs::read(work.join(alternate)).unwrap(), b"download bytes");
        assert_eq!(fs::read(&file).unwrap(), b"existing occupant");
        assert!(!pending.record.exists());
        restore_selected(key(&folder), rows[key(&folder)].1).unwrap();
        assert_eq!(fs::read(folder.join("inside")).unwrap(), b"nested");
        restore_selected(key(&link), rows[key(&link)].1).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("missing-target"));
        wait_for_rows(home, 0);

        // A stale conflict dialog must not restore a different item which
        // reused the old desktop Trash key after another restore.
        move_to_trash(&file).unwrap();
        let rows = wait_for_rows(home, 1);
        let new_key = rows.first_key_value().unwrap().0;
        assert_eq!(new_key, file_key);
        assert!(matches!(
            clash.retry_as(OsStr::new("stale choice")),
            Err(RestoreError::Other(_))
        ));
        assert!(!work.join("stale choice").exists());
        assert!(matches!(
            restore_selected(new_key, selected_generation),
            Err(RestoreError::Other(_))
        ));
        assert!(!file.exists());
        restore_selected(new_key, rows[new_key].1).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"existing occupant");
        wait_for_rows(home, 0);
    });
}

#[test]
#[ignore = "requires a private desktop Trash (D-Bus and GVfs)"]
fn restore_selected_hard_links_and_an_active_download() {
    crate::tests::in_private_trash_session(
        "trash::tests::restore_selected_hard_links_and_an_active_download",
        |home| {
            use std::io::Write;

            let first = home.join("first");
            let second = home.join("second");
            let partial = home.join("active.part");
            fs::write(&first, b"same inode").unwrap();
            fs::hard_link(&first, &second).unwrap();
            let mut download = fs::File::create_new(&partial).unwrap();
            download.write_all(b"prefix").unwrap();
            for file in [&first, &second, &partial] {
                move_to_trash(file).unwrap();
            }
            let selected = wait_for_rows(home, 3);
            download.write_all(b"-suffix").unwrap();
            let results = [&first, &second, &partial].map(|path| {
                let (key, (_, generation)) = selected.iter().find(|(_, (p, _))| p == path).unwrap();
                restore_selected(key, *generation)
            });
            assert!(results.iter().all(Result::is_ok), "{results:?}");
            assert_eq!(
                fs::metadata(first).unwrap().ino(),
                fs::metadata(second).unwrap().ino()
            );
            assert_eq!(fs::read(partial).unwrap(), b"prefix-suffix");
            wait_for_rows(home, 0);
        },
    );
}

#[test]
#[ignore = "requires a private desktop Trash (D-Bus and GVfs)"]
fn stale_selection_after_external_restore_and_retrash_of_the_same_inode() {
    crate::tests::in_private_trash_session(
        "trash::tests::stale_selection_after_external_restore_and_retrash_of_the_same_inode",
        |home| {
            let old = home.join("same-name");
            let other = home.join("other");
            fs::create_dir(&other).unwrap();
            let new = other.join("same-name");
            fs::write(&old, b"same object").unwrap();
            move_to_trash(&old).unwrap();
            let (key, (_, snapshot)) = wait_for_rows(home, 1).pop_first().unwrap();

            // A different file manager restores the selected file, and trashes
            // the very same inode again, now with a different original parent.
            gio::File::for_uri("trash:///")
                .child(&key)
                .move_(
                    &gio::File::for_path(&old),
                    gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                    gio::Cancellable::NONE,
                    None,
                )
                .unwrap();
            wait_for_rows(home, 0);
            fs::rename(&old, &new).unwrap();
            gio::File::for_path(&new)
                .trash(gio::Cancellable::NONE)
                .unwrap();
            let (new_key, (original, current)) = wait_for_rows(home, 1).pop_first().unwrap();
            assert_eq!(new_key, key);
            assert_eq!(original, new);
            assert_eq!(
                (snapshot.device, snapshot.inode),
                (current.device, current.inode)
            );
            assert_ne!(snapshot.record, current.record);
            assert!(matches!(
                restore_selected(&key, snapshot),
                Err(RestoreError::Other(_))
            ));
            assert!(!new.exists());
            restore_selected(&key, current).unwrap();
            assert_eq!(fs::read(new).unwrap(), b"same object");
            wait_for_rows(home, 0);
        },
    );
}

#[test]
#[ignore = "measures 256 items in a private desktop Trash (D-Bus and GVfs)"]
fn measure_256_trash_and_restore() {
    fn process_cpu() -> Duration {
        let mut value = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime initializes the provided timespec on success.
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut value) },
            0
        );
        Duration::new(value.tv_sec as u64, value.tv_nsec as u32)
    }

    fn measure(work: impl FnOnce()) -> (f64, f64) {
        let wall = Instant::now();
        let cpu = process_cpu();
        work();
        (
            (wall.elapsed().as_secs_f64() * 1000.0),
            ((process_cpu() - cpu).as_secs_f64() * 1000.0),
        )
    }

    crate::tests::in_private_trash_session("trash::tests::measure_256_trash_and_restore", |home| {
        let paths: Vec<_> = (0..256)
            .map(|n| {
                let path = home.join(format!("item-{n}"));
                fs::write(&path, format!("bytes-{n}")).unwrap();
                path
            })
            .collect();
        // Warm the desktop backend; it runs out of process. Enumerations and
        // fixture checks fall outside both timed loops.
        assert!(listing(home).is_empty());
        let (trash_ms, trash_cpu_ms) = measure(|| {
            for path in &paths {
                move_to_trash(path).unwrap();
            }
        });
        let rows = wait_for_rows(home, paths.len());
        assert!(paths.iter().all(|path| !path.exists()));
        let (restore_ms, restore_cpu_ms) = measure(|| {
            for (key, (_, generation)) in &rows {
                restore_selected(key, *generation).unwrap();
            }
        });
        wait_for_rows(home, 0);
        for (n, path) in paths.iter().enumerate() {
            assert_eq!(fs::read(path).unwrap(), format!("bytes-{n}").into_bytes());
        }
        println!(
            "256 items: trash_wall_ms={trash_ms:.2} trash_process_cpu_ms={trash_cpu_ms:.2} restore_wall_ms={restore_ms:.2} restore_process_cpu_ms={restore_cpu_ms:.2}"
        );
    });
}
