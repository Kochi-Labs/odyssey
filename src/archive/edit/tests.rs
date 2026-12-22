use super::*;
use crate::archive::{compress, extract};

fn run<T>(f: impl FnOnce(&mut Transfer<'_>) -> T) -> T {
    f(&mut Transfer {
        creation: None,
        reviewed: None,
        cancel: &AtomicBool::new(false),
        progress: &mut |_, _| {},
        buffer: Vec::new(),
    })
}

fn fixture(folder: &Path) -> PathBuf {
    let docs = folder.join("docs");
    fs::create_dir(&docs).unwrap();
    fs::write(docs.join("first"), "original").unwrap();
    fs::write(docs.join("second"), "remove").unwrap();
    let input = folder.join("source.zip");
    run(|t| compress(std::iter::once(docs), &input, t)).unwrap();
    input
}

#[test]
fn edits_are_batched_and_save_as_keeps_source() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let input = fixture(folder);
    let original = fs::read(&input).unwrap();
    let local = folder.join("local");
    fs::write(&local, "replacement").unwrap();
    let changes = [
        Change::Rename("docs".into(), "文書".into()),
        Change::Remove("docs/second".into()),
        Change::Replace("docs/first".into(), local.clone()),
        Change::Add("extra".into(), local),
    ];
    for suffix in ["zip", "tar", "tar.gz", "tar.xz"] {
        let path = folder.join(format!("converted.{suffix}"));
        run(|t| save(&input, &path, &changes, t)).unwrap();
        assert_eq!(fs::read(&input).unwrap(), original);
        let root = folder.join(format!("result-{suffix}"));
        run(|t| extract(&path, &root, t)).unwrap();
        assert_eq!(fs::read(root.join("文書/first")).unwrap(), b"replacement");
        assert!(!root.join("文書/second").exists());
        assert_eq!(fs::read(root.join("extra")).unwrap(), b"replacement");
    }
}

#[test]
fn replace_verifies_and_cleans_up_only_after_success() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let input = fixture(folder);
    let original = fs::read(&input).unwrap();
    let collision = [Change::Rename("docs/first".into(), "docs/second".into())];
    assert!(run(|t| save(&input, &input, &collision, t)).is_err());
    assert_eq!(fs::read(&input).unwrap(), original);
    let changes = [Change::Rename("docs/first".into(), "third".into())];
    run(|t| save(&input, &input, &changes, t)).unwrap();
    recover(&input).unwrap();
    assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
    let root = folder.join("result");
    run(|t| extract(&input, &root, t)).unwrap();
    assert_eq!(fs::read(root.join("third")).unwrap(), b"original");
    assert!(!root.join("docs/first").exists());
}

#[test]
fn invalid_member_cancellation_and_existing_output_do_not_publish() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let input = fixture(folder);
    let output = folder.join("copy.zip");
    let invalid = [Change::Rename("docs".into(), "../outside".into())];
    assert!(run(|t| save(&input, &output, &invalid, t)).is_err());
    assert!(run(|t| save(&input, &output, &[Change::Remove("missing".into())], t)).is_err());
    assert_eq!(
        run(|t| {
            t.cancel.store(true, Ordering::Relaxed);
            save(&input, &output, &[], t)
        })
        .unwrap_err()
        .kind(),
        io::ErrorKind::Interrupted
    );
    assert!(!output.exists());
    fs::write(&output, b"keep me").unwrap();
    assert!(run(|t| save(&input, &output, &[], t)).is_err());
    assert_eq!(fs::read(&output).unwrap(), b"keep me");
}

#[test]
fn removal_applies_only_to_original_selection() {
    let temp = tempfile::tempdir().unwrap();
    let input = fixture(temp.path());
    let changes = [
        Change::Rename("docs/first".into(), "docs/second".into()),
        Change::Remove("docs/second".into()),
    ];
    run(|t| save(&input, &input, &changes, t)).unwrap();
    let root = temp.path().join("result");
    run(|t| extract(&input, &root, t)).unwrap();
    assert_eq!(fs::read(root.join("docs/second")).unwrap(), b"original");
}

#[test]
fn save_reports_only_rebuilt_members_and_counts_empty_files_once() {
    let temp = tempfile::tempdir().unwrap();
    let input = fixture(temp.path());
    let empty = temp.path().join("empty");
    fs::write(&empty, []).unwrap();
    let changes = [
        Change::Remove("docs/second".into()),
        Change::Add("docs/empty".into(), empty),
    ];
    let mut completed = Vec::new();
    let mut progress = |done, size| {
        if done == size {
            completed.push(size)
        }
    };
    let mut transfer = Transfer {
        creation: None,
        reviewed: None,
        cancel: &AtomicBool::new(false),
        progress: &mut progress,
        buffer: Vec::new(),
    };
    save(
        &input,
        &temp.path().join("copy.zip"),
        &changes,
        &mut transfer,
    )
    .unwrap();
    completed.sort();
    assert_eq!(completed, [0, 0, 8]);
}

