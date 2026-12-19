use super::*;
#[path = "energy.rs"]
mod energy;

pub(super) fn run(
    opts: &Options,
    bus: &gio::DBusConnection,
    address: &OsString,
    folder: &Path,
    runtime: &Path,
    runs: NonZeroU64,
) -> Result<()> {
    let log = runtime.join("frames.log");
    let mut command = Command::new(&opts.binary);
    command
        .arg(folder)
        .env("AT_SPI_BUS_ADDRESS", address)
        .env("ODYSSEY_FRAME_LOG", &log);
    let uri = gio::File::for_path(folder).uri();
    let expected = count_label(opts.files);
    let digest =
        glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &fs::read(&opts.binary)?)
            .ok_or("SHA256 unavailable")?;
    let mut launch = || -> Result<()> {
        fs::write(&log, [])?;
        let started = glib::monotonic_time();
        let mut app = Process::start(&mut command)?;
        let count = lookup(&mut app, bus, LABEL, &expected)?;
        first_frame_ms(&mut app, &log, &uri, started)?;
        close_window(bus, app.0.id(), &count.0)?;
        wait_for_exit(&mut app, Duration::from_secs(10))
    };
    let mut meter = opts.energy.then(energy::Meter::start).transpose()?;
    for i in 1..=runs.get() {
        launch().map_err(|e| format!("launch {i}/{runs}: {e}"))?;
        if let Some(meter) = &mut meter {
            meter.sample()?;
        }
        if i % 100 == 0 {
            eprintln!("{i}/{runs} clean exits");
        }
    }
    let mut report = serde_json::json!({"clean_launches":runs.get(),"visible_files":opts.files,"binary_sha256":digest.as_str()});
    if let Some(meter) = meter {
        report["battery"] = meter.finish(runs)?;
    }
    println!("{report}");
    Ok(())
}

// A NON_UNIQUE GTK application exports window actions on a different
// connection from AT-SPI. Only address the child we just started.
fn close_window(bus: &gio::DBusConnection, pid: u32, accessibility: &str) -> Result<()> {
    const DBUS: &str = "org.freedesktop.DBus";
    let broker = (DBUS.into(), "/org/freedesktop/DBus".try_into()?);
    let (names,) = call(bus, &broker, DBUS, "ListNames", None)?
        .get::<(Vec<String>,)>()
        .ok_or("invalid bus name list")?;
    for name in names {
        if !name.starts_with(':') || name == accessibility {
            continue;
        }
        let owner = call(
            bus,
            &broker,
            DBUS,
            "GetConnectionUnixProcessID",
            Some(&(name.as_str(),).to_variant()),
        )?;
        if owner.get::<(u32,)>() != Some((pid,)) {
            continue;
        }
        let window = (name, "/io/github/kochi_labs/Odyssey/window/1".try_into()?);
        let args = (
            "close-tab",
            Vec::<glib::Variant>::new(),
            HashMap::<String, glib::Variant>::new(),
        )
            .to_variant();
        call(bus, &window, "org.gtk.Actions", "Activate", Some(&args))?;
        return Ok(());
    }
    Err(format!("missing window action connection for PID {pid}").into())
}

fn wait_for_exit(app: &mut Process, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    loop {
        if let Some(status) = app.0.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(format!("abnormal exit: {status}").into())
            };
        }
        if start.elapsed() >= timeout {
            return Err("timed out closing window".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn abnormal_or_hung_exit_fails_the_series() {
        let mut failed = Process::start(&mut Command::new("false")).unwrap();
        assert!(
            wait_for_exit(&mut failed, Duration::from_secs(2))
                .unwrap_err()
                .to_string()
                .contains("abnormal exit")
        );
        let mut hung = Process::start(Command::new("sleep").arg("30")).unwrap();
        assert!(
            wait_for_exit(&mut hung, Duration::ZERO)
                .unwrap_err()
                .to_string()
                .contains("timed out")
        );
    }
}
