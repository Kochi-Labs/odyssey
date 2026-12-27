use super::*;
use copy::Outcome;

#[test]
fn space_updates_reach_sibling_panes_on_the_same_share() {
    let file = |uri| gio::Vfs::local().file_for_uri(uri);
    let sibling = Directory::for_folder(&file("smb://nas/public/sibling"));
    let other = Directory::for_folder(&file("smb://nas/private/other"));
    let updates = Rc::new(Cell::new(0));
    let seen = updates.clone();
    sibling.connect_space_refresh(move |_| seen.set(seen.get() + 1));
    let unrelated = Rc::new(Cell::new(false));
    let sent = unrelated.clone();
    other.connect_space_refresh(move |_| sent.set(true));
    watch(&sibling);
    watch(&other);
    refresh_local_space();
    assert_eq!(updates.get(), 0);
    refresh_space_at(&file("smb://nas/public/output"));
    assert_eq!(updates.get(), 1);
    unwatch(&sibling);
    refresh_space_at(&file("smb://nas/public/output"));
    assert_eq!(updates.get(), 1);
    assert!(!unrelated.get());
    unwatch(&other);
}

fn transfer(
    item: &mut Item,
    journal: Option<&Journal>,
    cancel: &gio::Cancellable,
    progress: &mut dyn FnMut(i64, i64),
) -> Result<Outcome, glib::Error> {
    copy::transfer(
        item,
        journal,
        &mut Vec::new(),
        cancel,
        &mut |n, total, _| progress(n, total),
    )
}
use std::{fs, path::Path};

fn item(source: gio::File, target: gio::File) -> Item {
    Item {
        source,
        target,
        started: false,
        moving: false,
        version: None,
        reviewed_parent: None,
    }
}

pub(crate) fn round_trip(local: &Path, share: &gio::File) {
    let source = local.join("folder # α");
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join(".hidden"), []).unwrap();
    let bytes: Vec<u8> = (0..2_000_000).map(|i| (i % 251) as u8).collect();
    fs::write(source.join("large"), &bytes).unwrap();
    let remote = share.child("folder # α");
    let mut upload = item(gio::File::for_path(&source), remote.clone());
    let cancel = gio::Cancellable::new();
    let copy = |request: &mut Item| transfer(request, None, &cancel, &mut |_, _| {});
    assert!(matches!(copy(&mut upload).unwrap(), Outcome::Done));
    assert!(matches!(
        copy(&mut item(gio::File::for_path(&source), remote.clone())).unwrap(),
        Outcome::Conflict(_)
    ));
    // A second server-side path must also use the staged copy, never
    // consume the input, and retain empty folders and hidden children.
    let second = share.child("server copy");
    assert!(matches!(
        copy(&mut item(remote.clone(), second.clone())).unwrap(),
        Outcome::Done
    ));
    assert!(
        remote
            .child("large")
            .query_exists(None::<&gio::Cancellable>)
    );
    let dest = local.join("download");
    let mut download = item(second, gio::File::for_path(&dest));
    let interrupted = gio::Cancellable::new();
    let result = transfer(&mut download, None, &interrupted, &mut |n, _| {
        if n > 0 {
            interrupted.cancel()
        }
    });
    assert!(result.is_err() && !dest.exists());
    assert!(
        fs::read_dir(local)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with(".odyssey-"))
    );
    assert!(matches!(copy(&mut download).unwrap(), Outcome::Done));
    assert_eq!(fs::read(dest.join("large")).unwrap(), bytes);
    assert!(dest.join("empty").is_dir() && dest.join(".hidden").is_file());
    if !share.is_native() {
        let original = source.join("large");
        let server_file = share.child("move-upload");
        let mut up = item(gio::File::for_path(&original), server_file.clone());
        up.moving = true;
        assert!(matches!(copy(&mut up).unwrap(), Outcome::Retained));
        assert_eq!(fs::read(&original).unwrap(), bytes);
        let renamed = share.child("move-renamed");
        let mut same = item(server_file.clone(), renamed.clone());
        same.moving = true;
        let meta = copy::info(&server_file, &cancel).unwrap();
        let can_rename = copy::identifiable(&meta) && edit::may_rename(&meta);
        let result = copy(&mut same).unwrap();
        assert_eq!(matches!(result, Outcome::Done), can_rename);
        assert_eq!(
            server_file.query_exists(gio::Cancellable::NONE),
            !can_rename
        );
        let down_path = local.join("move-download");
        let mut down = item(renamed.clone(), gio::File::for_path(&down_path));
        down.moving = true;
        assert!(matches!(copy(&mut down).unwrap(), Outcome::Retained));
        assert_eq!(fs::read(down_path).unwrap(), bytes);
        assert_eq!(
            renamed
                .load_contents(gio::Cancellable::NONE)
                .unwrap()
                .0
                .as_ref(),
            bytes
        );
    }
    let check = local.join("existing");
    let mut conflict = item(remote.child("large"), gio::File::for_path(&check));
    fs::write(&check, b"other client").unwrap();
    assert!(matches!(copy(&mut conflict).unwrap(), Outcome::Conflict(_)));
    assert_eq!(fs::read(&check).unwrap(), b"other client");
}

#[test]
fn streamed_tree_cancellation_retry_and_conflicts() {
    let source = tempfile::tempdir().unwrap();
    let share = tempfile::tempdir().unwrap();
    round_trip(source.path(), &gio::File::for_path(share.path()));
}

#[test]
fn changed_source_and_concurrent_publication_never_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = dir.path().join("dst");
    fs::write(&src, vec![7; 1_000_000]).unwrap();
    let mut request = item(gio::File::for_path(&src), gio::File::for_path(&dst));
    let cancel = gio::Cancellable::new();
    let result = transfer(&mut request, None, &cancel, &mut |_, _| {
        if !dst.exists() {
            fs::write(&dst, b"late").unwrap();
        }
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&dst).unwrap(), b"late");
    fs::remove_file(&dst).unwrap();
    fs::write(&src, b"changed").unwrap();
    assert!(transfer(&mut request, None, &cancel, &mut |_, _| {}).is_err());
    assert!(!dst.exists());
}

