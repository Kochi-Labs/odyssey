//! Exercise a release build on a private Wayland desktop and sample its Linux process counters.
use gtk::{gio, glib, prelude::*};
use std::{
    collections::VecDeque,
    env,
    error::Error,
    ffi::OsString,
    fs,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const HELP: &str = "Usage: smoke-linux [--files N] [--dolphin] BINARY\n\nObserve the completed file count on a private Linux desktop and print main-process measurements as JSON.\n\n  BINARY      Path to the Odyssey or Dolphin executable\n  --dolphin   Measure KDE Dolphin (skip Odyssey navigation checks)\n  --files N   Number of visible empty files (default 1000, plus one hidden file)\n  -h, --help  Show this help";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const DISPLAY: &str = "odyssey-headless";

struct Options {
    binary: PathBuf,
    files: usize,
    session: bool,
    dolphin: bool,
}

fn options() -> Result<Option<Options>> {
    let mut args = env::args_os().skip(1);
    let mut binary = None;
    let mut files = 1000;
    let mut session = false;
    let mut dolphin = false;
    let parse_files = |value: &str| -> Result<usize> {
        let count = value
            .parse::<usize>()
            .map_err(|_| "--files requires an integer")?;
        if count == usize::MAX {
            return Err("--files must leave room for the hidden file".into());
        }
        Ok(count)
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--session") => session = true,
            Some("--dolphin") => dolphin = true,
            Some("--files") => {
                let value = args.next().ok_or("--files requires an integer")?;
                files = parse_files(value.to_str().ok_or("invalid file count")?)?;
            }
            Some(s) if s.starts_with("--files=") => files = parse_files(&s[8..])?,
            Some(s) if s.starts_with('-') => return Err(format!("unknown option {s}").into()),
            _ if binary.is_none() => binary = Some(PathBuf::from(arg)),
            _ => return Err("expected one executable".into()),
        }
    }
    Ok(Some(Options {
        binary: binary.ok_or("missing executable")?,
        files,
        session,
        dolphin,
    }))
}

// Private compositor, registry and app processes are always reaped, including on a failed check.
struct Process(Child);
impl Process {
    fn start(command: &mut Command) -> Result<Self> {
        let program = command.get_program().to_owned();
        let child = command
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", program.display()))?;
        Ok(Self(child))
    }

