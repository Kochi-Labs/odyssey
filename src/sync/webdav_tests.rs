//! Run only against a mounted writable dav://127.0.0.1:PORT/ with a
//! disposable local document root. Never use an existing remote folder.
use super::*;
use std::fs;

#[test]
#[ignore = "requires a private mounted loopback WebDAV share and ODYSSEY_SYNC_DAV_ROOT/PORT"]
fn loopback_webdav_both_directions_and_changed_remote() {
    let Some(root) = std::env::var_os("ODYSSEY_SYNC_DAV_ROOT") else {
        return;
    };
    let root = fs::canonicalize(root).unwrap();
    assert!(root.starts_with("/tmp"));
    let port: u16 = std::env::var("ODYSSEY_SYNC_DAV_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let remote = tempfile::tempdir_in(root).unwrap();
    let name = remote.path().file_name().unwrap().to_str().unwrap();
    let local = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let uris = [
        gio::File::for_path(local.path()).uri().to_string(),
        format!("dav://127.0.0.1:{port}/{name}"),
    ];
    let cancel = gio::Cancellable::new();
    let scan = || Plan::at(uris.clone(), Mode::Safe, &cancel, state.path()).unwrap();
    fs::create_dir(local.path().join("album")).unwrap();
    let photo = "album/July photo.jpg";
    fs::write(local.path().join(photo), b"from laptop").unwrap();
    fs::write(remote.path().join("notes"), b"from server").unwrap();
    // Apache emits a transient weak ETag for newly modified files.
    fs::File::open(remote.path().join("notes"))
        .unwrap()
        .set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
        )
        .unwrap();
    let plan = scan();
    assert_eq!(plan.changes.len(), 3);
    assert_eq!(plan.apply(&cancel).unwrap(), 3);
    assert_eq!(fs::read(remote.path().join(photo)).unwrap(), b"from laptop");
    assert_eq!(
        fs::read(local.path().join("notes")).unwrap(),
        b"from server"
    );
    assert!(scan().changes.is_empty());

    // Another server client edits the source between preview and apply.
    fs::write(remote.path().join("notes"), b"second edit").unwrap();
    let plan = scan();
    assert_eq!(plan.changes.len(), 1);
    assert_eq!(plan.changes[0].action, Action::Copy(1));
    fs::write(remote.path().join("notes"), b"later edits").unwrap();
    assert!(plan.apply(&cancel).is_err());
    assert_eq!(
        fs::read(local.path().join("notes")).unwrap(),
        b"from server"
    );
}