#[test]
fn read_only_and_multiply_linked_archives_require_save_as() {
    use std::os::unix::fs::PermissionsExt;
    for read_only in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let input = fixture(folder);
        let alias = folder.join("other.zip");
        if read_only {
            fs::set_permissions(&input, fs::Permissions::from_mode(0o444)).unwrap();
        } else {
            fs::hard_link(&input, &alias).unwrap();
        }
        let original = fs::read(&input).unwrap();
        let before = input.metadata().unwrap();
        let changes = [Change::Remove("docs/second".into())];
        let error = run(|t| save(&input, &input, &changes, t)).unwrap_err();
        assert!(error.to_string().contains("Save As"));
        let copy = folder.join("new.zip");
        run(|t| save(&input, &copy, &changes, t)).unwrap();
        let root = folder.join("result");
        run(|t| extract(&copy, &root, t)).unwrap();
        assert!(!root.join("docs/second").exists());
        assert_eq!(fs::read(&input).unwrap(), original);
        assert_eq!(input.metadata().unwrap().ino(), before.ino());
        assert_eq!(input.metadata().unwrap().nlink(), before.nlink());
        if !read_only {
            assert_eq!(alias.metadata().unwrap().ino(), before.ino());
        }
    }
}

#[test]
fn conflicting_edits_are_rejected_in_both_orders_before_publication() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let input = fixture(folder);
    let original = fs::read(&input).unwrap();
    let output = folder.join("copy.zip");
    let member = PathBuf::from("docs/first");
    let rename = Change::Rename(member.clone(), "docs/renamed".into());
    let replace = Change::Replace(member.clone(), folder.join("docs/second"));
    let remove = Change::Remove(member.clone());
    let parent = Change::Remove("docs".into());
    for mut changes in [
        [
            rename.clone(),
            Change::Rename(member.clone(), "other".into()),
        ],
        [
            replace.clone(),
            Change::Replace(member.clone(), folder.join("docs/first")),
        ],
        [remove.clone(), rename.clone()],
        [remove, replace.clone()],
        [parent.clone(), rename],
        [parent.clone(), replace],
        [
            parent,
            Change::Add("docs/added".into(), folder.join("docs/first")),
        ],
    ] {
        for _ in 0..2 {
            assert!(run(|t| Plan::new(&changes, t)).is_err());
            assert!(run(|t| save(&input, &output, &changes, t)).is_err());
            assert!(!output.exists());
            changes.reverse();
        }
    }
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
}

#[test]
fn compatible_edits_preserve_original_identity_and_allow_new_entries() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let input = fixture(folder);
    let output = folder.join("copy.zip");
    let changes = [
        Change::Rename("docs/first".into(), "docs/renamed".into()),
        Change::Replace("docs/first".into(), folder.join("docs/second")),
        Change::Remove("docs/second".into()),
        Change::Add("docs/second".into(), folder.join("docs/first")),
    ];
    run(|t| save(&input, &output, &changes, t)).unwrap();
    let root = folder.join("result");
    run(|t| extract(&output, &root, t)).unwrap();
    assert_eq!(fs::read(root.join("docs/renamed")).unwrap(), b"remove");
    assert_eq!(fs::read(root.join("docs/second")).unwrap(), b"original");
    assert!(!root.join("docs/first").exists());
}

#[test]
fn unlocked_files_can_only_be_exported_to_a_new_location() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("locked.zip");
    let output = dir.path().join("copy.tar");
    let secret = "example";
    let mut zip = ZipWriter::new(File::create(&source).unwrap());
    zip.start_file(
        "note",
        SimpleFileOptions::default().with_aes_encryption(zip::AesMode::Aes256, secret),
    )
    .unwrap();
    zip.write_all(b"value").unwrap();
    zip.finish().unwrap();
    let bytes = fs::read(&source).unwrap();
    let changes = [Change::Rename("note".into(), "new".into())];
    for (target, password) in [(&source, secret), (&output, "wrong")] {
        assert!(run(|t| save_reviewed(&source, target, &changes, &[], Some(password), t)).is_err());
        assert_eq!(fs::read(&source).unwrap(), bytes);
        assert!(!output.exists());
    }
    run(|t| save_reviewed(&source, &output, &changes, &[], Some(secret), t)).unwrap();
    assert_eq!(fs::read(&source).unwrap(), bytes);
    let out = dir.path().join("out");
    run(|t| extract(&output, &out, t)).unwrap();
    assert_eq!(fs::read(out.join("new")).unwrap(), b"value");
}

#[test]
fn a_reviewed_local_input_cannot_be_swapped_before_save() {
    let dir = tempfile::tempdir().unwrap();
    let source = fixture(dir.path());
    let output = dir.path().join("out.zip");
    let local = dir.path().join("input");
    fs::write(&local, "first").unwrap();
    let version = crate::archive::request::Version::read(&local).unwrap();
    fs::rename(&local, dir.path().join("held")).unwrap();
    fs::write(&local, "other").unwrap();
    let changes = [Change::Add("added".into(), local)];
    assert!(run(|t| save_reviewed(&source, &output, &changes, &[Some(version)], None, t)).is_err());
    assert!(!output.exists());
}