    fn wait_for<T>(
        &mut self,
        description: &str,
        mut probe: impl FnMut() -> Result<Option<T>>,
    ) -> Result<T> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(15) {
            if let Some(status) = self.0.try_wait()? {
                return Err(
                    format!("process exited ({status}) while waiting for {description}").into(),
                );
            }
            if let Some(value) = probe()? {
                return Ok(value);
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err(format!("timed out waiting for {description}").into())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// Numeric roles are stable in the AT-SPI protocol across translated and renamed role labels.
const LABEL: u32 = 29;
const LIST: u32 = 31;
const MENU: u32 = 33;
const MENU_BAR: u32 = 34;
const POPUP_MENU: u32 = 41;
const TABLE: u32 = 55;
const TREE: u32 = 65;
const TREE_TABLE: u32 = 66;
const BUTTON: u32 = 43;
const TOGGLE_BUTTON: u32 = 62;

type Accessible = (String, glib::variant::ObjectPath);

fn call(
    bus: &gio::DBusConnection,
    node: &Accessible,
    interface: &str,
    method: &str,
    args: Option<&glib::Variant>,
) -> Result<glib::Variant> {
    Ok(bus.call_sync(
        Some(&node.0),
        node.1.as_str(),
        interface,
        method,
        args,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        2000,
        gio::Cancellable::NONE,
    )?)
}

fn has_name(bus: &gio::DBusConnection, node: &Accessible, name: &str) -> Result<bool> {
    let (property,) = call(
        bus,
        node,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&(ACCESSIBLE, "Name").to_variant()),
    )?
    .get::<(glib::Variant,)>()
    .ok_or("unexpected AT-SPI property reply")?;
    Ok(property.str() == Some(name))
}

fn find_control(bus: &gio::DBusConnection, role: u32, name: &str) -> Result<Option<Accessible>> {
    let root = (
        REGISTRY.to_owned(),
        "/org/a11y/atspi/accessible/root".try_into()?,
    );
    let mut queue = VecDeque::from([root]);
    while let Some(node) = queue.pop_front() {
        let (current_role,) = call(bus, &node, ACCESSIBLE, "GetRole", None)?
            .get::<(u32,)>()
            .ok_or("unexpected AT-SPI role reply")?;
        if current_role == role && has_name(bus, &node, name)? {
            return Ok(Some(node));
        }
        // The count and toolbar controls are outside the item views and menus in both apps.
        if !matches!(
            current_role,
            LIST | TABLE | TREE | TREE_TABLE | MENU | MENU_BAR | POPUP_MENU
        ) {
            let (children,) = call(bus, &node, ACCESSIBLE, "GetChildren", None)?
                .get::<(Vec<Accessible>,)>()
                .ok_or("unexpected AT-SPI children reply")?;
            queue.extend(children);
        }
    }
    Ok(None)
}

fn lookup(
    app: &mut Process,
    bus: &gio::DBusConnection,
    role: u32,
    name: &str,
) -> Result<Accessible> {
    app.wait_for(name, || find_control(bus, role, name))
}

fn click(bus: &gio::DBusConnection, node: &Accessible, name: &str) -> Result<()> {
    let response = call(
        bus,
        node,
        "org.a11y.atspi.Action",
        "DoAction",
        Some(&(0_i32,).to_variant()),
    )?;
    if response.get::<(bool,)>() != Some((true,)) {
        return Err(format!("could not activate {name}").into());
    }
    Ok(())
}

fn cpu_ticks(pid: u32) -> Result<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // Linux stat fields 14 and 15 follow the parenthesized command name (field 2).
    let mut fields = stat
        .rsplit_once(')')
        .ok_or("invalid process stat")?
        .1
        .split_whitespace();
    let user = fields.nth(11).ok_or("missing user ticks")?.parse::<u64>()?;
    Ok(user
        + fields
            .next()
            .ok_or("missing system ticks")?
            .parse::<u64>()?)
}

fn memory_mib(status: &str, field: &str) -> Result<f64> {
    let kib = status
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|s| s.split_whitespace().next())
        .ok_or_else(|| format!("missing {field} in process status"))?
        .parse::<f64>()?;
    Ok(kib / 1024.)
}

fn count_label(visible: usize) -> String {
    // Even the zero-visible-files fixture contains one hidden file.
    match visible {
        0 => "Only hidden items".into(),
        1 => "1 item".into(),
        n => format!("{n} items"),
    }
}

fn odyssey_actions(
    app: &mut Process,
    bus: &gio::DBusConnection,
    count: &Accessible,
    folder: &Path,
    files: usize,
) -> Result<(f64, f64)> {
    // Reuse the count and location labels so control discovery is outside the action timers.
    let hidden = lookup(app, bus, TOGGLE_BUTTON, "Show hidden")?;
    let up = lookup(app, bus, BUTTON, "Up")?;
    let location = lookup(app, bus, LABEL, &gio::File::for_path(folder).parse_name())?;
    let parent = gio::File::for_path(folder.parent().ok_or("missing parent")?).parse_name();
    let revealed = count_label(files + 1);
    let action_start = Instant::now();
    click(bus, &hidden, "Show hidden")?;
    app.wait_for(&revealed, || {
        Ok(has_name(bus, count, &revealed)?.then_some(()))
    })?;
    let show_hidden_ms = action_start.elapsed().as_secs_f64() * 1000.;

    let action_start = Instant::now();
    click(bus, &up, "Up")?;
    app.wait_for("parent path and item count", || {
        Ok((has_name(bus, &location, &parent)? && has_name(bus, count, "1 item")?).then_some(()))
    })?;
    let up_ms = action_start.elapsed().as_secs_f64() * 1000.;

    Ok((show_hidden_ms, up_ms))
}

