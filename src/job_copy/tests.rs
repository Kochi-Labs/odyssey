use super::*;
use std::{
    fs::Permissions,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("odyssey-copy-test-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("out")).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn raw_name_mode_and_data_survive_without_overwrite() {
    let f = Fixture::new();
    let name = OsStr::from_bytes(b"raw-\xff");
    let source = f.0.join(name);
    let dest = f.0.join("out");
    let data = vec![7; COPY_CHUNK as usize + 17];
    fs::write(&source, &data).unwrap();
    fs::set_permissions(&source, Permissions::from_mode(0o751)).unwrap();
    let cancel = AtomicBool::new(false);
    let mut progress = Vec::new();
    CopyBatch::default()
        .copy_file(&source, &dest, &cancel, &mut |bytes, total| {
            progress.push((bytes, total))
        })
        .unwrap();
    let total = data.len() as u64;
    assert_eq!(
        progress,
        vec![(0, total), (COPY_CHUNK, total), (total, total)]
    );
    assert_eq!(fs::read(dest.join(name)).unwrap(), data);
    let control = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o751)
        .open(f.0.join("control"))
        .unwrap();
    assert_eq!(
        fs::metadata(dest.join(name)).unwrap().mode() & 0o777,
        control.metadata().unwrap().mode() & 0o777
    );
    fs::write(dest.join(name), b"keep").unwrap();
    assert_eq!(
        CopyBatch::default()
            .copy_file(&source, &dest, &cancel, &mut |_, _| {})
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(dest.join(name)).unwrap(), b"keep");
}

#[test]
fn modified_sort_uses_the_opened_sources_timestamp() {
    use crate::scan::{SortKey, SortOrder, scan_sorted};
    use std::time::{Duration, UNIX_EPOCH};

    let f = Fixture::new();
    let source = f.0.join("photo");
    let dest = f.0.join("out");
    fs::write(&source, b"original photo").unwrap();
    let date = Duration::new(1_704_067_200, 123_456_789);
    let file = File::open(&source).unwrap();
    file.set_modified(UNIX_EPOCH + date).unwrap();
    let expected = file.metadata().unwrap();
    let cancel = AtomicBool::new(false);
    CopyBatch::default()
        .copy_file(&source, &dest, &cancel, &mut |copied, _| {
            if copied == 0 {
                fs::rename(&source, f.0.join("moved")).unwrap();
                fs::write(&source, b"replacement").unwrap();
            }
        })
        .unwrap();

    assert_eq!(fs::read(dest.join("photo")).unwrap(), b"original photo");
    let (_, modified) = scan_sorted(
        &gtk::gio::File::for_path(&dest),
        SortOrder::default().activate(SortKey::Modified),
        &gtk::gio::Cancellable::new(),
    )
    .unwrap();
    assert_eq!(
        modified.get(0),
        Some((expected.mtime(), expected.mtime_nsec().try_into().unwrap()))
    );
}