#[test]
fn worker_rejects_unsupported_endpoints_before_accessing_either_file() {
    let folder = tempfile::tempdir().unwrap();
    let local = gio::File::for_path(folder.path().join("missing"));
    let other = gio::Vfs::local().file_for_uri("archive:///entry");
    for mut request in [item(local.clone(), other.clone()), item(other, local)] {
        let error =
            transfer(&mut request, None, &gio::Cancellable::new(), &mut |_, _| {}).unwrap_err();
        assert_eq!(
            copy::diagnostic(&error),
            odyssey_core::backend::Denied::Unsupported.to_string()
        );
        assert!(!request.started);
    }
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn link_and_recursive_destinations_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = gio::File::for_path(dir.path());
    std::os::unix::fs::symlink(dir.path(), dir.path().join("link")).unwrap();
    for src in [root.clone(), root.child("link")] {
        let mut request = item(src, root.child("copy"));
        assert!(transfer(&mut request, None, &gio::Cancellable::new(), &mut |_, _| {}).is_err());
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
#[ignore = "run with cargo run --locked --example network-fixture -- measure on a private desktop"]
fn delayed_listing() {
    let Ok(port) = std::env::var("ODYSSEY_MEASURE_DAV_PORT") else {
        return;
    };
    let port: u16 = port.parse().unwrap();
    let count: u32 = std::env::var("ODYSSEY_MEASURE_COUNT")
        .unwrap()
        .parse()
        .unwrap();
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.ListingTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let directory = Directory::for_folder(&gio::File::for_path(empty.path()));
    let tabs = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
    let page = tabs.initial_page();
    let window = app.active_window().unwrap();
    let context = glib::MainContext::default();
    let wait = |ready: &dyn Fn() -> bool| {
        context.block_on(async {
            let deadline = Instant::now() + Duration::from_secs(45);
            while !ready() {
                assert!(Instant::now() < deadline, "{}", directory.status());
                glib::timeout_future(Duration::from_millis(2)).await;
            }
        })
    };
    wait(&|| directory.is_ready() && page.list.is_mapped());
    let painted = Rc::new(Cell::new(None));
    let clock = window.frame_clock().unwrap();
    let frame = painted.clone();
    let model = directory.clone();
    let id = clock.connect_after_paint(move |_| {
        if model.n_items() == count && frame.get().is_none() {
            frame.set(Some(Instant::now()));
        }
    });
    let cpu = || {
        let mut t = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: t is a valid, writable timespec.
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) },
            0
        );
        t.tv_sec as f64 * 1000. + t.tv_nsec as f64 / 1e6
    };
    let gap = Rc::new(Cell::new(Duration::ZERO));
    let longest = gap.clone();
    let mut previous = Instant::now();
    let heartbeat = glib::timeout_add_local(Duration::from_millis(10), move || {
        longest.set(longest.get().max(previous.elapsed()));
        previous = Instant::now();
        glib::ControlFlow::Continue
    });
    let initial_cpu = cpu();
    let start = Instant::now();
    directory.open(&gio::File::for_uri(&format!("dav://127.0.0.1:{port}/")));
    wait(&|| directory.is_ready() && directory.n_items() == count);
    let full = start.elapsed();
    wait(&|| painted.get().is_some());
    clock.disconnect(id);
    page.view.show_type_column();
    for key in [
        crate::scan::SortKey::Size,
        crate::scan::SortKey::Size,
        crate::scan::SortKey::Modified,
    ] {
        directory.sort_by(key);
        wait(&|| !directory.is_reordering());
    }
    directory.group_by(crate::directory::GroupBy::Month);
    wait(&|| !directory.is_reordering());
    assert_eq!(directory.n_items(), count);
    for pos in [count - 1, 0] {
        let _ = page
            .list
            .activate_action("list.scroll-to-item", Some(&pos.to_variant()));
        context.block_on(glib::timeout_future(Duration::from_millis(220)));
    }
    heartbeat.remove();
    let elapsed = cpu() - initial_cpu;
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let rss = status
        .lines()
        .find(|line| line.starts_with("VmRSS:"))
        .unwrap();
    println!(
        "entries={count} count_ms={:.1} paint_ms={:.1} cpu_ms={elapsed:.1} max_gap_ms={:.1} {rss}",
        full.as_secs_f64() * 1e3,
        painted.get().unwrap().duration_since(start).as_secs_f64() * 1e3,
        gap.get().as_secs_f64() * 1e3
    );
    window.close();
}

