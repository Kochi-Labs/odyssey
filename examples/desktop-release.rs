//! Collect desktop checks in disposable logins. Verification runs headlessly.
use gtk::{gio, glib, prelude::*};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::Path,
    process::{Command, ExitCode},
};

#[path = "desktop-release/matrix.rs"]
mod matrix;
#[path = "desktop-release/payload.rs"]
mod payload;

#[cfg(test)]
#[path = "desktop-release/tests.rs"]
mod tests;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Desktop = (&'static str, &'static str, &'static str);
const USAGE: &str = "Usage: desktop-release start|check REPORTS BINARY [MANIFEST TARGET ARTIFACT]
       desktop-release verify-payload TARGET BINARY
       desktop-release verify-packages DIRECTORY MANIFEST
       desktop-release verify|verify-six REPORTS BINARY
       desktop-release verify-matrix REPORTS MANIFEST";
const APP: &str = "io.github.kochi_labs.Odyssey";
const HANDLER: &str = "io.github.kochi_labs.Odyssey.desktop";
const MANAGER: &str = "org.freedesktop.FileManager1";
const DBUS: &str = "org.freedesktop.DBus";
const DESKTOPS: [Desktop; 6] = [
    ("KDE", "plasmashell", "dolphin"),
    ("GNOME", "gnome-shell", "nautilus"),
    ("XFCE", "xfce4-session", "thunar"),
    ("CINNAMON", "cinnamon", "nemo"),
    ("HYPRLAND", "Hyprland", "thunar"),
    ("SWAY", "sway", "thunar"),
];
const CHECKS: [(&str, &str); 9] = [
    (
        "launch",
        "Launch from the menu. Verify icon, task grouping, focus and New Window.",
    ),
    (
        "open",
        "Check the test folder opens and Show in Folder selects the exact file.",
    ),
    (
        "browsers",
        "In Firefox and a Chromium browser reveal local downloads, cold and warm.",
    ),
    (
        "transfer",
        "Copy and cut both ways with {peer}. Verify contents and cancel a move.",
    ),
    (
        "drag",
        "Drag files both ways with {peer}. Cancel a Trash drop, then confirm and restore.",
    ),
    (
        "operations",
        "Background a transfer. Check the notification, View Operations and mute.",
    ),
    (
        "device",
        "Mount a test USB drive, cancel removal while busy, then safely eject it.",
    ),
    (
        "access",
        "Check keyboard navigation, Orca, contrast, dark mode and 2× display scaling.",
    ),
    (
        "restore",
        "Disable activation, restore folder and helper defaults and close Odyssey.",
    ),
];

fn portable(target: &str) -> bool {
    matches!(target, "flatpak" | "appimage")
}

fn valid_session(name: &str, session: &str) -> bool {
    session == "wayland" || (session == "x11" && !matches!(name, "HYPRLAND" | "SWAY"))
}

fn checks(host_selected: bool) -> [(&'static str, &'static str); CHECKS.len()] {
    let mut checks = CHECKS;
    if host_selected {
        checks[1] = (
            "host-open",
            "Check that the host opens the test folder in Odyssey.",
        );
        checks[2] = (
            "host-browsers",
            "In Firefox and Chromium reveal downloads via the host file manager, cold and warm.",
        );
        checks[8] = (
            "host-restore",
            "Restore the original host folder preference and close Odyssey.",
        );
    }
    checks
}

fn check_names(host_selected: bool) -> [&'static str; CHECKS.len()] {
    checks(host_selected).map(|(key, _)| key)
}

fn desktop(names: &str) -> Result<Desktop> {
    names
        .to_ascii_uppercase()
        .split(':')
        .find_map(|name| {
            let name = if name == "X-CINNAMON" {
                "CINNAMON"
            } else {
                name
            };
            DESKTOPS.into_iter().find(|d| d.0 == name)
        })
        .ok_or_else(|| "Run from a supported desktop login.".into())
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = glib::Checksum::new(glib::ChecksumType::Sha256).ok_or("SHA-256 unavailable")?;
    let mut input = io::BufReader::new(fs::File::open(path)?);
    loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        hash.update(buf);
        let count = buf.len();
        input.consume(count);
    }
    hash.string().ok_or_else(|| "SHA-256 failed".into())
}

fn write_new(path: &Path, value: &Value) -> Result<()> {
    let mut out =
        tempfile::NamedTempFile::new_in(path.parent().ok_or("missing report directory")?)?;
    serde_json::to_writer_pretty(&mut out, value)?;
    out.persist_noclobber(path)?;
    Ok(())
}

fn read_regular(path: &Path) -> Result<Vec<u8>> {
    if !path.symlink_metadata()?.is_file() {
        return Err(format!("Expected a regular file at {}", path.display()).into());
    }
    Ok(fs::read(path)?)
}

fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&read_regular(path)?)?)
}

