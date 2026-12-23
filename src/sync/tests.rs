use super::*;
use std::{
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
};

struct Pair {
    _root: tempfile::TempDir,
    left: PathBuf,
    right: PathBuf,
    state: PathBuf,
    c: gio::Cancellable,
}
impl Pair {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let [left, right, state] = ["left", "right", "state"].map(|n| {
            let p = base.path().join(n);
            fs::create_dir(&p).unwrap();
            p
        });
        Self {
            left,
            right,
            state,
            _root: base,
            c: gio::Cancellable::new(),
        }
    }
    fn uris(&self) -> [String; 2] {
        [&self.left, &self.right].map(|p| gio::File::for_path(p).uri().to_string())
    }
    fn scan(&self, mode: Mode) -> Result<Plan> {
        Plan::at(self.uris(), mode, &self.c, &self.state)
    }
    fn sync(&self) -> usize {
        self.scan(Mode::Safe).unwrap().apply(&self.c).unwrap()
    }
    fn seed(&self) {
        fs::write(self.left.join("note"), b"first").unwrap();
        assert_eq!(self.sync(), 1)
    }
}

#[test]
fn nested_both_directions_empty_folders_and_non_utf8() {
    let p = Pair::new();
    fs::create_dir_all(p.left.join("album/empty")).unwrap();
    let name = std::ffi::OsStr::from_bytes(b"album/\xff");
    fs::write(p.left.join(name), b"image").unwrap();
    fs::write(p.right.join(".hidden"), b"note").unwrap();
    assert_eq!(p.sync(), 4);
    assert_eq!(fs::read(p.right.join(name)).unwrap(), b"image");
    assert!(p.right.join("album/empty").is_dir());
    assert_eq!(
        p.right.join("album").metadata().unwrap().mode() & 0o777,
        0o700
    );
    assert_eq!(fs::read(p.left.join(".hidden")).unwrap(), b"note");
    assert_eq!(p.sync(), 0);
    let mut uris = p.uris();
    uris.reverse();
    fs::write(p.left.join(".hidden"), b"edit").unwrap();
    let plan = Plan::at(uris, Mode::Safe, &p.c, &p.state).unwrap();
    assert_eq!(plan.changes[0].action, Action::Copy(1));
}
#[test]
fn unexpected_destination_or_modified_source_never_overwritten() {
    for side in 0..2 {
        let p = Pair::new();
        fs::write(p.left.join("a"), b"before").unwrap();
        let plan = p.scan(Mode::Safe).unwrap();
        assert!(p.scan(Mode::Safe).is_err());
        fs::write([&p.left, &p.right][side].join("a"), b"edited").unwrap();
        assert!(plan.apply(&p.c).is_err());
        assert_eq!(
            fs::read([&p.left, &p.right][side].join("a")).unwrap(),
            b"edited"
        );
        assert!(p.scan(Mode::Automatic).is_err());
    }
}
#[test]
fn edited_child_prevents_automatic_folder_deletion() {
    let p = Pair::new();
    fs::create_dir(p.left.join("d")).unwrap();
    for n in ["d/a", "d/b"] {
        fs::write(p.left.join(n), b"one").unwrap()
    }
    p.sync();
    fs::remove_dir_all(p.left.join("d")).unwrap();
    fs::write(p.right.join("d/b"), b"two").unwrap();
    let plan = p.scan(Mode::Automatic).unwrap();
    assert_eq!(plan.changes.len(), 3);
    assert!(plan.changes.iter().all(|v| v.action == Action::Conflict));
    assert_eq!(plan.apply(&p.c).unwrap(), 0);
    assert!(p.right.join("d/a").exists());
}
#[test]
fn interrupted_publication_or_corrupt_state_never_implies_consent() {
    let p = Pair::new();
    p.seed();
    let plan = p.scan(Mode::Safe).unwrap();
    plan.history.begin().unwrap();
    drop(plan);
    fs::remove_file(p.left.join("note")).unwrap();
    assert!(p.scan(Mode::Automatic).is_err());
    let plan = p.scan(Mode::Safe).unwrap();
    assert!(plan.interrupted);
    assert_eq!(plan.changes[0].action, Action::Conflict);
    drop(plan);
    fs::write(
        p.state.join(format!("{}.baseline", key(&p.uris()))),
        b"truncated",
    )
    .unwrap();
    assert!(p.scan(Mode::Automatic).is_err());
    assert!(p.scan(Mode::Safe).is_err());
    assert!(p.right.join("note").exists());
}