pub(crate) fn dav_download(home: &Path, share: &gio::File) {
    let target = home.join("download.bin");
    let mut request = item(share.child("resume.bin"), gio::File::for_path(&target));
    let cancel = gio::Cancellable::new();
    let meta = copy::info(&request.source, &cancel).unwrap();
    let record = Journal::new();
    let stopped = transfer(&mut request, Some(&record), &cancel, &mut |n, _| {
        if n >= 128 * 1024 {
            cancel.cancel();
        }
    });
    assert!(stopped.unwrap_err().matches(gio::IOErrorEnum::Cancelled));
    let saved = record.offset() as i64;
    assert!((128 * 1024..512 * 1024).contains(&saved) && !target.exists());
    let mut verified = 0;
    let mut appended = 0;
    let result = copy::transfer(
        &mut request,
        Some(&record),
        &mut Vec::new(),
        &gio::Cancellable::new(),
        &mut |done, _, delta| {
            if done == saved {
                verified += delta as i64;
            } else {
                appended += delta as i64;
            }
            assert_eq!(done, saved + appended);
        },
    );
    assert!(matches!(result.unwrap(), Outcome::Done));
    let start: i64 = fs::read_to_string(home.join("last-dav-range"))
        .unwrap()
        .parse()
        .unwrap();
    println!(
        "WebDAV ETag={:?} saved={saved} last_GET_offset={start} verified={verified} appended={appended}",
        meta.attribute_string("etag::value")
    );
    assert_eq!(
        start, saved,
        "server did not receive the expected byte range"
    );
    assert_eq!(verified, 0);
    assert_eq!(saved + appended, 512 * 1024);
    let bytes = fs::read(&target).unwrap();
    assert_eq!(bytes.len(), 512 * 1024);
    for (i, block) in bytes.as_chunks::<8192>().0.iter().enumerate() {
        assert!(block.iter().all(|&byte| byte == i as u8));
    }
    record.discard();

    // A fully written checkpoint still needs publication. Trying to fetch
    // an empty suffix would trigger HTTP 416 on this server.
    let end = home.join("complete.bin");
    let mut complete = item(request.source.clone(), gio::File::for_path(&end));
    let cancel = gio::Cancellable::new();
    let stopped = transfer(&mut complete, Some(&record), &cancel, &mut |done, total| {
        if done == total {
            cancel.cancel();
        }
    });
    assert!(stopped.unwrap_err().matches(gio::IOErrorEnum::Cancelled));
    assert_eq!(record.offset(), bytes.len() as u64);
    fs::remove_file(home.join("last-dav-range")).unwrap();
    transfer(
        &mut complete,
        Some(&record),
        &gio::Cancellable::new(),
        &mut |_, _| panic!("unexpected GET"),
    )
    .unwrap();
    assert!(!home.join("last-dav-range").exists());
    assert_eq!(fs::read(end).unwrap(), bytes);
    record.discard();
}

fn paused_download(local: &Path, remote: &gio::File, expected: &[u8]) {
    use std::os::unix::fs::FileExt;
    let target = local.join("paused");
    let mut request = item(remote.clone(), gio::File::for_path(&target));
    let record = Journal::new();
    let mut received = 0;
    // A validation read counts towards bandwidth but never advances the
    // saved position. Pause twice to verify both paths.
    for stop_at in [128 * 1024, 512 * 1024] {
        let cancel = gio::Cancellable::new();
        let saved = received;
        let mut validated = 0;
        let result = copy::transfer(
            &mut request,
            Some(&record),
            &mut Vec::new(),
            &cancel,
            &mut |done, _, delta| {
                if done == saved as i64 {
                    validated += delta;
                } else {
                    received += delta;
                }
                assert_eq!(done, received as i64);
                if received >= stop_at {
                    cancel.cancel();
                }
            },
        );
        assert!(result.unwrap_err().matches(gio::IOErrorEnum::Cancelled));
        assert_eq!(record.offset(), received as u64);
        assert_eq!(validated, saved);
        assert!(!target.exists());
    }
    let stage = fs::read_dir(local)
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".odyssey-transfer-")
        })
        .unwrap()
        .path();
    let partial = stage.join("payload");
    assert_eq!(fs::read(&partial).unwrap(), &expected[..received]);
    let pause = gio::Cancellable::new();
    let stopped = transfer(&mut request, Some(&record), &pause, &mut |done, _| {
        assert_eq!(done, received as i64);
        pause.cancel();
    });
    assert!(stopped.unwrap_err().matches(gio::IOErrorEnum::Cancelled));
    assert_eq!(record.offset(), received as u64);
    // Rewrite a byte far from the boundary and a byte in the suffix on
    // the disposable server. SFTP reports the same metadata for both.
    let backing = local.parent().unwrap().join("share/upload-recovery");
    let file = fs::File::options().write(true).open(backing).unwrap();
    let modified = file.metadata().unwrap().modified().unwrap();
    file.write_all_at(&[expected[0] ^ 1], 0).unwrap();
    file.write_all_at(&[expected[received] ^ 1], received as u64)
        .unwrap();
    file.set_modified(modified).unwrap();
    let active = gio::Cancellable::new();
    assert_eq!(
        copy::revision(&copy::info(remote, &active).unwrap()),
        request.version
    );
    let changed = transfer(&mut request, Some(&record), &active, &mut |done, _| {
        assert_eq!(done, received as i64);
    });
    assert!(copy::diagnostic(&changed.unwrap_err()).contains("Source contents changed"));
    assert!(!target.exists());
    assert_eq!(fs::read(&partial).unwrap(), &expected[..received]);
    let mut retry = || {
        transfer(
            &mut request,
            Some(&record),
            &gio::Cancellable::new(),
            &mut |_, _| panic!("unexpected streaming"),
        )
    };
    fs::write(&target, b"other client").unwrap();
    assert!(copy::diagnostic(&retry().unwrap_err()).contains("already exists"));
    assert_eq!(fs::read(&target).unwrap(), b"other client");
    fs::remove_file(&target).unwrap();
    // Same size, same inode, different bytes must never be published.
    fs::write(&partial, vec![255; received]).unwrap();
    assert!(copy::diagnostic(&retry().unwrap_err()).contains("Saved download"));
    assert!(!target.exists());
    record.discard();
    assert!(!stage.exists() && journal::load().is_empty());
}