fn measure(
    opts: &Options,
    bus: &gio::DBusConnection,
    address: &OsString,
    folder: &Path,
) -> Result<()> {
    let mut command = Command::new(&opts.binary);
    let count_text = if opts.dolphin {
        command
            .arg("--new-window")
            .env("QT_QPA_PLATFORM", "wayland")
            .env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1");
        match opts.files {
            0 => "0 folders, 0 files".into(),
            1 => "1 file (0 B)".into(),
            n => format!("{n} files (0 B)"),
        }
    } else {
        count_label(opts.files)
    };
    command.arg(folder).env("AT_SPI_BUS_ADDRESS", address);
    let started = Instant::now();
    let mut app = Process::start(&mut command)?;
    let count = lookup(&mut app, bus, LABEL, &count_text)?;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
    let pid = app.0.id();
    let launch_ticks = cpu_ticks(pid)?;
    thread::sleep(Duration::from_secs(1));
    let before = cpu_ticks(pid)?;
    let idle_start = Instant::now();
    thread::sleep(Duration::from_secs(3));
    let idle_s = idle_start.elapsed().as_secs_f64();
    let ticks = cpu_ticks(pid)? - before;
    let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
    let resident_mib = memory_mib(&status, "VmRSS:")?;
    let peak_resident_mib = memory_mib(&status, "VmHWM:")?;

    let actions = if opts.dolphin {
        None
    } else {
        Some(odyssey_actions(&mut app, bus, &count, folder, opts.files)?)
    };
    let action_value =
        |ms: Option<f64>| ms.map_or_else(|| "null".to_owned(), |ms| format!("{ms:.1}"));
    let show_hidden_ms = action_value(actions.map(|(ms, _)| ms));
    let up_ms = action_value(actions.map(|(_, ms)| ms));

    let clock = Command::new("getconf").arg("CLK_TCK").output()?;
    if !clock.status.success() {
        return Err("getconf CLK_TCK failed".into());
    }
    let hz: u64 = std::str::from_utf8(&clock.stdout)?.trim().parse()?;
    let idle_cpu = 100. * ticks as f64 / hz as f64 / idle_s;
    let launch_cpu_ms = 1000. * launch_ticks as f64 / hz as f64;
    let digest =
        glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &fs::read(&opts.binary)?)
            .ok_or("SHA256 unavailable")?;
    let files = opts.files;
    let app_name = if opts.dolphin { "Dolphin" } else { "Odyssey" };
    println!(
        r#"{{
  "application": "{app_name}",
  "observed_count_label": "{count_text}",
  "binary_sha256": "{digest}",
  "visible_files": {files},
  "launch_to_observed_count_ms": {elapsed_ms:.1},
  "launch_cpu_ticks": {launch_ticks},
  "launch_cpu_ms": {launch_cpu_ms:.1},
  "resident_mib": {resident_mib:.2},
  "peak_resident_mib": {peak_resident_mib:.2},
  "show_hidden_to_observed_count_ms": {show_hidden_ms},
  "up_to_observed_parent_ms": {up_ms},
  "idle_cpu_ticks": {ticks},
  "ticks_per_second": {hz},
  "idle_window_s": {idle_s:.3},
  "idle_cpu_percent_one_core": {idle_cpu:.2}
}}"#
    );
    Ok(())
}

