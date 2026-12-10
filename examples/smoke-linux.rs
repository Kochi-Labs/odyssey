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
const HELP: &str = "Usage: smoke-linux [--files N] BINARY\n\nVerify the Odyssey GUI on a private Linux desktop and print process measurements as JSON.\n\n  BINARY      Built Odyssey executable\n  --files N   Number of visible empty files (default 1000, minimum 2)\n  -h, --help  Show this help";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const DISPLAY: &str = "odyssey-headless";

struct Options {
    binary: PathBuf,
    files: usize,
    session: bool,
}

fn options() -> Result<Option<Options>> {
    let mut args = env::args_os().skip(1);
    let mut binary = None;
    let mut files = 1000;
    let mut session = false;
    let parse_files = |value: &str| -> Result<usize> {
        let count = value
            .parse::<usize>()
            .map_err(|_| "--files requires an integer")?;
        if !(2..usize::MAX).contains(&count) {
            return Err("--files must be at least 2 and leave room for the hidden file".into());
        }
        Ok(count)
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--session") => session = true,
            Some("--files") => {
                let value = args.next().ok_or("--files requires an integer")?;
                files = parse_files(value.to_str().ok_or("invalid file count")?)?;
            }
            Some(s) if s.starts_with("--files=") => files = parse_files(&s[8..])?,
            Some(s) if s.starts_with('-') => return Err(format!("unknown option {s}").into()),
            _ if binary.is_none() => binary = Some(PathBuf::from(arg)),
            _ => return Err("expected one Odyssey binary".into()),
        }
    }
    Ok(Some(Options {
        binary: binary.ok_or("missing Odyssey binary")?,
        files,
        session,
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
        if current_role == role {
            let (property,) = call(
                bus,
                &node,
                "org.freedesktop.DBus.Properties",
                "Get",
                Some(&(ACCESSIBLE, "Name").to_variant()),
            )?
            .get::<(glib::Variant,)>()
            .ok_or("unexpected AT-SPI property reply")?;
            if property.str() == Some(name) {
                return Ok(Some(node));
            }
        }
        // The toolbar and count are outside the virtualized file list.
        if current_role != LIST {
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

fn click(app: &mut Process, bus: &gio::DBusConnection, role: u32, name: &str) -> Result<()> {
    let node = lookup(app, bus, role, name)?;
    let response = call(
        bus,
        &node,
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

fn measure(
    opts: &Options,
    bus: &gio::DBusConnection,
    address: &OsString,
    folder: &Path,
) -> Result<()> {
    let started = Instant::now();
    let mut app = Process::start(
        Command::new(&opts.binary)
            .arg(folder)
            .env("AT_SPI_BUS_ADDRESS", address),
    )?;
    lookup(&mut app, bus, LABEL, &format!("{} items", opts.files))?;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
    thread::sleep(Duration::from_secs(1));
    let pid = app.0.id();
    let before = cpu_ticks(pid)?;
    let idle_start = Instant::now();
    thread::sleep(Duration::from_secs(3));
    let idle_s = idle_start.elapsed().as_secs_f64();
    let ticks = cpu_ticks(pid)? - before;
    let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
    let resident_kib = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|s| s.split_whitespace().next())
        .ok_or("missing VmRSS")?
        .parse::<f64>()?;

    click(&mut app, bus, TOGGLE_BUTTON, "Show hidden")?;
    lookup(&mut app, bus, LABEL, &format!("{} items", opts.files + 1))?;
    click(&mut app, bus, BUTTON, "Up")?;
    lookup(
        &mut app,
        bus,
        LABEL,
        &gio::File::for_path(folder.parent().ok_or("missing parent")?).parse_name(),
    )?;
    lookup(&mut app, bus, LABEL, "1 item")?;

    let clock = Command::new("getconf").arg("CLK_TCK").output()?;
    if !clock.status.success() {
        return Err("getconf CLK_TCK failed".into());
    }
    let hz: u64 = std::str::from_utf8(&clock.stdout)?.trim().parse()?;
    let idle_cpu = 100. * ticks as f64 / hz as f64 / idle_s;
    let resident_mib = resident_kib / 1024.;
    let digest =
        glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &fs::read(&opts.binary)?)
            .ok_or("SHA256 unavailable")?;
    let files = opts.files;
    println!(
        r#"{{
  "binary_sha256": "{digest}",
  "visible_files": {files},
  "launch_to_observed_count_ms": {elapsed_ms:.1},
  "resident_mib": {resident_mib:.2},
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
    let result = Command::new("dbus-run-session")
        .arg("--")
        .arg(env::current_exe()?)
        .arg("--session")
        .arg(&binary)
        .arg("--files")
        .arg(opts.files.to_string())
        .env_remove("DISPLAY")
        .env_remove("AT_SPI_BUS_ADDRESS")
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