#[test]
fn resumed_download_rechecks_local_prefix_and_stage_before_appending() {
    // Use a local GIO stream for deterministic injection at the exact
    // boundary between local verification and remote prefix replay.
    for change in ["rewrite", "relocate", "append-edit", "untouched"] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let target = dir.path().join("target");
        let bytes = vec![42; 256 * 1024];
        fs::write(&source, &bytes).unwrap();
        let mut request = item(gio::File::for_path(&source), gio::File::for_path(&target));
        let cancel = gio::Cancellable::new();
        let meta = copy::info(&request.source, &cancel).unwrap();
        request.version = copy::revision(&meta);
        let mut journal = Journal::new();
        journal.path = dir.path().join("state/checkpoint");
        let mut buffer = Vec::new();
        let stopped = download::transfer(
            &request,
            &meta,
            &journal,
            &mut buffer,
            &cancel,
            &mut |_, _, _| cancel.cancel(),
        );
        assert!(stopped.unwrap_err().matches(gio::IOErrorEnum::Cancelled));
        let saved = journal.offset();
        assert_eq!(saved, 128 * 1024);
        let stage = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".odyssey-transfer-")
            })
            .unwrap()
            .path();
        let payload = stage.join("payload");
        let parked = dir.path().join("parked");
        let mut injected = false;
        let retry = download::transfer(
            &request,
            &meta,
            &journal,
            &mut buffer,
            &gio::Cancellable::new(),
            &mut |done, _, _| {
                if !injected && change == "append-edit" {
                    if done as u64 > saved {
                        use std::os::unix::fs::FileExt;
                        let fd = fs::File::options().write(true).open(&payload).unwrap();
                        fd.write_all_at(&[0x1e], 0).unwrap();
                        injected = true;
                    }
                } else if !injected {
                    assert_eq!(done as u64, saved);
                    injected = true;
                    match change {
                        "rewrite" => {
                            fs::write(&payload, vec![7; saved as usize]).unwrap();
                            fs::File::open(&payload)
                                .unwrap()
                                .set_modified(std::time::UNIX_EPOCH)
                                .unwrap();
                        }
                        "relocate" => fs::rename(&stage, &parked).unwrap(),
                        _ => (),
                    }
                }
            },
        );
        assert!(injected);
        if change == "untouched" {
            retry.unwrap();
            assert_eq!(fs::read(target).unwrap(), bytes);
        } else {
            assert!(copy::diagnostic(&retry.unwrap_err()).contains("Saved download"));
            assert!(!target.exists());
            assert_eq!(journal.offset(), saved);
            if change == "append-edit" {
                assert_eq!(fs::read(payload).unwrap()[0], 0x1e);
            } else if change == "rewrite" {
                assert_eq!(fs::read(payload).unwrap(), vec![7; saved as usize]);
            } else {
                assert_eq!(
                    fs::read(parked.join("payload")).unwrap(),
                    &bytes[..saved as usize]
                );
            }
        }
    }
}

#[test]
fn upload_matches_the_reviewed_descriptor_before_sending_any_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    fs::write(&path, b"first").unwrap();
    let mut request = item(
        gio::File::for_path(&path),
        gio::File::for_path(dir.path().join("out")),
    );
    let active = gio::Cancellable::new();
    let meta = copy::info(&request.source, &active).unwrap();
    request.version = copy::revision(&meta);
    fs::rename(&path, dir.path().join("original")).unwrap();
    fs::write(&path, b"other").unwrap();
    let mut journal = Journal::new();
    journal.path = dir.path().join("private/record");
    let mut sent = 0;
    assert!(
        upload::transfer(
            &request,
            &meta,
            &journal,
            &mut Vec::new(),
            &active,
            &mut |_, _, bytes| sent += bytes
        )
        .is_err()
    );
    assert_eq!(sent, 0);
    assert!(journal.upload().is_none());
}

#[test]
fn resumed_upload_rejects_damaged_or_substituted_stages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    fs::write(&path, b"abcdef").unwrap();
    let dest = dir.path().join("out");
    let mut request = item(gio::File::for_path(&path), gio::File::for_path(&dest));
    let active = gio::Cancellable::new();
    let meta = copy::info(&request.source, &active).unwrap();
    request.version = copy::revision(&meta);
    let mut journal = Journal::new();
    journal.path = dir.path().join("private/record");
    let id = glib::uuid_string_random();
    let stage = dir.path().join(format!(".odyssey-{id}"));
    journal.save_upload(&request, &id, 2).unwrap();
    for damaged in ["xyz", "abcdefg", "abc"] {
        fs::write(&stage, damaged).unwrap();
        let mut replaced = false;
        let result = upload::transfer(
            &request,
            &meta,
            &journal,
            &mut Vec::new(),
            &active,
            &mut |done, total, _| {
                if done == total && !replaced {
                    fs::rename(&stage, dir.path().join("moved")).unwrap();
                    fs::write(&stage, b"second").unwrap();
                    replaced = true;
                }
            },
        );
        assert_eq!(replaced, damaged == "abc");
        assert!(result.is_err());
        assert!(!dest.exists());
        assert_eq!(
            fs::read_to_string(&stage).unwrap(),
            if replaced { "second" } else { damaged }
        );
    }
}

#[test]
fn resumed_upload_uses_the_validated_length_even_when_acknowledgements_differ() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    fs::write(&path, b"abcdef").unwrap();
    let active = gio::Cancellable::new();
    for offset in [2, 4, 6] {
        let dest = dir.path().join(format!("out-{offset}"));
        let mut request = item(gio::File::for_path(&path), gio::File::for_path(&dest));
        let meta = copy::info(&request.source, &active).unwrap();
        request.version = copy::revision(&meta);
        let mut journal = Journal::new();
        journal.path = dir.path().join("private/record");
        let id = glib::uuid_string_random();
        let stage = dir.path().join(format!(".odyssey-{id}"));
        fs::write(&stage, &b"abcdef"[..offset]).unwrap();
        journal.save_upload(&request, &id, 3).unwrap();
        let mut checked = 0;
        let mut written = 0;
        upload::transfer(
            &request,
            &meta,
            &journal,
            &mut Vec::new(),
            &active,
            &mut |done, _, delta| {
                if done == offset as i64 {
                    checked += delta;
                } else {
                    written += delta;
                    assert_eq!(done as usize, offset + written);
                }
            },
        )
        .unwrap();
        assert_eq!((checked, written), (offset, 6 - offset));
        assert_eq!(fs::read(dest).unwrap(), b"abcdef");
        journal.discard();
    }
}