#[test]
fn interrupted_replacement_waits_for_review_even_after_mirror_or_reversed_panes() {
    let p = Pair::new();
    p.seed();
    p.scan(Mode::Safe).unwrap().history.begin().unwrap();
    fs::write(p.left.join("note"), b"edited").unwrap();
    fs::write(p.left.join("additional"), b"new").unwrap();
    let plan = p.scan(Mode::Mirror).unwrap();
    assert_eq!(plan.changes[0].action, Action::Copy(0));
    assert_eq!(plan.changes[1].action, Action::Conflict);
    assert_eq!(plan.apply(&p.c).unwrap(), 1);
    assert_eq!(fs::read(p.right.join("note")).unwrap(), b"first");
    assert!(p.scan(Mode::Automatic).is_err());

    let mut uris = p.uris();
    uris.reverse();
    let plan = Plan::at(uris, Mode::Safe, &p.c, &p.state).unwrap();
    assert!(plan.interrupted);
    assert_eq!(plan.changes[0].action, Action::Conflict);
    assert_eq!(plan.apply(&p.c).unwrap(), 0);
    assert!(p.scan(Mode::Automatic).is_err());

    // Once the user has reconciled the files, the next review clears the stop.
    fs::write(p.right.join("note"), b"edited").unwrap();
    assert_eq!(p.sync(), 0);
    assert!(!p.scan(Mode::Automatic).unwrap().interrupted);
}

#[test]
fn skipping_two_independent_edits_does_not_prevent_other_automatic_work() {
    let p = Pair::new();
    p.seed();
    p.scan(Mode::Safe).unwrap().history.begin().unwrap();
    fs::write(p.left.join("note"), b"left").unwrap();
    fs::write(p.right.join("note"), b"right").unwrap();
    let plan = p.scan(Mode::Mirror).unwrap();
    assert_eq!(plan.changes[0].action, Action::Conflict);
    assert_eq!(plan.apply(&p.c).unwrap(), 0);
    let auto = p.scan(Mode::Automatic).unwrap();
    assert_eq!(auto.changes[0].action, Action::Conflict);
    assert_eq!(auto.apply(&p.c).unwrap(), 0);
    assert_eq!(fs::read(p.right.join("note")).unwrap(), b"right");
}

#[test]
fn malformed_stop_marker_cannot_enable_automatic_replay() {
    let p = Pair::new();
    p.seed();
    let marker = p.scan(Mode::Safe).unwrap().history.pending();
    std::os::unix::fs::symlink("missing", &marker).unwrap();
    assert!(p.scan(Mode::Automatic).is_err());
    assert!(p.scan(Mode::Safe).is_err());
    assert!(marker.is_symlink());
}

#[test]
fn interrupted_background_retry_stops_before_reading_an_offline_folder() {
    let p = Pair::new();
    p.seed();
    p.scan(Mode::Safe).unwrap().history.begin().unwrap();
    fs::rename(&p.left, p.left.with_file_name("offline")).unwrap();
    let error = p.scan(Mode::Automatic).err().unwrap();
    assert!(error.to_string().contains("Review this pair"));
}

#[test]
#[ignore = "requires private D-Bus and Trash"]
fn unverified_publication_retains_both_versions_and_reports_the_backup() {
    crate::tests::in_private_trash_session(
        "sync::tests::unverified_publication_retains_both_versions_and_reports_the_backup",
        |_| {
            let p = Pair::new();
            let stage = p.right.join(".odyssey-sync-test");
            let target = p.right.join("note");
            fs::write(&target, b"previous").unwrap();
            fs::write(&stage, b"new").unwrap();
            let file = |path: &Path| {
                let f = gio::File::for_path(path);
                let meta = scan::info(&f, &p.c).unwrap();
                let entry = scan::entry(&f, &meta, None, &p.c).unwrap();
                (f, entry)
            };
            let (a, staged) = file(&stage);
            let (b, old) = file(&target);
            // Simulate a write racing the exchange, after the last staging check.
            fs::write(&stage, b"racing edit").unwrap();
            let error = apply::staged_backup(&a, &b, &old, &staged, &p.c).unwrap_err();
            assert!(error.to_string().contains(".odyssey-sync-test"));
            assert_eq!(fs::read(&stage).unwrap(), b"previous");
            assert_eq!(fs::read(&target).unwrap(), b"racing edit");
        },
    );
}

