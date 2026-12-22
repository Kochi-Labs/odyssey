//! One private desktop, one generated folder and a fresh process per sample.
use super::*;
use serde_json::{Value, json};

#[path = "../support/power.rs"]
mod supply;

const MANAGERS: [&str; 5] = ["odyssey", "dolphin", "nautilus", "thunar", "nemo"];
const STATUS_BAR: u32 = 54;

fn count_probe(result: Result<Option<Accessible>>) -> Result<Option<Accessible>> {
    // GTK3 can block its accessibility bus during a large model update.
    // Retry inside the existing launch deadline, without restarting the clock.
    match result {
        Err(error)
            if error
                .downcast_ref::<glib::Error>()
                .is_some_and(|e| e.matches(gio::IOErrorEnum::TimedOut)) =>
        {
            Ok(None)
        }
        other => other,
    }
}

fn rotated(round: usize) -> [&'static str; 5] {
    let mut order = MANAGERS;
    order.rotate_left(round % MANAGERS.len());
    order
}

fn thunar_count(text: &str, files: usize) -> bool {
    text.split_once(" files:")
        .is_some_and(|(n, _)| n.parse::<usize>() == Ok(files))
}

fn observe(
    app: &mut Process,
    bus: &gio::DBusConnection,
    name: &str,
    files: usize,
) -> Result<Accessible> {
    match name {
        "odyssey" => lookup(app, bus, LABEL, &count_label(files)),
        "dolphin" => lookup(app, bus, LABEL, &format!("{files} files (0 B)")),
        "nautilus" => nautilus_count(app, bus, files),
        "thunar" | "nemo" => app.wait_for("complete file count", || {
            count_probe(find_node_skipping_icons(
                bus,
                registry_root()?,
                true,
                |role, node| match (name, role) {
                    ("thunar", STATUS_BAR) => Ok(property(bus, node, ACCESSIBLE, "Name")?
                        .str()
                        .is_some_and(|s| thunar_count(s, files))),
                    ("nemo", ICON_PANEL) => Ok(has_name(bus, node, "Icon View")?
                        && property(bus, node, ACCESSIBLE, "ChildCount")?.get::<i32>()
                            == Some(files as i32)),
                    _ => Ok(false),
                },
            ))
        }),
        _ => Err("unknown manager".into()),
    }
}

fn verify_owner(bus: &gio::DBusConnection, node: &Accessible, pid: u32) -> Result<()> {
    let broker = (
        "org.freedesktop.DBus".into(),
        "/org/freedesktop/DBus".try_into()?,
    );
    let reply = call(
        bus,
        &broker,
        "org.freedesktop.DBus",
        "GetConnectionUnixProcessID",
        Some(&(node.0.as_str(),).to_variant()),
    )?;
    if reply.get::<(u32,)>() != Some((pid,)) {
        return Err("count belongs to another process".into());
    }
    Ok(())
}

struct Desktop<'a> {
    bus: &'a gio::DBusConnection,
    address: &'a OsString,
    folder: &'a Path,
    files: usize,
    hz: u64,
    odyssey: &'a Path,
}

