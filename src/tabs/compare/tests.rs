use super::*;
use std::{
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::symlink},
    time::{Duration, Instant},
};

fn folders() -> (tempfile::TempDir, [PathBuf; 2]) {
    let tmp = tempfile::tempdir_in("/dev/shm").unwrap();
    let roots = ["left", "right"].map(|name| tmp.path().join(name));
    for root in &roots {
        fs::create_dir_all(root.join("a")).unwrap();
    }
    (tmp, roots)
}

fn wait(jobs: &Jobs) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !jobs.is_idle() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn compare_cancelled_overlapping_and_equal_size_changes() {
    let (_tmp, paths) = folders();
    let cancel = gio::Cancellable::new();
    for root in &paths {
        fs::write(root.join("a/match"), b"equal").unwrap();
        symlink(root, root.join("loop")).unwrap();
    }
    fs::write(paths[0].join("changed"), b"abc").unwrap();
    fs::write(paths[1].join("changed"), b"xyz").unwrap();
    let result = Plan::scan(paths.clone(), true, &cancel).unwrap();
    assert!(result.report.contains("1 byte matches"));
    assert!(result.report.contains("Different contents"));
    assert!(result.report.contains("loop"));
    assert!(result.choices.is_empty());
    assert!(Plan::scan([paths[0].clone(), paths[0].join("a")], false, &cancel).is_err());
    cancel.cancel();
    assert!(Plan::scan(paths, false, &cancel).is_err());
}

#[test]
fn reviewed_copy_both_ways_preserves_raw_names_and_unselected_items() {
    let (_tmp, paths) = folders();
    let raw = OsStr::from_bytes(b"a/line\n\xff");
    fs::write(paths[0].join(raw), b"checked").unwrap();
    fs::write(paths[0].join("skipped"), b"unselected").unwrap();
    fs::write(paths[1].join("from-right"), b"right").unwrap();
    let plan = Plan::scan(paths.clone(), false, &gio::Cancellable::new()).unwrap();
    assert_eq!(plan.choices.len(), 3);
    let selected: Vec<_> = plan
        .choices
        .iter()
        .map(|c| !c.label.contains("skipped"))
        .collect();
    let jobs = Jobs::default();
    plan.submit(&jobs, selected).unwrap();
    wait(&jobs);
    assert_eq!(fs::read(paths[1].join(raw)).unwrap(), b"checked");
    assert_eq!(fs::read(paths[0].join("from-right")).unwrap(), b"right");
    assert!(!paths[1].join("skipped").exists());
    let plan = Plan::scan(paths, true, &gio::Cancellable::new()).unwrap();
    assert_eq!(plan.choices.len(), 1);
}

#[test]
fn reviewed_copy_rejects_edits_late_collisions_and_replaced_directories() {
    let (_tmp, paths) = folders();
    for name in ["edit", "busy", "a/new"] {
        fs::write(paths[0].join(name), b"selected").unwrap();
    }
    let plan = Plan::scan(paths.clone(), false, &gio::Cancellable::new()).unwrap();
    fs::write(paths[0].join("edit"), b"changed").unwrap();
    fs::write(paths[1].join("busy"), b"existing").unwrap();
    fs::rename(paths[1].join("a"), paths[1].join("old")).unwrap();
    fs::create_dir(paths[1].join("a")).unwrap();
    let jobs = Jobs::default();
    plan.submit(&jobs, [true; 3]).unwrap();
    wait(&jobs);
    assert_eq!(jobs.snapshots().iter().map(|s| s.failed).sum::<usize>(), 3);
    assert_eq!(fs::read(paths[1].join("busy")).unwrap(), b"existing");
    for name in ["edit", "a/new", "old/new"] {
        assert!(!paths[1].join(name).exists());
    }
}

#[test]
fn retargeted_destination_link_invalidates_the_preview() {
    let (tmp, [left, right]) = folders();
    let alias = tmp.path().join("pane");
    let other = tmp.path().join("other");
    fs::create_dir(&other).unwrap();
    fs::write(left.join("selected"), b"selected").unwrap();
    symlink(&right, &alias).unwrap();
    let plan = Plan::scan([left, alias.clone()], false, &gio::Cancellable::new()).unwrap();
    fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    let jobs = Jobs::default();
    plan.submit(&jobs, [true]).unwrap();
    wait(&jobs);
    assert_eq!(jobs.snapshots()[0].failed, 1);
    assert!(!right.join("selected").exists());
    assert!(!other.join("selected").exists());
}