fn complete(data: &Value, name: &str, build: &str, host_selected: bool) -> bool {
    data["desktop"] == name
        && data["binary"] == build
        && data["passed"] == json!(check_names(host_selected))
        && data["session"]
            .as_str()
            .is_some_and(|s| valid_session(name, s))
        && data["completed"]
            .as_str()
            .is_some_and(|s| glib::DateTime::from_iso8601(s, None).is_ok())
}

fn verify(folder: &Path, build: &str, desktops: &[Desktop]) -> Result<()> {
    let mut failures = vec![];
    for &(name, ..) in desktops {
        let path = folder.join(format!("{name}.json"));
        let data = match read_json(&path) {
            Ok(data) => data,
            Err(err) => {
                failures.push(format!("Missing or unreadable results for {name} ({err})"));
                continue;
            }
        };
        if !complete(&data, name, build, false) {
            failures.push(format!("Incomplete or mismatched results for {name}"));
        }
    }
    if !failures.is_empty() {
        return Err(failures.join("\n").into());
    }
    Ok(())
}

fn prior_handler<'a>(state: &'a Value, build: &str, pid: &str, bus: &str) -> Result<&'a str> {
    if state["binary"] != build {
        return Err("Build changed after setup.".into());
    }
    if state["shell"]
        .as_str()
        .is_none_or(|s| s.is_empty() || s == pid)
        || state["bus"]
            .as_str()
            .is_none_or(|s| s.is_empty() || s == bus)
    {
        return Err("Use a new login and session bus.".into());
    }
    state["previous"]
        .as_str()
        .filter(|s| *s != HANDLER)
        .ok_or_else(|| "Missing original folder handler.".into())
}

fn run(program: &str, args: &[&str]) -> Result<String> {
    let out = Command::new("timeout")
        .args(["15", program])
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "{program} failed ({}) {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn default_handler() -> Result<String> {
    run("xdg-mime", &["query", "default", "inode/directory"])
}

fn bus_query(
    bus: &gio::DBusConnection,
    method: &str,
    args: Option<&glib::Variant>,
) -> Result<glib::Variant> {
    Ok(bus.call_sync(
        Some(DBUS),
        "/org/freedesktop/DBus",
        DBUS,
        method,
        args,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        15_000,
        gio::Cancellable::NONE,
    )?)
}

fn owner(bus: &gio::DBusConnection, name: &str, build: &str) -> Result<()> {
    let (pid,) = bus_query(
        bus,
        "GetConnectionUnixProcessID",
        Some(&(name,).to_variant()),
    )?
    .get::<(u32,)>()
    .ok_or("Invalid owner PID")?;
    if digest(Path::new(&format!("/proc/{pid}/exe")))? != build {
        return Err(format!("Another build or application owns {name}").into());
    }
    Ok(())
}

fn flatpak_owner(build: &str) -> Result<()> {
    let processes = run("flatpak", &["ps", "--columns=application:full,child-pid"])?;
    for line in processes.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() == Some(APP) {
            let pid = fields.next().ok_or("Missing Flatpak PID")?.parse::<u32>()?;
            if digest(Path::new(&format!("/proc/{pid}/exe")))? == build {
                return Ok(());
            }
        }
    }
    Err("No running Flatpak instance matches the installed binary".into())
}