// Check the fixture independently of Odyssey. Ubuntu's rclone 1.60 truncates
// an existing file on append even with VFS caching. Newer servers preserve it.
fn append_truncates(share: &gio::File, cancel: &gio::Cancellable) -> bool {
    let probe = share.child("append-probe");
    let stream = probe
        .create(gio::FileCreateFlags::PRIVATE, Some(cancel))
        .unwrap();
    assert_eq!(stream.write(b"x", Some(cancel)).unwrap(), 1);
    stream.close(Some(cancel)).unwrap();
    let stream = probe
        .append_to(gio::FileCreateFlags::PRIVATE, Some(cancel))
        .unwrap();
    let size = copy::info(&probe, cancel).unwrap().size();
    stream.close(Some(cancel)).unwrap();
    assert!(matches!(size, 0 | 1));
    size == 0
}

// Reopen a durable checkpoint with a fresh client-side job. Count validation
// separately so rewriting the prefix cannot pass just by producing correct bytes.
pub(crate) fn resumable_upload(local: &Path, share: &gio::File) {
    let path = local.join("folder # α/large");
    let dest = share.child("resumed-upload");
    let mut request = item(gio::File::for_path(&path), dest.clone());
    let record = Journal::new();
    let pause = gio::Cancellable::new();
    let offset = 512 * 1024;
    let stopped = transfer(&mut request, Some(&record), &pause, &mut |done, _| {
        if done >= offset {
            pause.cancel();
        }
    });
    assert!(stopped.is_err() && pause.is_cancelled());
    assert!(!dest.query_exists(gio::Cancellable::NONE));
    assert_eq!(record.offset(), offset as u64);
    drop(record);
    let (record, mut recovered) = journal::load().pop().unwrap();
    let mut validated = 0;
    let mut uploaded = 0;
    let mut readback = 0;
    let active = gio::Cancellable::new();
    let truncates = append_truncates(share, &active);
    let result = copy::transfer(
        &mut recovered,
        Some(&record),
        &mut Vec::new(),
        &active,
        &mut |done, total, delta| {
            if done == offset {
                validated += delta as i64;
            } else if offset + uploaded == done && done == total {
                readback += delta as i64;
            } else {
                uploaded += delta as i64;
                assert_eq!(done, offset + uploaded);
            }
        },
    );
    assert_eq!(validated, offset);
    let record = if truncates {
        let message = copy::diagnostic(&result.unwrap_err());
        assert!(
            message.contains("append position") && message.contains("Restart Upload"),
            "{message}"
        );
        assert_eq!((uploaded, readback), (0, 0));
        assert!(!dest.query_exists(Some(&active)));
        let stage = share.child(format!(".odyssey-{}", record.upload().unwrap()));
        assert_eq!(copy::info(&stage, &active).unwrap().size(), 0);
        let job = Job::new(VecDeque::from([recovered]), record, State::Failed);
        job.restart_upload();
        let fresh = job.journal.borrow().clone();
        assert!(fresh.upload().is_none());
        let mut request = job.items.borrow_mut().pop_front().unwrap();
        assert!(matches!(
            transfer(&mut request, Some(&fresh), &active, &mut |_, _| {}).unwrap(),
            Outcome::Done
        ));
        fresh
    } else {
        assert!(matches!(result.unwrap(), Outcome::Done));
        assert!(readback == 0 || readback == offset + uploaded);
        assert_eq!(offset + uploaded, fs::metadata(&path).unwrap().len() as i64);
        record
    };
    assert_eq!(
        dest.load_contents(gio::Cancellable::NONE)
            .unwrap()
            .0
            .as_ref(),
        fs::read(&path).unwrap()
    );
    record.discard();
}

// Called only in the disposable, authenticated SFTP session.
pub(crate) fn lost_connection(
    local: &Path,
    share: &gio::File,
    stop: impl FnOnce(),
    reconnect: impl FnOnce(),
) {
    // Stop an upload, release the checkpoint lock as if Odyssey exited,
    // then lose the acknowledgement after the next successful publish.
    let source = local.join("folder # α/large");
    let dest = share.child("upload-recovery");
    for offset in [4096, 512 * 1024] {
        let mut upload = item(gio::File::for_path(&source), dest.clone());
        let cancel = gio::Cancellable::new();
        let record = Journal::new();
        let result = transfer(&mut upload, Some(&record), &cancel, &mut |n, _| {
            if n >= offset {
                cancel.cancel();
            }
        });
        assert!(result.is_err() && cancel.is_cancelled());
        assert!(!dest.query_exists(gio::Cancellable::NONE));
        drop(record);
        let (record, recovered) = journal::load().pop().unwrap();
        if offset == 4096 {
            record.discard();
            continue;
        }
        let active = gio::Cancellable::new();
        // Servers that cannot append still allow an explicit fresh upload.
        let job = Job::new(VecDeque::from([recovered]), record, State::Paused);
        job.restart_upload();
        assert!(job.state.get() == State::Waiting);
        let mut recovered = job.items.borrow_mut().pop_front().unwrap();
        let record = job.journal.borrow().clone();
        assert!(record.upload().is_none());
        assert!(matches!(
            transfer(&mut recovered, Some(&record), &active, &mut |done, _| {
                // Cross an SFTP timestamp tick. Older rclone reports different
                // stream and file modification times for the same upload.
                if done == 128 * 1024 {
                    std::thread::sleep(std::time::Duration::from_millis(1050));
                }
            })
            .unwrap(),
            Outcome::Done
        ));
        drop(job);
        drop(record);
        let (record, mut recovered) = journal::load().pop().unwrap();
        let err = transfer(&mut recovered, Some(&record), &active, &mut |_, _| {
            panic!("replayed")
        })
        .unwrap_err();
        assert!(copy::diagnostic(&err).contains("may have finished"));
        assert_eq!(
            dest.load_contents(gio::Cancellable::NONE)
                .unwrap()
                .0
                .as_ref(),
            fs::read(&source).unwrap()
        );
        record.discard();
    }
    paused_download(local, &dest, &fs::read(&source).unwrap());
    let target = local.join("recovered");
    let mut request = item(share.child("interrupted"), gio::File::for_path(&target));
    let cancel = gio::Cancellable::new();
    let mut stop = Some(stop);
    let record = Journal::new();
    let mut saved = 0;
    let result = transfer(&mut request, Some(&record), &cancel, &mut |done, total| {
        saved = done;
        if done >= 1024 * 1024
            && done < total
            && let Some(stop) = stop.take()
        {
            stop();
        }
    });
    assert!(stop.is_none(), "server was never interrupted: {result:?}");
    assert!(result.is_err() && !target.exists());
    assert!(
        journal::load().is_empty(),
        "another instance can claim an active job"
    );
    drop(record);
    drop(request);
    reconnect();
    let mut recovered = journal::load();
    assert_eq!(recovered.len(), 1);
    let (record, mut request) = recovered.pop().unwrap();
    assert!(request.source.equal(&share.child("interrupted")));
    assert_eq!(record.offset(), saved as u64);
    // An abrupt exit can leave uncheckpointed data after the saved prefix.
    let stage = fs::read_dir(local)
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".odyssey-transfer-")
        })
        .unwrap()
        .path();
    let mut tail = fs::File::options()
        .append(true)
        .open(stage.join("payload"))
        .unwrap();
    std::io::Write::write_all(&mut tail, b"uncommitted").unwrap();
    drop(tail);
    let mut streamed = 0;
    let mut validated = 0;
    let mut progress = |done, total, delta: usize| {
        if done == saved {
            validated += delta as i64;
        } else {
            streamed += delta as i64;
        }
        assert_eq!(done, saved + streamed, "rewrote the saved prefix");
        assert_eq!(total, 16 * 1024 * 1024);
    };
    assert!(matches!(
        copy::transfer(
            &mut request,
            Some(&record),
            &mut Vec::new(),
            &cancel,
            &mut progress
        )
        .unwrap(),
        Outcome::Done
    ));
    assert_eq!(saved + streamed, 16 * 1024 * 1024);
    assert_eq!(validated, saved);
    assert!(saved >= 1024 * 1024 && streamed > 0);
    record.discard();
    assert!(journal::load().is_empty());
    use std::io::Read;
    let mut file = fs::File::open(target).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 16 * 1024 * 1024);
    let mut block = [0; 65536];
    for n in 0..256 {
        file.read_exact(&mut block).unwrap();
        assert!(block.iter().all(|&b| b == n as u8));
    }
    assert!(fs::read_dir(local).unwrap().flatten().all(|e| {
        !e.file_name()
            .to_string_lossy()
            .starts_with(".odyssey-transfer-")
    }));
}

