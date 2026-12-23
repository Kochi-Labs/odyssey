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

#[test]
fn every_eligible_choice_is_reviewable_in_both_directions() {
    let (_tmp, paths) = folders();
    for i in 0..201 {
        fs::write(paths[i % 2].join(format!("a/{i:03}")), b"data").unwrap();
    }
    let raw = OsStr::from_bytes(b"a/z\n\xff");
    fs::write(paths[1].join(raw), b"raw").unwrap();
    let mut plan = Plan::scan(paths.clone(), false, &gio::Cancellable::new()).unwrap();
    assert_eq!(plan.total_choices, 202);
    assert_eq!(plan.total_bytes, 201 * 4 + 3);
    assert!(plan.report.contains("0 excluded"));
    assert_eq!(plan.page, 0);
    let page_size = crate::undo::MAX_ITEMS;
    assert_eq!(plan.choices.len(), page_size);
    for page in [2, 0, 1, 2] {
        plan.show_page(page).unwrap();
        assert_eq!(plan.page, page);
        assert_eq!(plan.choices.len(), if page == 2 { 2 } else { page_size });
        for (index, choice) in plan.choices.iter().enumerate() {
            let i = page * page_size + index;
            assert_eq!(choice.from, i % 2);
            if i < 201 {
                assert!(choice.label.contains(&format!("a/{i:03}")));
            } else {
                assert_eq!(choice.bytes, 3);
                assert!(choice.label.contains("a/z\\n\\xFF"));
            }
        }
    }
    assert!(plan.show_page(usize::MAX).is_err());
    assert_eq!(plan.page, 2);
    let jobs = Jobs::default();
    plan.submit(&jobs, [false, true]).unwrap();
    wait(&jobs);
    assert_eq!(fs::read(paths[0].join(raw)).unwrap(), b"raw");
    assert!(!paths[1].join("a/200").exists());
    assert!(!paths[0].join("a/001").exists());
}

#[test]
fn later_page_preserves_original_endpoint_versions_and_rejects_collisions() {
    let (_tmp, paths) = folders();
    for i in 0..crate::undo::MAX_ITEMS {
        fs::write(paths[0].join(format!("{i:03}")), []).unwrap();
    }
    for name in ["a/new", "edit", "busy"] {
        fs::write(paths[0].join(name), b"original").unwrap();
    }
    let mut plan = Plan::scan(paths.clone(), false, &gio::Cancellable::new()).unwrap();
    fs::write(paths[0].join("edit"), b"changed").unwrap();
    fs::write(paths[1].join("busy"), b"existing").unwrap();
    fs::rename(paths[1].join("a"), paths[1].join("old")).unwrap();
    fs::create_dir(paths[1].join("a")).unwrap();
    plan.show_page(1).unwrap();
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
fn malformed_selection_never_queues_a_partial_copy() {
    let (_tmp, paths) = folders();
    fs::write(paths[0].join("one"), b"1").unwrap();
    fs::write(paths[0].join("two"), b"2").unwrap();
    let jobs = Jobs::default();
    for selected in [vec![true], vec![true; 3]] {
        let plan = Plan::scan(paths.clone(), false, &gio::Cancellable::new()).unwrap();
        assert!(plan.submit(&jobs, selected).is_err());
        assert!(jobs.snapshots().is_empty());
    }
}
