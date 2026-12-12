use super::*;
use std::{
    env,
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[test]
#[ignore = "uses a private D-Bus session and application registry"]
fn one_time_handler_keeps_default_and_checks_for_removal() {
    // GIO caches XDG directories. Reuse the isolated process used by the
    // desktop Trash tests so the user's applications are never modified.
    crate::tests::in_private_trash_session(
        "open_with::tests::one_time_handler_keeps_default_and_checks_for_removal",
        check_handler,
    );
}

fn check_handler(home: &Path) {
    let apps = PathBuf::from(env::var_os("XDG_DATA_HOME").unwrap()).join("applications");
    fs::create_dir_all(&apps).unwrap();
    let script = home.join("capture");
    fs::write(&script, r#"printf %s "$1" > "$HOME/received""#).unwrap();
    for (id, exec) in [
        ("default", "/bin/true %f".to_owned()),
        ("alternate", format!("/bin/sh \"{}\" %f", script.display())),
    ] {
        fs::write(
            apps.join(format!("odyssey-{id}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName={id}\nExec={exec}\nMimeType=text/plain;\n"
            ),
        )
        .unwrap();
    }
    fs::write(
        apps.join("mimeinfo.cache"),
        "[MIME Cache]\ntext/plain=odyssey-default.desktop;odyssey-alternate.desktop;\n",
    )
    .unwrap();
    let config = PathBuf::from(env::var_os("XDG_CONFIG_HOME").unwrap());
    fs::write(
        config.join("mimeapps.list"),
        "[Default Applications]\ntext/plain=odyssey-default.desktop;\n",
    )
    .unwrap();

    let path = home.join(OsStr::from_bytes(b"with spaces \xff.txt"));
    fs::write(&path, b"test").unwrap();
    let file = gio::File::for_path(&path);
    let context = glib::MainContext::default();
    let info = context.block_on(regular_file(&file)).unwrap();
    let content = info.content_type().unwrap();
    let default_id = || {
        gio::AppInfo::default_for_type(&content, false)
            .unwrap()
            .id()
            .unwrap()
    };
    assert_eq!(default_id(), "odyssey-default.desktop");
    let alternate = gio::AppInfo::all_for_type(&content)
        .into_iter()
        .find(|app| app.id().as_deref() == Some("odyssey-alternate.desktop"))
        .unwrap();
    let launch = || {
        context.block_on(launch(
            &file,
            &info,
            &alternate,
            &gio::AppLaunchContext::new(),
        ))
    };
    launch().unwrap();
    let received = home.join("received");
    let end = Instant::now() + Duration::from_secs(5);
    while fs::read(&received).unwrap_or_default() != path.as_os_str().as_bytes() {
        assert!(
            Instant::now() < end,
            "handler did not receive the exact original path"
        );
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(default_id(), "odyssey-default.desktop");
    fs::remove_file(&path).unwrap();
    assert!(launch().unwrap_err().matches(gio::IOErrorEnum::NotFound));
}