#[test]
fn refuse_missing_or_replaced_roots_links_overlap_and_cancellation() {
    let p = Pair::new();
    p.seed();
    let nested = p.left.join("sub");
    fs::create_dir(&nested).unwrap();
    let mut ids = p.uris();
    ids[1] = gio::File::for_path(nested).uri().into();
    assert!(Plan::at(ids, Mode::Safe, &p.c, &p.state).is_err());
    std::os::unix::fs::symlink(&p.right, p.left.join("alias")).unwrap();
    assert!(
        p.scan(Mode::Safe)
            .unwrap()
            .changes
            .iter()
            .any(|v| v.action == Action::Blocked)
    );
    fs::rename(&p.left, p.left.with_file_name("unplugged")).unwrap();
    assert!(p.scan(Mode::Automatic).is_err());
    fs::create_dir(&p.left).unwrap();
    assert!(p.scan(Mode::Automatic).is_err());
    assert!(p.right.join("note").exists());
    p.c.cancel();
    assert!(p.scan(Mode::Safe).is_err());
}

#[test]
fn mirror_direction_is_explicit_and_conflicts_are_not_guessed() {
    let p = Pair::new();
    p.seed();
    fs::write(p.left.join("note"), b"first edit").unwrap();
    fs::write(p.right.join("note"), b"other edit").unwrap();
    fs::write(p.right.join("extra"), b"extra").unwrap();
    let plan = p.scan(Mode::Mirror).unwrap();
    assert_eq!(plan.changes[0].action, Action::Trash(1));
    assert_eq!(plan.changes[1].action, Action::Copy(0));
    drop(plan);
    let plan = p.scan(Mode::Automatic).unwrap();
    assert_eq!(plan.changes[1].action, Action::Conflict);
    assert_eq!(plan.apply(&p.c).unwrap(), 1);
    assert_eq!(fs::read(p.right.join("note")).unwrap(), b"other edit");
    assert_eq!(
        p.scan(Mode::Safe).unwrap().changes[0].action,
        Action::Conflict
    );
}
#[test]
#[ignore = "requires private D-Bus and Trash"]
fn edits_conflicts_and_deletions_are_recoverable() {
    crate::tests::in_private_trash_session(
        "sync::tests::edits_conflicts_and_deletions_are_recoverable",
        |_| {
            let p = Pair::new();
            let trash = glib::user_data_dir().join("Trash");
            fs::create_dir_all(&trash).unwrap();
            let mut ids = p.uris();
            ids[0] = gio::File::for_path(&trash).uri().into();
            assert!(Plan::at(ids, Mode::Safe, &p.c, &p.state).is_err());
            p.seed();
            fs::write(p.left.join("note"), b"edits").unwrap();
            assert_eq!(p.sync(), 1);
            assert_eq!(fs::read(p.right.join("note")).unwrap(), b"edits");
            fs::write(p.left.join("note"), b"left").unwrap();
            fs::write(p.right.join("note"), b"right").unwrap();
            let mut plan = p.scan(Mode::Safe).unwrap();
            let choice = &mut plan.changes[0];
            assert_eq!(choice.action, Action::Conflict);
            choice.action = choice.prefer(1);
            plan.apply(&p.c).unwrap();
            assert_eq!(fs::read(p.left.join("note")).unwrap(), b"right");
            fs::remove_file(p.left.join("note")).unwrap();
            let auto = p.scan(Mode::Automatic).unwrap();
            assert_eq!(auto.changes[0].action, Action::Trash(1));
            auto.apply(&p.c).unwrap();
            assert!(!p.right.join("note").exists());
            {
                let preview = p.scan(Mode::Safe).unwrap();
                let mut records = preview.recent.iter();
                assert_eq!(records.next().unwrap().action, Action::Trash(1));
                let replacement = records.next().unwrap();
                assert_eq!(replacement.action, Action::Copy(1));
                assert!(replacement.replace);
            }
            let versions = trash
                .join("files")
                .read_dir()
                .unwrap()
                .map(|v| fs::read(v.unwrap().path()).unwrap())
                .collect::<Vec<_>>();
            for name in ["first", "left", "right"] {
                assert!(versions.iter().any(|s| s == name.as_bytes()))
            }
            assert_eq!(p.sync(), 0);
        },
    );
}

