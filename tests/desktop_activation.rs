//! Cold and warm desktop activation in an isolated session bus and profile.
mod common;
use gtk::{gio, glib, prelude::*};
use std::{
    env, fs,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

const APP: &str = "io.github.kochi_labs.Odyssey";
const MANAGER: &str = "org.freedesktop.FileManager1";
const APP_PATH: &str = "/io/github/kochi_labs/Odyssey";
const BUS: &str = "org.freedesktop.DBus";

#[test]
#[ignore = "requires a private GTK display and dbus-run-session"]
fn desktop_activation() {
    if let Some(root) = env::var_os("ODYSSEY_ACTIVATION_FIXTURE") {
        let root = PathBuf::from(root);
        assert_eq!(glib::home_dir(), root.join("home with spaces"));
        assert!(root.join("private-activation-profile").is_file());
        verify();
        return;
    }
    let installer = common::installer();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let home = root.join("home with spaces");
    let data = root.join("data");
    for dir in [
        home.join("First #1"),
        home.join("Second"),
        root.join("runtime"),
    ] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .unwrap();
    }
    fs::write(root.join("private-activation-profile"), []).unwrap();
    let profile = [
        ("HOME", home.clone()),
        ("XDG_DATA_HOME", data.clone()),
        ("XDG_CONFIG_HOME", root.join("config")),
        ("XDG_CACHE_HOME", root.join("cache")),
        ("XDG_STATE_HOME", root.join("state")),
        ("XDG_RUNTIME_DIR", root.join("runtime")),
    ];
    assert!(
        Command::new(installer)
            .args(["install", "--binary", env!("CARGO_BIN_EXE_odyssey")])
            .envs(profile.clone())
            .status()
            .unwrap()
            .success()
    );
    let binary = home.join(".local/bin/odyssey");
    fs::write(data.join("dbus-1/services/org.freedesktop.FileManager1.service"),
        format!("# Managed by Odyssey desktop integration\n[D-BUS Service]\nName={MANAGER}\nExec=\"{}\" --file-manager1-service\n",binary.display())).unwrap();
    let mut child = Command::new("timeout");
    if let (Some(runtime), Some(display)) = (
        env::var_os("XDG_RUNTIME_DIR"),
        env::var_os("WAYLAND_DISPLAY"),
    ) {
        child.env("WAYLAND_DISPLAY", PathBuf::from(runtime).join(display));
    }
    let status = child
        .args(["60s", "dbus-run-session", "--"])
        .arg(env::current_exe().unwrap())
        .args(["--exact", "desktop_activation", "--ignored", "--nocapture"])
        .envs(profile)
        .env("ODYSSEY_ACTIVATION_FIXTURE", root)
        .env(
            "XAUTHORITY",
            env::var_os("XAUTHORITY")
                .map(PathBuf::from)
                .unwrap_or_else(|| glib::home_dir().join(".Xauthority")),
        )
        .env("GDK_DEBUG", "no-portals")
        .env("GSK_RENDERER", "cairo")
        .env("GSETTINGS_BACKEND", "memory")
        .env_remove("AT_SPI_BUS_ADDRESS")
        .status()
        .unwrap();
    assert!(
        status.success(),
        "desktop activation child exited with {status}"
    );
}

