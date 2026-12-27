use super::*;
use std::os::unix::fs::symlink;

#[test]
fn rollback_restores_updated_and_removed_files_after_a_late_conflict() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let create = dir.path().join("create");
    let replace = dir.path().join("replace");
    let remove = dir.path().join("remove");
    let race = dir.path().join("race");
    fs::write(&replace, b"prior")?;
    fs::write(&remove, b"keep")?;
    let mut changes = [
        Change::new(&create)?,
        Change::new(&replace)?,
        Change::new(&remove)?,
        Change::new(&race)?,
    ];
    for i in [0, 1, 3] {
        changes[i].write(&b"updated"[..], 0o644)?;
    }
    fs::write(&race, b"late")?;
    assert!(publish(&mut changes).is_err());
    drop(changes);
    assert!(!create.exists());
    assert_eq!(fs::read(&replace)?, b"prior");
    assert_eq!(fs::read(&remove)?, b"keep");
    assert_eq!(fs::read(&race)?, b"late");
    assert_eq!(dir.path().read_dir()?.count(), 3);
    Ok(())
}

#[test]
fn symlink_or_unexpected_manifest_cannot_authorize_removal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let layout = Layout {
        root: root.to_owned(),
        data: root.join("share"),
        prefix: root.to_owned(),
        local: true,
        flatpak: false,
    };
    let unrelated = root.join("unrelated");
    fs::write(&unrelated, b"still here")?;
    let manifest = root.join("share/odyssey/desktop-install.json");
    fs::create_dir_all(manifest.parent().unwrap())?;
    symlink(&unrelated, &manifest)?;
    assert!(layout.apply(Path::new(""), true).is_err());
    fs::remove_file(&manifest)?;
    let malicious = Manifest::from([(
        unrelated.clone(),
        copy_hash(open_regular(&unrelated)?, io::sink())?,
    )]);
    fs::write(&manifest, serde_json::to_vec(&malicious)?)?;
    assert!(layout.apply(Path::new(""), true).is_err());
    assert_eq!(fs::read(&unrelated)?, b"still here");
    Ok(())
}

#[test]
fn checksum_is_compatible_with_existing_manifests() -> Result<()> {
    let mut content = Vec::new();
    let sha = copy_hash(&b"abc"[..], &mut content)?;
    assert_eq!(
        sha,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(content, b"abc");
    Ok(())
}

#[test]
fn staging_never_replaces_existing_files() -> Result<()> {
    for flatpak in [false, true] {
        for target in [
            "bin/odyssey",
            "share/dbus-1/services/io.github.kochi_labs.Odyssey.service",
        ] {
            let dir = tempfile::tempdir()?;
            let layout = Layout::stage(dir.path().join("stage"), flatpak);
            let source = dir.path().join("source");
            fs::write(&source, b"new")?;
            let existing = layout.root.join(target);
            fs::create_dir_all(existing.parent().unwrap())?;
            fs::write(&existing, b"keep")?;
            let result = layout.apply(&source, false);
            assert_eq!(
                fs::read(&existing)?,
                b"keep",
                "target {target}, flatpak {flatpak}"
            );
            assert!(result.unwrap_err().to_string().contains("unmanaged file"));
            if target != "bin/odyssey" {
                assert!(!layout.root.join("bin/odyssey").exists());
            }
        }
    }
    Ok(())
}

#[test]
fn staged_replacement_is_never_written_published_or_cleaned_up() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("target");
    let mut change = Change::new(&path)?;
    let staging = change.staged.path().to_owned();
    fs::rename(&staging, dir.path().join("displaced"))?;
    fs::write(&staging, b"sentinel")?;
    let mode = staging.metadata()?.permissions().mode();
    change.write(&b"new"[..], 0o755)?;
    assert_eq!(fs::read(&staging)?, b"sentinel");
    assert_eq!(staging.metadata()?.permissions().mode(), mode);
    assert!(publish(&mut [change]).is_err());
    assert!(!path.exists());
    assert_eq!(fs::read(staging)?, b"sentinel");
    Ok(())
}

#[test]
fn verification_is_read_only_and_rejects_missing_modified_and_redirected_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("local");
    let layout = Layout {
        prefix: root.clone(),
        root: root.clone(),
        data: dir.path().join("data"),
        local: true,
        flatpak: false,
    };
    assert!(layout.verify().is_err());
    assert!(!root.exists());
    let source = dir.path().join("source");
    fs::write(&source, b"not an executable program")?;
    layout.apply(&source, false)?;
    let count = layout.verify()?;
    assert_eq!(
        count,
        1 + layout.templates()?.len() + layout.catalogs().len()
    );
    let path = root.join("bin/odyssey");
    fs::set_permissions(&path, Permissions::from_mode(0o644))?;
    assert!(layout.verify().is_err());
    fs::set_permissions(&path, Permissions::from_mode(0o755))?;
    fs::write(&path, b"changed")?;
    assert!(layout.verify().is_err());
    assert_eq!(fs::read(&path)?, b"changed");
    fs::remove_file(&path)?;
    assert!(layout.verify().is_err());
    symlink(&source, &path)?;
    assert!(layout.verify().is_err());
    assert_eq!(fs::read_link(path)?, source);
    Ok(())
}

#[test]
fn late_directory_error_restores_all_published_paths() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let old = tmp.path().join("bin/app");
    let new = tmp.path().join("share/entry");
    fs::create_dir_all(old.parent().unwrap())?;
    fs::write(&old, b"installed")?;
    let mut changes = [Change::new(&old)?, Change::new(&new)?];
    for change in &mut changes {
        change.write(&b"candidate"[..], 0o755)?;
    }
    let result = publish_checked(&mut changes, |_| {
        assert_eq!(fs::read(&old)?, b"candidate");
        assert_eq!(fs::read(&new)?, b"candidate");
        Err(io::Error::from_raw_os_error(libc::ENOSPC).into())
    });
    assert!(result.is_err());
    drop(changes);
    assert_eq!(fs::read(old)?, b"installed");
    assert!(!new.exists());
    Ok(())
}

#[test]
fn late_permission_or_link_change_stops_upgrade() -> Result<()> {
    for link in [false, true] {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("tool");
        fs::write(&file, b"original")?;
        fs::set_permissions(&file, Permissions::from_mode(0o644))?;
        let mut change = Change::new(&file)?;
        change.write(&b"candidate"[..], 0o755)?;
        if link {
            fs::hard_link(&file, tmp.path().join("alias"))?;
        } else {
            fs::set_permissions(&file, Permissions::from_mode(0o600))?;
        }
        assert!(publish(&mut [change]).is_err());
        assert_eq!(fs::read(file)?, b"original");
    }
    Ok(())
}
