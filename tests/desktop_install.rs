//! Exercise installation, upgrade, removal and packaging in a disposable profile.
mod common;

use std::{
    env, fs,
    io::{self, Read},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
};

const APP: &str = "io.github.kochi_labs.Odyssey";
const BINARY: &str = env!("CARGO_BIN_EXE_odyssey");
const DEFAULT: &str = "[Default Applications]\ninode/directory=other.desktop;\n";
const PROVIDER: &str = "dbus-1/services/org.freedesktop.FileManager1.service";

fn check_binary(path: &Path) -> io::Result<()> {
    let mut original = fs::File::open(BINARY)?;
    let mut installed = fs::File::open(path)?;
    let metadata = installed.metadata()?;
    assert_ne!(metadata.permissions().mode() & 0o100, 0);
    assert_eq!(original.metadata()?.len(), metadata.len());
    // Debug executables may be hundreds of MiB. Compare a chunk at a time.
    let mut expected = [0; 65536];
    let mut actual = [0; 65536];
    loop {
        let n = original.read(&mut expected)?;
        if n == 0 {
            return Ok(());
        }
        installed.read_exact(&mut actual[..n])?;
        assert!(expected[..n] == actual[..n], "installed binary changed");
    }
}

#[test]
#[ignore = "requires desktop-file-validate and appstreamcli"]
fn install_upgrade_restore_and_stage() -> io::Result<()> {
    let installer = common::installer();
    let profile = tempfile::tempdir()?;
    let root = profile.path();
    let home = root.join("home with spaces");
    let data = root.join("user data");
    let config = root.join("config");
    let mime = config.join("mimeapps.list");
    let other = data.join("applications/other.desktop");
    let binary = home.join(".local/bin/odyssey");
    let launcher = data.join(format!("applications/{APP}.desktop"));
    let service = data.join(format!("dbus-1/services/{APP}.service"));
    let helper = data.join("xfce4/helpers/odyssey.desktop");
    let icon = data.join(format!("icons/hicolor/scalable/apps/{APP}.svg"));
    let catalog = data.join(format!("metainfo/{APP}.metainfo.xml"));
    let manifest = home.join(".local/share/odyssey/desktop-install.json");
    let run = |action: &str| {
        let mut cmd = Command::new(&installer);
        cmd.arg(action)
            .args(["--binary", BINARY])
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &config)
            .env("XDG_DATA_HOME", &data)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_STATE_HOME", root.join("state"));
        cmd
    };

    fs::create_dir_all(&config)?;
    fs::create_dir_all(data.join("applications"))?;
    fs::create_dir_all(home.join(".local/bin"))?;
    fs::write(&mime, DEFAULT)?;
    fs::write(
        &other,
        "[Desktop Entry]\nType=Application\nName=Other\nExec=true\n",
    )?;

    // This Rust test harness rejects --restore-desktop. Uninstall must succeed
    // without executing or removing an unrelated file when no manifest exists.
    fs::copy(env::current_exe()?, &binary)?;
    let error = run("install").output()?;
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("unmanaged"));
    assert!(run("uninstall").status()?.success());
    fs::remove_file(&binary)?;

    // Fail partway through preparation. Nothing should have been published.
    fs::write(data.join("icons"), b"blocked")?;
    assert!(!run("install").output()?.status.success());
    assert!(!launcher.try_exists()? && !binary.try_exists()? && !manifest.try_exists()?);
    fs::remove_file(data.join("icons"))?;

    for _ in 0..2 {
        assert!(run("install").status()?.success());
        assert!(
            Command::new("desktop-file-validate")
                .arg(&launcher)
                .status()?
                .success()
        );
        assert!(
            Command::new("appstreamcli")
                .args(["validate", "--no-net"])
                .arg(&catalog)
                .status()?
                .success()
        );
        check_binary(&binary)?;
        assert!(fs::read_to_string(&service)?.contains(binary.to_str().unwrap()));
        assert!(fs::read_to_string(&helper)?.contains("X-XFCE-Category=FileManager"));
        assert_eq!(
            fs::read_to_string(&icon)?,
            include_str!("../data/io.github.kochi_labs.Odyssey.svg")
        );
        assert!(
            fs::read_to_string(&launcher)?
                .lines()
                .any(|s| s == format!("Icon={APP}"))
        );
        assert_eq!(fs::read_to_string(&mime)?, DEFAULT);
    }

    let saved = fs::read_to_string(&launcher)?;
    let modified = format!("{saved}# Local modification\n");
    fs::write(&launcher, &modified)?;
    let error = run("uninstall").output()?;
    assert!(!error.status.success());
    assert!(String::from_utf8_lossy(&error.stderr).contains("modified"));
    assert_eq!(fs::read_to_string(&launcher)?, modified);
    assert_ne!(binary.metadata()?.permissions().mode() & 0o100, 0);
    fs::write(&launcher, saved)?;

    fs::create_dir_all(config.join("odyssey"))?;
    fs::write(
        config.join("odyssey/previous-folder-default"),
        "other.desktop;",
    )?;
    fs::write(
        &mime,
        format!("[Default Applications]\ninode/directory={APP}.desktop;\n"),
    )?;
    let provider = data.join(PROVIDER);
    fs::write(
        &provider,
        format!(
            "# Managed by Odyssey desktop integration\n[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec=\"{}\" --file-manager1-service\n",
            binary.display()
        ),
    )?;
    assert!(run("uninstall").status()?.success());
    assert!(run("uninstall").status()?.success());
    for path in [
        provider, binary, launcher, service, helper, icon, catalog, manifest,
    ] {
        assert!(!path.try_exists()?, "left behind {}", path.display());
    }
    assert!(other.is_file());
    assert_eq!(fs::read_to_string(&mime)?, DEFAULT);

    let system = root.join("system");
    assert!(
        run("stage")
            .arg("--destdir")
            .arg(&system)
            .status()?
            .success()
    );
    let share = system.join("usr/share");
    let desktop = format!("applications/{APP}.desktop");
    assert!(
        fs::read_to_string(share.join(&desktop))?
            .contains("Exec=\"/usr/bin/odyssey\" --desktop %U")
    );
    assert!(!share.join(PROVIDER).try_exists()?);

    let app = root.join("app");
    assert!(
        run("stage")
            .args(["--flatpak", "--destdir"])
            .arg(&app)
            .status()?
            .success()
    );
    let share = app.join("share");
    assert!(
        fs::read_to_string(share.join(format!("dbus-1/services/{APP}.service")))?
            .lines()
            .any(|line| line == "Exec=odyssey --gapplication-service")
    );
    assert!(
        fs::read_to_string(share.join(desktop))?
            .lines()
            .any(|line| line == "Exec=odyssey --desktop %U")
    );
    assert!(!share.join("xfce4").try_exists()?);
    Ok(())
}