fn session(opts: &Options) -> Result<()> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
    let address = env::var_os("DBUS_SESSION_BUS_ADDRESS").ok_or("missing session bus")?;
    let folder = runtime.join("fixture/listing");
    fs::create_dir(runtime.join("fixture"))?;
    fs::create_dir(&folder)?;
    for i in 0..opts.files {
        fs::File::create_new(folder.join(format!("entry-{i:06}")))?;
    }
    fs::File::create_new(folder.join(".hidden"))?;

    let mut compositor = Process::start(
        Command::new("kwin_wayland")
            .args([
                "--virtual",
                "--no-lockscreen",
                "--no-global-shortcuts",
                "--no-kactivities",
                "--socket",
                DISPLAY,
            ])
            .env("AT_SPI_BUS_ADDRESS", &address),
    )?;
    let socket = runtime.join(DISPLAY);
    compositor.wait_for("private Wayland socket", || {
        Ok(fs::metadata(&socket)
            .is_ok_and(|m| m.file_type().is_socket())
            .then_some(()))
    })?;
    let registry_bin = glib::find_program_in_path("at-spi2-registryd")
        .or_else(|| {
            [
                "/usr/libexec/at-spi2-registryd",
                "/usr/lib/at-spi2-core/at-spi2-registryd",
            ]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
        })
        .ok_or("at-spi2-registryd executable required")?;
    let mut registry =
        Process::start(Command::new(registry_bin).env("AT_SPI_BUS_ADDRESS", &address))?;
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let broker = (
        "org.freedesktop.DBus".into(),
        "/org/freedesktop/DBus".try_into()?,
    );
    registry.wait_for("private AT-SPI registry", || {
        let reply = call(
            &bus,
            &broker,
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(REGISTRY,).to_variant()),
        )?;
        Ok((reply.get::<(bool,)>() == Some((true,))).then_some(()))
    })?;
    measure(opts, &bus, &address, &folder)
}

fn isolate(opts: &Options) -> Result<()> {
    let binary = opts.binary.canonicalize()?;
    let tmp = glib::mkdtemp(env::temp_dir().join("odyssey-smoke-XXXXXX"))
        .ok_or("cannot create private runtime directory")?;
    let home_dir = tmp.join("home");
    fs::create_dir(&home_dir)?;
    let result = Command::new("dbus-run-session")
        .arg("--")
        .arg(env::current_exe()?)
        .arg("--session")
        .args(opts.dolphin.then_some("--dolphin"))
        .arg(&binary)
        .arg("--files")
        .arg(opts.files.to_string())
        .env_remove("DISPLAY")
        .env_remove("AT_SPI_BUS_ADDRESS")
        .env_remove("LANGUAGE")
        .env("HOME", &home_dir)
        .env("XDG_STATE_HOME", tmp.join("state"))
        .env("XDG_CONFIG_DIRS", "/etc/xdg")
        .env("XDG_DATA_DIRS", "/usr/local/share:/usr/share")
        .env("XDG_RUNTIME_DIR", &tmp)
        .env("XDG_CONFIG_HOME", &tmp)
        .env("XDG_CACHE_HOME", &tmp)
        .env("XDG_DATA_HOME", &tmp)
        .envs([
            ("XDG_CURRENT_DESKTOP", "OdysseyTest"),
            ("GDK_BACKEND", "wayland"),
            ("WAYLAND_DISPLAY", DISPLAY),
            ("QT_QPA_PLATFORM", "offscreen"),
            ("GTK_A11Y", "atspi"),
            ("GTK_THEME", "Adwaita"),
            ("GDK_DEBUG", "no-portals"),
            ("QT_NO_XDG_DESKTOP_PORTAL", "1"),
            ("GSK_RENDERER", "cairo"),
            ("GIO_USE_VFS", "local"),
            ("GSETTINGS_BACKEND", "memory"),
            ("LC_ALL", "C"),
        ])
        .status();
    fs::remove_dir_all(&tmp)?;
    let status = result?;
    if !status.success() {
        return Err(format!("private session exited with {status}").into());
    }
    Ok(())
}

fn main() -> ExitCode {
    let opts = match options() {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}\n{HELP}");
            return ExitCode::from(2);
        }
    };
    match if opts.session {
        session(&opts)
    } else {
        isolate(&opts)
    } {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("smoke-linux: {e}");
            ExitCode::FAILURE
        }
    }
}