#[test]
#[ignore = "requires private GTK and D-Bus"]
fn operations_skip_and_keep_both_preserve_completed_items() {
    crate::tests::in_private_trash_session(
        "network::tests::operations_skip_and_keep_both_preserve_completed_items",
        |home| {
            use crate::tests::{find, wait_for};
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.NetworkTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let source = home.join("sources");
            let destination = home.join("target");
            fs::create_dir(&source).unwrap();
            fs::create_dir(&destination).unwrap();
            let clipboard = gdk::Display::default().unwrap().clipboard();
            let cut = gdk::ContentProvider::for_value(&"original cut".to_value());
            let other = gdk::ContentProvider::for_value(&"replacement".to_value());
            for (skipped, retained, replaced) in
                [(1, 0, false), (0, 1, false), (0, 0, true), (0, 0, false)]
            {
                clipboard.set_content(Some(&cut)).unwrap();
                let job = Job::new(VecDeque::new(), Journal::new(), State::Finished);
                job.cut.replace(Some((clipboard.clone(), cut.downgrade())));
                job.skipped.set(skipped);
                job.retained.set(retained);
                if replaced {
                    clipboard.set_content(Some(&other)).unwrap();
                }
                job.finish_cut();
                let expected = if replaced {
                    Some(&other)
                } else if skipped + retained > 0 {
                    Some(&cut)
                } else {
                    None
                };
                assert_eq!(clipboard.content().as_ref(), expected);
            }
            let names = ["first", "second", "third"];
            let files = names.map(|name| {
                fs::write(source.join(name), name).unwrap();
                gio::File::for_path(source.join(name))
            });
            for name in &names[1..] {
                fs::write(destination.join(name), b"existing").unwrap();
            }
            let folder = gio::File::for_path(&destination);
            let directory = Directory::for_folder(&folder);
            let _tabs = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let window = app.active_window().unwrap();
            wait_for(|| directory.is_ready() && window.is_mapped());
            let button = |label: &str| {
                find(window.upcast_ref(), &|b: &gtk::Button| {
                    b.is_mapped() && b.label().as_deref() == Some(label)
                })
            };
            assert!(submit(
                window.upcast_ref(),
                files.into(),
                folder.clone(),
                false
            ));
            assert!(busy(&folder));
            wait_for(|| button("Skip").is_some());
            assert_eq!(fs::read(destination.join("first")).unwrap(), b"first");
            fs::write(destination.join("first"), b"other edit").unwrap();
            button("Skip").unwrap().emit_clicked();
            wait_for(|| button("Keep Both").is_some());
            assert!(button("Cancel").is_some());
            fs::write(destination.join("third"), b"concurrent edit").unwrap();
            button("Keep Both").unwrap().emit_clicked();
            wait_for(|| button("Dismiss").is_some());
            assert!(!busy(&folder));
            assert_eq!(fs::read(destination.join("first")).unwrap(), b"other edit");
            assert_eq!(fs::read(destination.join("second")).unwrap(), b"existing");
            assert_eq!(
                fs::read(destination.join("third")).unwrap(),
                b"concurrent edit"
            );
            let copies = fs::read_dir(&destination)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("third (copy "))
                .collect::<Vec<_>>();
            assert_eq!(copies.len(), 1);
            assert_eq!(fs::read(copies[0].path()).unwrap(), b"third");
            button("Dismiss").unwrap().emit_clicked();
            assert!(JOBS.with_borrow(|jobs| jobs.is_empty()));
            window.close();
        },
    );
}