impl Desktop<'_> {
    fn launch(&self, name: &str, log: &Path) -> Result<Value> {
        let binary = if name == "odyssey" {
            self.odyssey.to_owned()
        } else {
            glib::find_program_in_path(name).ok_or("missing application on PATH")?
        };
        let mut command = Command::new(&binary);
        command
            .env("AT_SPI_BUS_ADDRESS", self.address)
            .env_remove("ODYSSEY_FRAME_LOG");
        match name {
            "odyssey" => {
                fs::File::create_new(log)?;
                command.env("ODYSSEY_FRAME_LOG", log);
            }
            "dolphin" => {
                command
                    .arg("--new-window")
                    .env("QT_QPA_PLATFORM", "wayland")
                    .env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1");
            }
            "nautilus" => {
                command.arg("--new-window");
            }
            _ => {}
        }
        command.arg(self.folder);
        let before = helpers::snapshot(self.bus)?;
        let start = glib::monotonic_time();
        let mut app = Process::start(&mut command)?;
        let count = observe(&mut app, self.bus, name, self.files)?;
        let elapsed = (glib::monotonic_time() - start) as f64 / 1000.;
        let pid = app.0.id();
        let launch = cpu_ticks(pid)?;
        verify_owner(self.bus, &count, pid)?;
        thread::sleep(Duration::from_secs(1));
        let idle = cpu_ticks(pid)?;
        thread::sleep(Duration::from_secs(3));
        let settled = cpu_ticks(pid)?;
        let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
        let after = helpers::snapshot(self.bus)?;
        let frame = if name == "odyssey" {
            Some(first_frame_ms(
                &mut app,
                log,
                &gio::File::for_path(self.folder).uri(),
                start,
            )?)
        } else {
            None
        };
        if app.0.try_wait()?.is_some() {
            return Err("process exited before settled sample".into());
        }
        let ms = |ticks: u64| ticks as f64 * 1000. / self.hz as f64;
        Ok(json!({
            "launch_to_observed_count_ms":elapsed,
            "launch_to_first_populated_frame_ms":frame,
            "launch_cpu_ms":ms(launch), "settled_cpu_ms":ms(settled),
            "idle_cpu_ticks":settled-idle,
            "resident_mib":memory_mib(&status,"VmRSS:")?,
            "peak_resident_mib":memory_mib(&status,"VmHWM:")?,
            "session":helpers::report(&before,&after,pid,self.hz),
        }))
    }
}

pub(super) fn run(
    opts: &Options,
    bus: &gio::DBusConnection,
    address: &OsString,
    folder: &Path,
    runtime: &Path,
) -> Result<()> {
    let ticks = Command::new("getconf").arg("CLK_TCK").output()?;
    let hz = std::str::from_utf8(&ticks.stdout)?.trim().parse::<u64>()?;
    if !ticks.status.success() || hz == 0 {
        return Err("invalid clock frequency".into());
    }
    let desktop = Desktop {
        bus,
        address,
        folder,
        files: opts.files,
        hz,
        odyssey: &opts.binary,
    };
    let mut failed = false;
    let profile = supply::power()?;
    // Round zero warms each application and is retained separately.
    for round in 0..=10 {
        for (position, name) in rotated(round).into_iter().enumerate() {
            let start = supply::power()?;
            let log = runtime.join(format!("frames-{round}.log"));
            let mut row = match desktop.launch(name, &log) {
                Ok(v) => v,
                Err(e) => {
                    failed = true;
                    eprintln!("{name} round {round}: {e}");
                    json!({"failed":true})
                }
            };
            let end = supply::power()?;
            if start != profile || end != profile {
                failed = true;
                row["power_changed"] = true.into();
            }
            row["start"] = json!(start);
            row["end"] = json!(end);
            row["application"] = name.into();
            row["visible_files"] = opts.files.into();
            row["round"] = round.into();
            row["position"] = position.into();
            println!("{row}");
        }
    }
    if failed {
        return Err("incomplete comparison, inspect failed samples".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_app_gets_each_position_twice() {
        for name in MANAGERS {
            for pos in 0..5 {
                assert_eq!(
                    (1..=10)
                        .filter(|&round| rotated(round)[pos] == name)
                        .count(),
                    2
                );
            }
        }
    }

    #[test]
    fn retry_only_a_timed_out_bus_probe() {
        let error = |kind| Err(glib::Error::new(kind, "probe").into());
        assert!(
            count_probe(error(gio::IOErrorEnum::TimedOut))
                .unwrap()
                .is_none()
        );
        assert!(count_probe(error(gio::IOErrorEnum::PermissionDenied)).is_err());
    }

    #[test]
    fn status_requires_exact_file_count() {
        assert!(thunar_count(
            "1000 files: 0 bytes  |  Free space: 500 GiB",
            1000
        ));
        assert!(!thunar_count("11000 files: 0 bytes", 1000));
        assert!(!thunar_count("1000 files selected", 1000));
    }
}