fn verify() {
    let home = glib::home_dir();
    let binary = home.join(".local/bin/odyssey");
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let call = |dest: &str, path: &str, interface: &str, method: &str, params: &glib::Variant| {
        bus.call_sync(
            Some(dest),
            path,
            interface,
            method,
            Some(params),
            None,
            gio::DBusCallFlags::NONE,
            10000,
            gio::Cancellable::NONE,
        )
    };
    let broker = |method: &str, name: &str| {
        call(
            BUS,
            "/org/freedesktop/DBus",
            BUS,
            method,
            &(name,).to_variant(),
        )
    };
    let owner = |name: &str| broker("GetNameOwner", name).map(|reply| reply.child_get::<String>(0));
    let app = |method: &str, params: &glib::Variant| {
        call(APP, APP_PATH, "org.freedesktop.Application", method, params)
    };
    let windows = |expected: usize| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let xml = call(
                APP,
                &format!("{APP_PATH}/window"),
                "org.freedesktop.DBus.Introspectable",
                "Introspect",
                &().to_variant(),
            )
            .unwrap()
            .child_get::<String>(0);
            let count = xml.matches("<node name=").count();
            if count == expected {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "expected {expected} windows, got {xml}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let first = gio::File::for_path(home.join("First #1")).uri().to_string();
    let second = gio::File::for_path(home.join("Second")).uri().to_string();
    let invalid = "file://remote/tmp";
    let token = std::collections::HashMap::from([("activation-token", "test-token".to_variant())]);
    let startup = std::collections::HashMap::from([("desktop-startup-id", "test-id".to_variant())]);
    let empty = std::collections::HashMap::<String, glib::Variant>::new();
    app("Open", &(vec![&first, &second, &first], token).to_variant()).unwrap();
    windows(2);
    let primary = owner(APP).unwrap();
    app("Activate", &(startup,).to_variant()).unwrap();
    windows(2);
    let action = |name: &str| {
        app(
            "ActivateAction",
            &(name, Vec::<glib::Variant>::new(), &empty).to_variant(),
        )
        .unwrap()
    };
    action("new-window");
    windows(3);
    let error = app(
        "Open",
        &(vec![second.as_str(), invalid], &empty).to_variant(),
    )
    .unwrap_err();
    assert!(error.matches(gio::DBusError::InvalidArgs), "{error}");
    windows(3);

    let launcher = glib::user_data_dir().join(format!("applications/{APP}.desktop"));
    assert!(
        Command::new("gio")
            .arg("launch")
            .arg(&launcher)
            .arg(home.join("First #1"))
            .status()
            .unwrap()
            .success()
    );
    windows(4);
    let fallback = home.join("fallback.desktop");
    fs::write(
        &fallback,
        fs::read_to_string(launcher)
            .unwrap()
            .replace("DBusActivatable=true", "DBusActivatable=false"),
    )
    .unwrap();
    assert!(
        Command::new("gio")
            .arg("launch")
            .arg(fallback)
            .arg(home.join("First #1"))
            .arg(home.join("Second"))
            .status()
            .unwrap()
            .success()
    );
    windows(6);
    assert!(
        Command::new(&binary)
            .current_dir(&home)
            .arg("First #1")
            .status()
            .unwrap()
            .success()
    );
    windows(7);
    assert_eq!(owner(APP).unwrap(), primary);
    assert!(owner(MANAGER).is_err());
    action("view-operations");
    windows(7);

    let manager = |method: &str, uri: &str| {
        call(
            MANAGER,
            "/org/freedesktop/FileManager1",
            MANAGER,
            method,
            &(vec![uri], "").to_variant(),
        )
    };
    let error = manager("ShowFolders", invalid).unwrap_err();
    assert!(error.matches(gio::DBusError::InvalidArgs), "{error}");
    assert!(owner(MANAGER).is_ok());
    let deadline = Instant::now() + Duration::from_secs(12);
    while owner(MANAGER).is_ok() {
        assert!(Instant::now() < deadline, "idle provider still running");
        std::thread::sleep(Duration::from_millis(100));
    }
    manager("ShowItems", &first).unwrap();
    let original = owner(MANAGER).unwrap();
    let pid = broker("GetConnectionUnixProcessID", MANAGER)
        .unwrap()
        .child_get::<u32>(0);
    assert_eq!(fs::read_link(format!("/proc/{pid}/exe")).unwrap(), binary);
    manager("ShowItemProperties", &first).unwrap();
    assert_eq!(owner(MANAGER).unwrap(), original);
    let result = Command::new(&binary)
        .arg("--file-manager1")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("already owned"));
    assert_eq!(owner(MANAGER).unwrap(), original);
    assert_eq!(owner(APP).unwrap(), primary);
}