fn check_activation(
    bus: &gio::DBusConnection,
    build: &str,
    peer: &str,
    target: &str,
) -> Result<()> {
    // Flatpak has a private /tmp and access to the disposable user's home.
    let root = tempfile::Builder::new()
        .prefix("Odyssey # ")
        .tempdir_in(glib::home_dir())?;
    let path = root.path().canonicalize()?;
    let sample = path.join("Quarter Notes 旧 #1.txt");
    fs::write(&sample, "Odyssey desktop test")?;
    if !portable(target) {
        let uri = gio::File::for_path(sample).uri();
        bus.call_sync(
            Some(MANAGER),
            "/org/freedesktop/FileManager1",
            MANAGER,
            "ShowItems",
            Some(&(vec![uri.as_str()], "").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            15_000,
            gio::Cancellable::NONE,
        )?;
        owner(bus, MANAGER, build)?;
    }
    let status = Command::new("timeout")
        .args(["15", "xdg-open"])
        .arg(path)
        .status()?;
    if !status.success() {
        return Err(format!("xdg-open failed ({status})").into());
    }
    run("gdbus", &["wait", "--session", "--timeout", "10", APP])?;
    if target == "flatpak" {
        // The host bus sees the sandbox proxy, not Odyssey's executable.
        flatpak_owner(build)?;
    } else {
        owner(bus, APP, build)?;
    }
    for (key, step) in checks(portable(target)) {
        println!("{}", step.replace("{peer}", peer));
        print!("Type PASS after checking this step. ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if answer.trim_end_matches(['\r', '\n']) != "PASS" {
            return Err(format!("Unverified step {key}").into());
        }
    }
    Ok(())
}

fn collect(step: &str, folder: &Path, binary: &Path, args: &[std::ffi::OsString]) -> Result<()> {
    let build = digest(binary)?;
    let build = build.as_str();
    let (name, shell, peer) = desktop(&env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())?;
    let configured = env::var("ODYSSEY_RELEASE_PEER").ok();
    let peer = configured.as_deref().unwrap_or(peer);
    if peer.trim().is_empty() || glib::find_program_in_path(peer).is_none() {
        return Err(format!("Missing native file manager {peer}").into());
    }
    let protocol = env::var("XDG_SESSION_TYPE").unwrap_or_default();
    if !valid_session(name, &protocol) {
        return Err("Missing or unsupported graphical session.".into());
    }
    let host = glib::os_info("ID").unwrap_or_default();
    let (key, target, release) = match args {
        [] => (name.to_owned(), "", Value::Null),
        [manifest, target, artifact] => {
            let target = target.to_str().ok_or(USAGE)?;
            let key = format!("{target}-{name}-{protocol}");
            let matrix = matrix::Matrix::read(Path::new(manifest))?;
            let release = matrix.select(&key, build, Path::new(artifact))?;
            if !matrix::valid_host(target, &host) {
                return Err(format!("Wrong distribution for {key}").into());
            }
            (key, target, release.clone())
        }
        _ => return Err(USAGE.into()),
    };
    let payload = if target.is_empty() {
        Value::Null
    } else {
        Value::String(payload::verify(target, binary)?)
    };
    let uid = gio::Credentials::new().unix_user()?.to_string();
    let pid = run("pgrep", &["-u", &uid, "-xo", shell])?;
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    // Keep the existing pending-file format, including the printed GVariant tuple.
    let id = bus_query(&bus, "GetId", None)?.print(true).to_string();
    let pending = folder.join(format!("{key}.pending"));
    let report = folder.join(format!("{key}.json"));
    if report.try_exists()? {
        return Err("Use a fresh results directory for a new run.".into());
    }
    if step == "start" {
        let previous = default_handler()?;
        if previous == HANDLER {
            return Err("Start with the stock folder handler.".into());
        }
        fs::create_dir_all(folder)?;
        write_new(
            &pending,
            &json!({
                "binary": build, "previous": previous, "shell": pid, "bus": id,
                "payload": payload,
                "release": release, "session": protocol, "peer": peer, "host": host.as_str()
            }),
        )?;
        if portable(target) {
            println!("Select Odyssey for folders in the host desktop settings.");
        } else {
            println!(
                "Enable Odyssey for folders and Show in Folder. On Xfce select its helper too."
            );
        }
        println!("Sign out, sign in, then run the check step before opening a file manager.");
        return Ok(());
    }
    let state = read_json(&pending)?;
    if state["release"] != release
        || state["payload"] != payload
        || state.get("session").is_some_and(|s| s != &protocol)
        || state.get("peer").is_some_and(|s| s != peer)
        || state.get("host").is_some_and(|s| s != host.as_str())
    {
        return Err("Release, payload, session type, peer or host changed after setup.".into());
    }
    let previous = prior_handler(&state, build, &pid, &id)?;
    if default_handler()? != HANDLER {
        return Err("Odyssey is not the effective folder handler.".into());
    }
    check_activation(&bus, build, peer, target)?;
    if default_handler()? != previous {
        return Err("Folder handler did not return to the original.".into());
    }
    let completed = glib::DateTime::now_utc()?.format_iso8601()?;
    write_new(
        &report,
        &json!({
            "binary": build, "desktop": name, "session": protocol,
            "payload": payload,
            "release":release, "previous":previous, "peer":peer, "host":host.as_str(),
            "passed": check_names(portable(target)), "completed": completed.as_str(),
        }),
    )?;
    fs::remove_file(pending)?;
    Ok(())
}

fn cli() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        println!("{USAGE}");
        return Ok(());
    }
    let [step, folder, binary, extra @ ..] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let folder = Path::new(folder);
    match step.to_str() {
        Some("verify-payload") if extra.is_empty() => {
            let target = folder.to_str().ok_or(USAGE)?;
            let hash = payload::verify(target, Path::new(binary))?;
            println!("Verified {target} desktop payload SHA-256 {hash}");
            Ok(())
        }
        Some("verify-packages") if extra.is_empty() => {
            matrix::Matrix::read(Path::new(binary))?.verify_packages(folder)?;
            println!("All package bytes match the declared release claims.");
            Ok(())
        }
        Some("verify-matrix") if extra.is_empty() => {
            matrix::Matrix::read(Path::new(binary))?.verify(folder)?;
            println!("All declared package and session reports match the release manifest.");
            Ok(())
        }
        Some(mode @ ("verify" | "verify-six")) if extra.is_empty() => {
            let count = if mode == "verify" { 4 } else { DESKTOPS.len() };
            verify(folder, &digest(Path::new(binary))?, &DESKTOPS[..count])?;
            println!("Partial native check. {count} desktop reports match this binary.");
            Ok(())
        }
        Some(action @ ("start" | "check")) => collect(action, folder, Path::new(binary), extra),
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    match cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