#[test]
fn cancellation_before_and_during_copy_removes_partial_output() {
    let f = Fixture::new();
    let source = f.0.join("large");
    File::create(&source)
        .unwrap()
        .set_len(COPY_CHUNK * 3)
        .unwrap();
    let dest = f.0.join("out");
    let cancel = AtomicBool::new(true);
    assert_eq!(
        CopyBatch::default()
            .copy_file(&source, &dest, &cancel, &mut |_, _| {})
            .unwrap_err()
            .kind(),
        io::ErrorKind::Interrupted
    );

    let mut calls = 0;
    let result = CopyBatch::default().copy_with_checkpoint(&source, &dest, &mut |_, _| {}, || {
        calls += 1;
        if calls == 3 {
            assert!(!dest.join("large").exists());
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    assert_eq!(fs::metadata(source).unwrap().len(), COPY_CHUNK * 3);
}

#[test]
fn racing_destination_and_unsupported_inputs_remain_untouched() {
    let f = Fixture::new();
    let source = f.0.join("name");
    let dest = f.0.join("out");
    fs::write(&source, b"source").unwrap();
    let mut calls = 0;
    let result = CopyBatch::default().copy_with_checkpoint(&source, &dest, &mut |_, _| {}, || {
        calls += 1;
        if calls == 3 {
            symlink(&source, dest.join("name")).unwrap();
        }
        Ok(())
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_link(dest.join("name")).unwrap(), source);
    let link = f.0.join("link");
    symlink(&source, &link).unwrap();
    let cancel = AtomicBool::new(false);
    assert!(
        CopyBatch::default()
            .copy_file(&link, &dest, &cancel, &mut |_, _| {})
            .is_err()
    );
    assert!(
        CopyBatch::default()
            .copy_file(&f.0, &dest, &cancel, &mut |_, _| {})
            .is_err()
    );
    let pipe = f.0.join("pipe");
    let path = CString::new(pipe.as_os_str().as_bytes()).unwrap();
    // SAFETY: path is a live C string.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    assert!(
        CopyBatch::default()
            .copy_file(&pipe, &dest, &cancel, &mut |_, _| {})
            .is_err()
    );
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
}

#[test]
fn copy_respects_restrictive_umask() {
    use std::{os::unix::process::CommandExt, process::Command};
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.args([
        "--exact",
        "job_copy::tests::raw_name_mode_and_data_survive_without_overwrite",
    ]);
    // Change only the child process's umask; other tests run on parallel threads.
    // SAFETY: umask is async-signal-safe, and the closure captures nothing.
    let output = unsafe {
        child.pre_exec(|| {
            libc::umask(0o077);
            Ok(())
        })
    }
    .output()
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[test]
fn linked_destination_remains_pinned_during_copy() {
    let f = Fixture::new();
    let source = f.0.join("file");
    fs::write(&source, b"data").unwrap();
    let selected = f.0.join("selected");
    symlink(f.0.join("out"), &selected).unwrap();
    let other = f.0.join("other");
    fs::create_dir(&other).unwrap();
    let mut progress = |n, _| {
        if n == 0 {
            fs::remove_file(&selected).unwrap();
            symlink(&other, &selected).unwrap();
        }
    };
    let batch = CopyBatch::default();
    batch
        .copy_file(&source, &selected, &AtomicBool::new(false), &mut progress)
        .unwrap();
    let second = f.0.join("second");
    fs::write(&second, b"later").unwrap();
    batch
        .copy_file(&second, &selected, &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    assert_eq!(fs::read(f.0.join("out/second")).unwrap(), b"later");
    assert!(!other.join("second").exists());
    assert_eq!(fs::read(f.0.join("out/file")).unwrap(), b"data");
    assert!(!other.join("file").exists());
}

#[test]
fn named_staging_checks_synthetic_permissions_and_cleans_up() {
    let f = Fixture::new();
    let staging = f.0.join("out/stage");
    fs::create_dir(&staging).unwrap();
    fs::set_permissions(&staging, Permissions::from_mode(0o755)).unwrap();
    let (file, stage) = Stage::open_named(staging.clone(), 0o600).unwrap();
    drop((file, stage));
    assert!(!staging.exists());
    fs::create_dir(&staging).unwrap();
    fs::set_permissions(&staging, Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        Stage::open_named(staging.clone(), 0o600)
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert!(!staging.exists());
}

#[test]
fn named_fallback_handles_cancel_and_atomic_publication() {
    let f = Fixture::new();
    let dest = f.0.join("out");
    let dir = open_stage_directory(&dest).unwrap();
    let (mut file, stage) = Stage::create_named(&fd_path(&dir), OsStr::new("new"), 0o600).unwrap();
    file.write_all(b"partial").unwrap();
    drop(stage);
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);

    let (mut file, stage) = Stage::create_named(&fd_path(&dir), OsStr::new("new"), 0o600).unwrap();
    file.write_all(b"complete").unwrap();
    fs::write(dest.join("taken"), b"existing").unwrap();
    assert_eq!(
        stage.publish(&file, &dir, c"taken").unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    stage.publish(&file, &dir, c"new").unwrap();
    drop(stage);
    assert_eq!(fs::read(dest.join("taken")).unwrap(), b"existing");
    assert_eq!(fs::read(dest.join("new")).unwrap(), b"complete");
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 2);
}

#[test]
fn named_fallback_neither_publishes_nor_discards_a_substituted_part() {
    let f = Fixture::new();
    let dest = f.0.join("out");
    let dir = open_stage_directory(&dest).unwrap();
    for publish in [false, true] {
        let staging = dest.join(if publish { "publish" } else { "cancel" });
        fs::create_dir(&staging).unwrap();
        let (mut file, stage) = Stage::open_named(staging.clone(), 0o600).unwrap();
        file.write_all(b"original").unwrap();
        let part = staging.join("part");
        let parked = staging.join("parked");
        fs::rename(&part, &parked).unwrap();
        fs::write(&part, b"unrelated").unwrap();
        if publish {
            assert!(stage.publish(&file, &dir, c"new").is_err());
        }
        drop((file, stage));
        assert!(fs::symlink_metadata(dest.join("new")).is_err());
        assert_eq!(fs::read(&part).unwrap(), b"unrelated");
        assert_eq!(fs::read(&parked).unwrap(), b"original");
    }
}

#[test]
fn failed_destination_is_not_reopened_mid_batch() {
    let f = Fixture::new();
    let source = f.0.join("source");
    fs::write(&source, b"data").unwrap();
    let destination = f.0.join("missing");
    let batch = CopyBatch::default();
    let cancel = AtomicBool::new(false);
    assert_eq!(
        batch
            .copy_file(&source, &destination, &cancel, &mut |_, _| {})
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    fs::create_dir(&destination).unwrap();
    assert_eq!(
        batch
            .copy_file(&source, &destination, &cancel, &mut |_, _| {})
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    assert!(!destination.join("source").exists());
}

#[test]
fn in_place_source_edits_during_copy_do_not_publish_mixed_bytes() {
    let f = Fixture::new();
    let source = f.0.join("file");
    let destination = f.0.join("out");
    fs::write(&source, vec![1; COPY_CHUNK as usize + 8]).unwrap();
    let mut edited = false;
    let result = CopyBatch::default().copy_file(
        &source,
        &destination,
        &AtomicBool::new(false),
        &mut |bytes, _| {
            if bytes == COPY_CHUNK && !edited {
                fs::write(&source, b"replacement contents").unwrap();
                edited = true;
            }
        },
    );
    assert!(edited);
    assert!(result.is_err(), "published a partial copy after truncation");
    assert_eq!(fs::read(&source).unwrap(), b"replacement contents");
    assert_eq!(fs::read_dir(destination).unwrap().count(), 0);
}

#[test]
fn same_size_edit_after_last_chunk_prevents_publication() {
    let f = Fixture::new();
    let source = f.0.join("file");
    let destination = f.0.join("out");
    fs::write(&source, b"before").unwrap();
    let result = CopyBatch::default().copy_file(
        &source,
        &destination,
        &AtomicBool::new(false),
        &mut |bytes, _| {
            if bytes != 0 {
                fs::write(&source, b"edited").unwrap();
                File::open(&source)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH)
                    .unwrap();
            }
        },
    );
    assert!(result.unwrap_err().to_string().contains("Source changed"));
    assert_eq!(fs::read(&source).unwrap(), b"edited");
    assert_eq!(fs::read_dir(destination).unwrap().count(), 0);
}

#[test]
fn unverified_short_read_fails_even_if_metadata_recovers() {
    let f = Fixture::new();
    let source = f.0.join("file");
    let destination = f.0.join("out");
    let file = File::create(&source).unwrap();
    file.set_len(COPY_CHUNK + 8).unwrap();
    let mtime = file.metadata().unwrap().modified().unwrap();
    let mut checkpoints = 0;
    let result = CopyBatch::default().copy_with_checkpoint(
        &source,
        &destination,
        &mut |bytes, _| {
            if bytes == COPY_CHUNK {
                file.set_len(COPY_CHUNK).unwrap();
            }
        },
        || {
            checkpoints += 1;
            if checkpoints == 4 {
                file.set_len(COPY_CHUNK + 8).unwrap();
                file.set_modified(mtime).unwrap();
            }
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read_dir(destination).unwrap().count(), 0);
}

#[test]
fn named_part_truncated_before_publication_stays_unpublished() {
    let f = Fixture::new();
    let dest = f.0.join("out");
    let dir = open_stage_directory(&dest).unwrap();
    let staging = dest.join("stage");
    fs::create_dir(&staging).unwrap();
    let (mut file, stage) = Stage::open_named(staging.clone(), 0o600).unwrap();
    file.write_all(b"original").unwrap();
    fs::write(staging.join("part"), b"short").unwrap();
    assert!(stage.publish_copy(&file, &dir, c"new", 8).is_err());
    drop((file, stage));
    assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
}

#[test]
fn named_output_cannot_grow_over_a_truncated_prefix() {
    let fixture = Fixture::new();
    let source = fixture.0.join("input");
    fs::write(&source, b"abcdefgh").unwrap();
    let mut input = File::open(&source).unwrap();
    let staging = fixture.0.join("out/stage");
    fs::create_dir(&staging).unwrap();
    let (mut file, stage) = Stage::open_named(staging.clone(), 0o600).unwrap();
    assert_eq!(stage.copy_chunk(&mut input, &mut file, 0, 4).unwrap(), 4);
    fs::write(staging.join("part"), b"").unwrap();
    assert!(stage.copy_chunk(&mut input, &mut file, 4, 4).is_err());
    assert_eq!(file.metadata().unwrap().len(), 0);
    assert_eq!(fs::read(source).unwrap(), b"abcdefgh");
}
