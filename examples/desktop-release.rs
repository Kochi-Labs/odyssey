//! Collect native desktop checks in disposable logins. Verification runs headlessly.
use gtk::{gio, glib, prelude::*};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::Path,
    process::{Command, ExitCode},
};

#[cfg(test)]
#[path = "desktop-release/tests.rs"]
mod tests;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Desktop = (&'static str, &'static str, &'static str);
const USAGE: &str = "Usage: desktop-release start|check|verify REPORTS BINARY";
const APP: &str = "io.github.kochi_labs.Odyssey";
const HANDLER: &str = "io.github.kochi_labs.Odyssey.desktop";
const MANAGER: &str = "org.freedesktop.FileManager1";
const DBUS: &str = "org.freedesktop.DBus";
const DESKTOPS: [Desktop; 4] = [
    ("KDE", "plasmashell", "dolphin"),
    ("GNOME", "gnome-shell", "nautilus"),
    ("XFCE", "xfce4-session", "thunar"),
    ("CINNAMON", "cinnamon", "nemo"),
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

fn check_names() -> [&'static str; CHECKS.len()] {
    CHECKS.map(|(key, _)| key)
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

fn read_json(path: &Path) -> Result<Value> {
    if !path.symlink_metadata()?.is_file() {
        return Err(format!("Expected a regular file at {}", path.display()).into());
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn verify(folder: &Path, build: &str) -> Result<()> {
    let mut failures = vec![];
    for (name, ..) in DESKTOPS {
        let path = folder.join(format!("{name}.json"));
        let data = match read_json(&path) {
            Ok(data) => data,
            Err(err) => {
                failures.push(format!("Missing or unreadable results for {name} ({err})"));
                continue;
            }
        };
        if data["desktop"] != name
            || data["binary"] != build
            || data["passed"] != json!(check_names())
            || !matches!(data["session"].as_str(), Some("wayland" | "x11"))
            || data["completed"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
        {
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
        .filter(|s| !s.is_empty() && *s != HANDLER)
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

fn check_activation(bus: &gio::DBusConnection, build: &str, peer: &str) -> Result<()> {
    let root = tempfile::Builder::new().prefix("Odyssey # ").tempdir()?;
    let path = root.path().canonicalize()?;
    let sample = path.join("Quarter Notes 旧 #1.txt");
    fs::write(&sample, "Odyssey desktop test")?;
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
    let status = Command::new("timeout")
        .args(["15", "xdg-open"])
        .arg(path)
        .status()?;
    if !status.success() {
        return Err(format!("xdg-open failed ({status})").into());
    }
    run("gdbus", &["wait", "--session", "--timeout", "10", APP])?;
    owner(bus, APP, build)?;
    for (key, step) in CHECKS {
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

fn collect(step: &str, folder: &Path, build: &str) -> Result<()> {
    let (name, shell, peer) = desktop(&env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())?;
    if glib::find_program_in_path(peer).is_none() {
        return Err(format!("Missing native file manager {peer}").into());
    }
    let protocol = env::var("XDG_SESSION_TYPE").unwrap_or_default();
    if !matches!(protocol.as_str(), "wayland" | "x11") {
        return Err("No graphical session found.".into());
    }
    let uid = gio::Credentials::new().unix_user()?.to_string();
    let pid = run("pgrep", &["-u", &uid, "-xo", shell])?;
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    // Keep the existing pending-file format, including the printed GVariant tuple.
    let id = bus_query(&bus, "GetId", None)?.print(true).to_string();
    let pending = folder.join(format!("{name}.pending"));
    let report = folder.join(format!("{name}.json"));
    if report.try_exists()? {
        return Err("Use a fresh results directory for a new run.".into());
    }
    if step == "start" {
        let previous = default_handler()?;
        if previous.is_empty() || previous == HANDLER {
            return Err("Start with the stock folder handler.".into());
        }
        fs::create_dir_all(folder)?;
        write_new(
            &pending,
            &json!({"binary":build,"previous":previous,"shell":pid,"bus":id}),
        )?;
        println!("Enable Odyssey for folders and Show in Folder. On Xfce select its helper too.");
        println!("Sign out, sign in, then run the check step before opening a file manager.");
        return Ok(());
    }
    let state = read_json(&pending)?;
    let previous = prior_handler(&state, build, &pid, &id)?;
    if default_handler()? != HANDLER {
        return Err("Odyssey is not the effective folder handler.".into());
    }
    check_activation(&bus, build, peer)?;
    if default_handler()? != previous {
        return Err("Folder handler did not return to the original.".into());
    }
    let completed = glib::DateTime::now_utc()?.format_iso8601()?;
    write_new(
        &report,
        &json!({
            "binary": build, "desktop": name, "session": protocol,
            "passed": check_names(), "completed": completed.as_str(),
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
    let [step, folder, binary] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let folder = Path::new(folder);
    match step.to_str() {
        Some("verify") => {
            verify(folder, &digest(Path::new(binary))?)?;
            println!("All four desktop reports match this binary.");
            Ok(())
        }
        Some(action @ ("start" | "check")) => collect(action, folder, &digest(Path::new(binary))?),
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
