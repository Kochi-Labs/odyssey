use super::*;

const NAME: &str = "org.freedesktop.FileManager1";
const HEADER: &str = "# Managed by Odyssey desktop integration\n[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec=\"";
const SUFFIX: &str = "\" --file-manager1-service\n";

pub(super) fn service_path(data: &Path) -> PathBuf {
    data.join("dbus-1/services/org.freedesktop.FileManager1.service")
}

pub(super) fn service_contents(exe: &Path) -> io::Result<String> {
    // Avoid pinning build directories and reject paths that would need
    // escaping through both D-Bus key file parsing and command-line parsing.
    let exe = exe
        .to_str()
        .filter(|s| {
            exe.is_absolute()
                && exe.ends_with("bin/odyssey")
                && !s.contains(['"', '\\', '$', '`'])
                && !s.contains(char::is_control)
        })
        .ok_or_else(|| {
            io::Error::other("Launch an installed copy of Odyssey from a bin directory.")
        })?;
    Ok(format!("{HEADER}{exe}{SUFFIX}"))
}

pub(super) fn managed(data: &Path) -> io::Result<bool> {
    Ok(read(&service_path(data))?
        .as_deref()
        .and_then(|body| body.strip_prefix(HEADER)?.strip_suffix(SUFFIX))
        .is_some_and(|exe| service_contents(Path::new(exe)).is_ok()))
}

pub(super) fn disable_service(data: &Path) -> io::Result<()> {
    if managed(data)? {
        fs::remove_file(service_path(data))?;
    }
    Ok(())
}

pub(super) fn install_service(data: &Path, exe: &Path, active: bool) -> io::Result<()> {
    if active {
        return Err(io::Error::other(
            "Another process already handles FileManager1 requests. Quit it before enabling activation.",
        ));
    }
    let body = service_contents(exe)?;
    check_available(data)?;
    write(&service_path(data), None, &body)
}

pub(super) fn check_available(data: &Path) -> io::Result<()> {
    let path = service_path(data);
    let dir = path.parent().unwrap();
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    for item in entries {
        let candidate = item?.path();
        if candidate.extension().is_none_or(|s| s != "service") {
            continue;
        }
        // Session service filenames can differ from the D-Bus name.
        let file = glib::KeyFile::new();
        if candidate == path
            || (file
                .load_from_file(&candidate, glib::KeyFileFlags::NONE)
                .is_ok()
                && file
                    .string("D-BUS Service", "Name")
                    .is_ok_and(|n| n == NAME))
        {
            return Err(io::Error::other(
                "A user FileManager1 service is already installed. Its settings were kept.",
            ));
        }
    }
    Ok(())
}

pub(super) fn active() -> io::Result<bool> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(io::Error::other)?;
    let reply = bus
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(NAME,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            1500,
            gio::Cancellable::NONE,
        )
        .map_err(io::Error::other)?;
    Ok(reply.child_get::<bool>(0))
}