#[test]
fn cancelled_or_failed_run_reports_only_verified_changes_and_keeps_skipped_deletions_pending() {
    let p = Pair::new();
    p.seed();
    fs::write(p.left.join("a"), b"copy me").unwrap();
    fs::write(p.left.join("b"), b"before").unwrap();
    fs::remove_file(p.left.join("note")).unwrap();
    let plan = p.scan(Mode::Safe).unwrap();
    fs::write(p.left.join("b"), b"after").unwrap();
    assert!(plan.apply(&p.c).is_err());
    assert!(p.right.join("a").exists());
    assert!(!p.right.join("b").exists());

    let plan = p.scan(Mode::Safe).unwrap();
    let latest = plan.recent.iter().next().unwrap();
    assert_eq!(latest.path, Path::new("a"));
    assert_eq!(latest.action, Action::Copy(0));
    assert_eq!(plan.recent.iter().count(), 2);
    assert_eq!(plan.changes.last().unwrap().action, Action::Conflict);
    assert_eq!(plan.apply(&p.c).unwrap(), 1);
    assert!(p.scan(Mode::Automatic).is_err());
    let mut preview = p.scan(Mode::Safe).unwrap();
    assert!(preview.interrupted);
    assert_eq!(preview.changes[0].action, Action::Conflict);
    preview.changes[0].action = preview.changes[0].prefer(1);
    assert_eq!(preview.apply(&p.c).unwrap(), 1);
    assert_eq!(fs::read(p.left.join("note")).unwrap(), b"first");
    assert!(!p.scan(Mode::Automatic).unwrap().interrupted);
}

#[test]
fn activity_is_bounded_reorients_with_the_pair_and_never_drives_changes() {
    let p = Pair::new();
    for i in 0..48 {
        fs::write(p.left.join(format!("x{i:02}")), b"ok").unwrap();
    }
    let raw = std::ffi::OsStr::from_bytes(b"z\n\xff");
    fs::write(p.left.join(raw), b"raw").unwrap();
    assert_eq!(p.sync(), 49);
    let mut uris = p.uris();
    uris.reverse();
    let plan = Plan::at(uris, Mode::Safe, &p.c, &p.state).unwrap();
    assert_eq!(plan.recent.iter().count(), 40);
    let latest = plan.recent.iter().next().unwrap();
    assert_eq!(latest.path, Path::new(raw));
    assert_eq!(latest.action, Action::Copy(1));
    assert!(!latest.replace);
    drop(plan);
    let path = p.state.join(format!("{}.recent", key(&p.uris())));
    assert_eq!(path.metadata().unwrap().mode() & 0o077, 0);
    for bad in [b"C1../private\0".as_slice(), b"T1abc", b"C2name\0"] {
        fs::write(&path, bad).unwrap();
        let plan = p.scan(Mode::Safe).unwrap();
        assert_eq!(plan.recent.iter().count(), 0);
        assert!(plan.changes.is_empty());
    }
}

#[test]
fn retained_backup_is_prioritized_but_never_applied() {
    let p = Pair::new();
    p.seed();
    let plan = p.scan(Mode::Safe).unwrap();
    plan.history.begin().unwrap();
    drop(plan);
    let backup = ".odyssey-backup-unique";
    fs::write(p.right.join(backup), b"earlier").unwrap();
    fs::write(p.left.join(".another"), b"current").unwrap();
    let plan = p.scan(Mode::Safe).unwrap();
    assert!(plan.changes[0].possible_backup());
    assert_eq!(plan.changes[0].present, [false, true]);
    assert_eq!(plan.changes[0].action, Action::Blocked);
    assert_eq!(plan.apply(&p.c).unwrap(), 1);
    assert_eq!(fs::read(p.right.join(backup)).unwrap(), b"earlier");
    assert!(!p.left.join(backup).exists());
}

#[test]
fn cancellation_during_apply_keeps_its_type_without_hiding_other_path_errors() {
    let p = Pair::new();
    fs::write(p.left.join("note"), b"v1").unwrap();
    let plan = p.scan(Mode::Safe).unwrap();
    let failure = plan.changes[0].with_path(io::Error::other("backup at .odyssey-backup-321"));
    assert!(!cancellation(&failure));
    assert!(failure.to_string().contains("note"));
    assert!(failure.to_string().contains(".odyssey-backup-321"));
    p.c.cancel();
    assert!(cancellation(&plan.apply(&p.c).unwrap_err()));
    assert!(!p.right.join("note").exists());
}
