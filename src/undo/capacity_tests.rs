use super::tests::wait_idle;
use super::*;
use crate::jobs::Jobs;

#[test]
fn hundred_renames_round_trip_in_one_step() {
    let root = tempfile::tempdir().unwrap();
    let before = |i| root.path().join(format!("before-{i}"));
    let after = |i| root.path().join(format!("after-{i}"));
    let plan: Vec<_> = (0..100)
        .map(|i| {
            fs::write(before(i), [i]).unwrap();
            (RenameSource::read(before(i)).unwrap(), after(i))
        })
        .collect();
    let jobs = Jobs::default();
    jobs.enqueue_renames(plan.into_iter()).unwrap();
    wait_idle(&jobs);
    let undo = jobs.latest_undo().unwrap();
    assert_eq!(
        (undo.len(), undo.omitted(), undo.parents.len()),
        (100, 0, 1)
    );
    jobs.undo(&undo).unwrap();
    wait_idle(&jobs);
    assert!(jobs.latest_undo().is_none());
    for i in 0..100 {
        assert_eq!(fs::read(before(i)).unwrap(), [i]);
        assert!(!after(i).exists());
    }
    let redo = jobs.latest_redo().unwrap();
    assert_eq!(redo.len(), 100);
    jobs.redo(&redo).unwrap();
    wait_idle(&jobs);
    assert!(jobs.latest_redo().is_none());
    for i in 0..100 {
        assert_eq!(fs::read(after(i)).unwrap(), [i]);
        assert!(!before(i).exists());
    }
}

#[test]
fn hundred_moves_from_alternating_folders_share_two_parents() {
    let root = tempfile::tempdir().unwrap();
    for name in ["left", "right", "out"] {
        fs::create_dir(root.path().join(name)).unwrap();
    }
    let source = |i: u8| {
        let folder = if i.is_multiple_of(2) { "left" } else { "right" };
        root.path().join(folder).join(i.to_string())
    };
    let paths: Vec<_> = (0..100)
        .map(|i| {
            let path = source(i);
            fs::write(&path, [i]).unwrap();
            path
        })
        .collect();
    let out = root.path().join("out");
    let jobs = Jobs::default();
    jobs.enqueue_transfer(paths, out.clone(), crate::transfer::Action::Move)
        .unwrap();
    wait_idle(&jobs);
    let undo = jobs.latest_undo().unwrap();
    assert_eq!(
        (undo.len(), undo.omitted(), undo.parents.len()),
        (100, 0, 2)
    );
    jobs.undo(&undo).unwrap();
    wait_idle(&jobs);
    for i in 0..100 {
        assert_eq!(fs::read(source(i)).unwrap(), [i]);
    }
    jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
    wait_idle(&jobs);
    for i in 0..100 {
        assert_eq!(fs::read(out.join(i.to_string())).unwrap(), [i]);
        assert!(!source(i).exists());
    }
}

#[test]
fn mixed_parents_bound_active_batch_and_both_stacks_even_after_a_split() {
    let root = tempfile::tempdir().unwrap();
    let mut batch = Batch::default();
    // The last three entries share a parent. The oldest two must be
    // omitted to retain 65 items plus 63 parents.
    for i in 0..67 {
        let dir = root.path().join(i.min(64).to_string());
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join(format!("before-{i}"));
        fs::write(&source, []).unwrap();
        batch
            .rename_checked(
                &RenameSource::read(source).unwrap(),
                dir.join(i.to_string()),
            )
            .unwrap();
        assert!(batch.len() + batch.parents.len() <= 128);
    }
    assert_eq!(
        (batch.len(), batch.omitted(), batch.parents.len()),
        (65, 2, 63)
    );
    let mut history = History::default();
    history.push(batch);
    let receipt = history.latest().unwrap().clone();
    history.begin(false);
    for index in (0..receipt.len()).rev().take(2) {
        receipt
            .reverse(index, |inverse| history.completed(&receipt, index, inverse))
            .1
            .unwrap();
    }
    history.finish();
    assert_eq!(history.latest().unwrap().len(), 63);
    assert_eq!(history.latest_redo().unwrap().len(), 2);
    assert_eq!(history.pin_count(), 128);

    // Keep a cancelled Redo retry while a new edit forces the prior
    // Undo off the stack. Counting only the Undo stack would miss this.
    history.begin(true);
    history.finish();
    let source = root.path().join("extra");
    fs::write(&source, []).unwrap();
    history.push(Batch::rename(source, root.path().join("new")).unwrap());
    assert_eq!(history.pin_count(), 5);
    assert!(history.latest_redo().unwrap().retry);
    assert_eq!(history.latest().unwrap().len(), 1);
}

#[test]
fn consecutive_renames_do_not_share_a_replaced_parent() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("dir");
    let mut batch = Batch::default();
    for i in 0..2 {
        if i == 1 {
            fs::rename(&dir, root.path().join("old")).unwrap();
        }
        fs::create_dir(&dir).unwrap();
        let source = dir.join("before");
        fs::write(&source, [i]).unwrap();
        batch
            .rename_checked(&RenameSource::read(source).unwrap(), dir.join("after"))
            .unwrap();
    }
    assert_eq!(batch.parents.len(), 2);
    batch.reverse(1, |_| {}).1.unwrap();
    assert_eq!(fs::read(dir.join("before")).unwrap(), [1]);
    assert!(
        batch
            .reverse(0, |_| panic!("stale parent accepted"))
            .1
            .is_err()
    );
}

#[test]
#[ignore = "requires a private D-Bus session and GVfs"]
fn trash_round_trip_keeps_all_hundred_pins() {
    crate::tests::in_private_trash_session(
        "undo::capacity_tests::trash_round_trip_keeps_all_hundred_pins",
        |home| {
            let jobs = Jobs::default();
            let paths: Vec<_> = (0..100)
                .map(|i| {
                    let path = home.join(i.to_string());
                    fs::write(&path, [i]).unwrap();
                    path
                })
                .collect();
            jobs.enqueue_trash(paths.clone().into_iter()).unwrap();
            wait_idle(&jobs);
            let undo = jobs.latest_undo().unwrap();
            assert_eq!(
                (undo.len(), undo.omitted(), undo.parents.len()),
                (100, 0, 1)
            );
            jobs.undo(&undo).unwrap();
            wait_idle(&jobs);
            for (i, path) in paths.iter().enumerate() {
                assert_eq!(fs::read(path).unwrap(), [i as u8]);
            }
            jobs.redo(&jobs.latest_redo().unwrap()).unwrap();
            wait_idle(&jobs);
            let next = jobs.latest_undo().unwrap();
            assert_eq!(next.len(), 100);
            for (a, b) in undo.items.iter().zip(&next.items) {
                assert!(!a.original.exists());
                assert!(Arc::ptr_eq(&a.pins.item, &b.pins.item));
                assert!(Arc::ptr_eq(&a.pins.parent, &b.pins.parent));
            }
        },
    );
}