#[test]
#[ignore = "isolated release transfer measurement, set ODYSSEY_TRANSFER_PROBE=1"]
fn transfer_probe() {
    if std::env::var_os("ODYSSEY_TRANSFER_PROBE").is_none() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = gio::File::for_path(temp.path());
    let cancel = gio::Cancellable::new();
    for (files, size) in [(256, 4096), (1, 8 * 1024 * 1024)] {
        let src = temp.path().join(format!("source-{size}"));
        fs::create_dir(&src).unwrap();
        let block = [42; 4096];
        for n in 0..files {
            use std::io::Write;
            let mut file = fs::File::create_new(src.join(n.to_string())).unwrap();
            for _ in 0..size / 4096 {
                file.write_all(&block).unwrap();
            }
        }
        let mut request = item(
            gio::File::for_path(src),
            base.child(format!("copied-{size}")),
        );
        let mut buffer = Vec::new();
        let start = Instant::now();
        let result =
            copy::transfer(&mut request, None, &mut buffer, &cancel, &mut |_, _, _| {}).unwrap();
        let elapsed = start.elapsed().as_micros();
        assert!(matches!(result, Outcome::Done));
        assert_eq!(
            fs::read_dir(request.target.path().unwrap())
                .unwrap()
                .count(),
            files
        );
        let status = fs::read_to_string("/proc/self/status").unwrap();
        let high = status
            .lines()
            .find(|line| line.starts_with("VmHWM:"))
            .unwrap();
        eprintln!(
            "transfer files={files} us={elapsed} buffer={} {high}",
            buffer.capacity()
        );
    }
}

#[test]
fn native_download_rechecks_the_named_parent_before_publication() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("destination");
    let previous = root.join("previous");
    fs::create_dir(&dir).unwrap();
    let source = root.join("source");
    fs::write(&source, b"original").unwrap();
    let mut request = item(
        gio::File::for_path(source),
        gio::File::for_path(dir.join("out")),
    );
    let result = transfer(&mut request, None, &gio::Cancellable::new(), &mut |_, _| {
        fs::rename(&dir, &previous).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("keep"), b"mine").unwrap();
    });
    assert!(result.is_err());
    assert_eq!(fs::read(dir.join("keep")).unwrap(), b"mine");
    assert!(!dir.join("out").exists());
    assert_eq!(fs::read_dir(previous).unwrap().count(), 0);
}

#[test]
fn native_download_only_discards_its_own_outputs() {
    for case in [
        "cancel",
        "sibling",
        "replace",
        "edited",
        "append",
        "between writes",
        "extra",
        "publish",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let folder = gio::File::for_path(dir);
        fs::create_dir_all(dir.join("src/sub")).unwrap();
        let original = if case == "between writes" {
            vec![b'x'; 128 * 1024 + 32]
        } else {
            b"original".to_vec()
        };
        fs::write(dir.join("src/sub/file"), &original).unwrap();
        let mut request = item(folder.child("src"), folder.child("out"));
        let cancel = gio::Cancellable::new();
        let mut stage = None;
        let result = transfer(&mut request, None, &cancel, &mut |_, _| {
            let path = fs::read_dir(dir)
                .unwrap()
                .flatten()
                .find(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".odyssey-transfer-")
                })
                .unwrap()
                .path();
            let file = path.join("payload/sub/file");
            match case {
                "sibling" => {
                    fs::write(path.join("keep"), b"mine").unwrap();
                    fs::write(path.join("payload/sub/keep"), b"mine").unwrap();
                    cancel.cancel();
                }
                "replace" => {
                    fs::remove_file(&file).unwrap();
                    fs::write(&file, b"replaced").unwrap();
                }
                "between writes" if stage.is_some() => cancel.cancel(),
                "append" | "between writes" => {
                    use std::io::Write;
                    fs::File::options()
                        .append(true)
                        .open(&file)
                        .unwrap()
                        .write_all(b"-mine")
                        .unwrap();
                    if case == "append" {
                        cancel.cancel();
                    }
                }
                "edited" => {
                    fs::write(&file, b"changed by someone else").unwrap();
                    cancel.cancel();
                }
                "extra" => fs::write(path.join("payload/sub/extra"), b"mine").unwrap(),
                "cancel" => cancel.cancel(),
                "publish" => (),
                _ => unreachable!(),
            }
            stage = Some(path);
        });
        let stage = stage.unwrap();
        let file = stage.join("payload/sub/file");
        assert_eq!(fs::read(dir.join("src/sub/file")).unwrap(), original);
        if case == "publish" {
            assert!(matches!(result, Ok(Outcome::Done)));
            assert_eq!(fs::read(dir.join("out/sub/file")).unwrap(), b"original");
            assert!(!stage.exists());
            continue;
        }
        assert!(result.is_err(), "{case}");
        assert!(!dir.join("out").exists());
        match case {
            "sibling" => {
                assert_eq!(fs::read(stage.join("keep")).unwrap(), b"mine");
                assert_eq!(fs::read(stage.join("payload/sub/keep")).unwrap(), b"mine");
                assert!(!file.exists());
            }
            "replace" => assert_eq!(fs::read(file).unwrap(), b"replaced"),
            "edited" => assert_eq!(fs::read(file).unwrap(), b"changed by someone else"),
            "append" => assert_eq!(fs::read(file).unwrap(), b"original-mine"),
            "between writes" => {
                let data = fs::read(file).unwrap();
                assert!(data.ends_with(b"-mine"));
                assert!(
                    !cancel.is_cancelled(),
                    "wrote a second chunk after the edit"
                );
            }
            "extra" => {
                assert_eq!(fs::read(stage.join("payload/sub/extra")).unwrap(), b"mine");
                assert!(!file.exists());
            }
            "cancel" => assert!(!stage.exists()),
            _ => unreachable!(),
        }
    }
}

#[test]
fn small_transfer_uses_one_page_and_keeps_raw_names() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let temp = tempfile::tempdir().unwrap();
    let folder = gio::File::for_path(temp.path());
    let raw = OsStr::from_bytes(b"raw-\xff");
    fs::create_dir(temp.path().join("src")).unwrap();
    fs::write(temp.path().join("src").join(raw), b"hello").unwrap();
    let mut request = item(folder.child("src"), folder.child("out"));
    let mut buffer = Vec::new();
    let mut total = 0;
    copy::transfer(
        &mut request,
        None,
        &mut buffer,
        &gio::Cancellable::new(),
        &mut |_, _, n| total += n,
    )
    .unwrap();
    assert_eq!(buffer.capacity(), 4096);
    assert_eq!(total, 5);
    assert_eq!(
        fs::read(temp.path().join("out").join(raw)).unwrap(),
        b"hello"
    );
    for (code, hint) in [
        (gio::IOErrorEnum::NoSpace, "space"),
        (gio::IOErrorEnum::ReadOnly, "permissions"),
        (gio::IOErrorEnum::NotSupported, "safely"),
    ] {
        let message = copy::diagnostic(&glib::Error::new(code, "private server response"));
        assert!(message.contains(hint) && !message.contains("private"));
    }
}

#[test]
fn reviewed_alternate_preserves_network_source_revision() {
    let temp = tempfile::tempdir().unwrap();
    let root = gio::File::for_path(temp.path());
    fs::write(temp.path().join("source"), "one").unwrap();
    fs::write(temp.path().join("target"), "existing").unwrap();
    let cancel = gio::Cancellable::new();
    let mut request = item(root.child("source"), root.child("target"));
    let Ok(Outcome::Conflict(conflict)) = transfer(&mut request, None, &cancel, &mut |_, _| {})
    else {
        panic!("missing conflict")
    };
    let job = Job::new(VecDeque::from([request]), Journal::new(), State::Conflict);
    job.conflict.replace(Some(Rc::new(conflict)));
    fs::write(temp.path().join("source"), "changed during review").unwrap();
    job.resolve(Choice::Rename("another".into()));
    assert!(job.conflict.borrow().is_none());
    let mut request = job.items.borrow_mut().pop_front().unwrap();
    assert!(request.target.equal(&root.child("another")));
    assert!(transfer(&mut request, None, &cancel, &mut |_, _| {}).is_err());
    assert!(!temp.path().join("another").exists());
    assert_eq!(fs::read(temp.path().join("target")).unwrap(), b"existing");
}

#[test]
fn conflicts_preserve_folders_mixed_types_and_full_length_names() {
    let temp = tempfile::tempdir().unwrap();
    let root = gio::File::for_path(temp.path());
    let long = "a".repeat(255);
    fs::write(temp.path().join(&long), b"payload").unwrap();
    for name in ["a", "b"] {
        fs::create_dir(temp.path().join(name)).unwrap();
    }
    fs::write(temp.path().join("b/original"), b"other").unwrap();
    let cancel = gio::Cancellable::new();
    for (source, message) in [("a", "without merging"), (long.as_str(), "types differ")] {
        let mut job = item(root.child(source), root.child("b"));
        let Ok(Outcome::Conflict(text)) = transfer(&mut job, None, &cancel, &mut |_, _| {}) else {
            panic!("missing conflict")
        };
        let description = text.description;
        assert!(
            description.contains(message)
                && description.contains("Source ")
                && description.contains("Destination ")
        );
        job.target = alternate_target(&job);
        assert!(job.target.basename().unwrap().as_os_str().len() <= 255);
        assert!(matches!(
            transfer(&mut job, None, &cancel, &mut |_, _| {}),
            Ok(Outcome::Done)
        ));
        assert_eq!(fs::read(temp.path().join("b/original")).unwrap(), b"other");
    }
}

#[test]
fn suspended_uploads_protect_the_local_working_copy_until_discarded() {
    let local = gio::File::for_path("/tmp/odyssey-test-working-copy");
    for state in [State::Paused, State::Failed, State::Conflict] {
        let job = Job::new(
            VecDeque::from([item(local.clone(), gio::File::for_uri("sftp://host/copy"))]),
            Journal::new(),
            state,
        );
        JOBS.with_borrow_mut(|jobs| jobs.push(job.clone()));
        assert!(needs_source(&local));
        assert!(!busy(&local));
        job.discard();
        assert!(!needs_source(&local));
    }
}

#[test]
fn reviewed_download_cannot_follow_a_replaced_destination() {
    let temp = tempfile::tempdir().unwrap();
    let root = gio::File::for_path(temp.path());
    let out = temp.path().join("out");
    fs::create_dir(&out).unwrap();
    fs::write(temp.path().join("source"), "selected").unwrap();
    fs::write(out.join("file"), "existing").unwrap();
    let cancel = gio::Cancellable::new();
    let mut request = item(root.child("source"), root.child("out").child("file"));
    assert!(matches!(
        transfer(&mut request, None, &cancel, &mut |_, _| {}),
        Ok(Outcome::Conflict(_))
    ));
    let job = Job::new(VecDeque::from([request]), Journal::new(), State::Conflict);
    fs::rename(&out, temp.path().join("previous")).unwrap();
    fs::create_dir(&out).unwrap();
    job.resolve(Choice::Rename("another".into()));
    let mut request = job.items.borrow_mut().pop_front().unwrap();
    assert!(transfer(&mut request, None, &cancel, &mut |_, _| {}).is_err());
    assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    assert_eq!(
        fs::read(temp.path().join("previous/file")).unwrap(),
        b"existing"
    );
}

#[test]
fn missing_source_version_requires_reselection_before_an_alternate() {
    let root = gio::File::for_path("/tmp");
    let request = item(root.child("source"), root.child("target"));
    let job = Job::new(VecDeque::from([request]), Journal::new(), State::Conflict);
    for choice in [Choice::Rename("new".into()), Choice::KeepBoth] {
        job.resolve(choice);
        assert!(job.state.get() == State::Conflict);
        assert!(job.items.borrow()[0].target.equal(&root.child("target")));
    }
    job.resolve(Choice::Skip);
    assert_eq!(job.skipped.get(), 1);
}
