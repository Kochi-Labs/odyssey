//! Exercise a release build on a private Wayland desktop and sample its Linux process counters.
use gtk::{gio, glib, prelude::*};
use std::{
    collections::{HashMap, VecDeque},
    env,
    error::Error,
    ffi::OsString,
    fs,
    num::NonZeroU64,
    os::unix::fs::{FileTypeExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};

#[path = "smoke-linux/helpers.rs"]
mod helpers;
#[path = "smoke-linux/managers.rs"]
mod managers;
#[path = "smoke-linux/memory.rs"]
mod memory;
#[path = "smoke-linux/stress.rs"]
mod stress;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const HELP: &str = "Usage: smoke-linux [--files N] [--compare-managers] [--stress N [--energy]] [--ready-desktop] [--existing-folder PATH] [--dolphin | --nautilus] [--max-load-ms N] [--navigation | --navigation-stress] [--sorting] BINARY\n\nObserve the completed file count on a private Linux desktop and print main-process measurements as JSON.\n\n  BINARY      Path to the file manager executable\n  --dolphin   Measure KDE Dolphin (skip Odyssey navigation checks)\n  --nautilus  Measure GNOME Files (Nautilus, at least one visible file)\n  --files N   Number of visible empty files (default 1000, plus one hidden file)\n  --compare-managers  Run ten rotated rounds with Dolphin, Nautilus, Thunar and Nemo on PATH (1000 or 100000 files)\n  --energy  Measure battery discharge around a stress run (requires a single discharging battery and at least 60 s of launches)\n  --stress N  Require N fresh Odyssey launches, populated frames and clean exits on a ready desktop\n  --ready-desktop  Wait for a Wayland round trip before launching (requires wayland-info)\n  --existing-folder PATH  Measure an existing folder without creating files (Odyssey, requires --files N with the known nonzero visible count; navigation needs a disposable folder with one hidden entry and no siblings)\n  --max-load-ms N  Require launch to observed count in under N milliseconds\n  --navigation  Also measure first populated frames, in-window navigation and post-scroll memory (Odyssey, at least one visible file)\n  --navigation-stress  Extend navigation with 20 more measured parent and return cycles\n  --sorting  Measure Size, reversed Size and Modified through the first reordered row (Odyssey, at least three files)\n  -h, --help  Show this help";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const DISPLAY: &str = "odyssey-headless";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Application {
    Odyssey,
    Dolphin,
    Nautilus,
}

struct Options {
    binary: PathBuf,
    files: usize,
    existing_folder: Option<PathBuf>,
    energy: bool,
    stress: Option<NonZeroU64>,
    session: bool,
    compare: bool,
    ready_desktop: bool,
    application: Application,
    navigation: bool,
    navigation_stress: bool,
    sorting: bool,
    max_load_ms: Option<NonZeroU64>,
}

fn options() -> Result<Option<Options>> {
    let mut args = env::args_os().skip(1);
    let mut binary = None;
    let mut files = None;
    let mut existing_folder = None;
    let mut energy = false;
    let mut stress = None;
    let mut session = false;
    let mut compare = false;
    let mut ready_desktop = false;
    let mut application = Application::Odyssey;
    let mut navigation = false;
    let mut navigation_stress = false;
    let mut sorting = false;
    let mut max_load_ms = None;
    let parse_limit = |value: &str| {
        value
            .parse::<NonZeroU64>()
            .map_err(|_| "--max-load-ms requires a positive integer")
    };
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
            Some("--energy") => energy = true,
            Some("--stress") => {
                stress = Some(
                    args.next()
                        .and_then(|s| s.to_str()?.parse::<NonZeroU64>().ok())
                        .ok_or("--stress requires a positive integer")?,
                );
                ready_desktop = true;
            }
            Some("--session") => session = true,
            Some("--compare-managers") => {
                compare = true;
                ready_desktop = true;
            }
            Some("--ready-desktop") => ready_desktop = true,
            Some("--dolphin" | "--nautilus") => {
                let selected = if arg == "--dolphin" {
                    Application::Dolphin
                } else {
                    Application::Nautilus
                };
                if application != Application::Odyssey && application != selected {
                    return Err("choose either --dolphin or --nautilus".into());
                }
                application = selected;
            }
            Some("--navigation") => navigation = true,
            Some("--navigation-stress") => {
                navigation = true;
                navigation_stress = true;
            }
            Some("--sorting") => sorting = true,
            Some("--max-load-ms") => {
                let value = args
                    .next()
                    .ok_or("--max-load-ms requires a positive integer")?;
                max_load_ms = Some(parse_limit(value.to_str().unwrap_or(""))?);
            }
            Some(s) if s.starts_with("--max-load-ms=") => {
                max_load_ms = Some(parse_limit(&s["--max-load-ms=".len()..])?);
            }
            Some("--existing-folder") => {
                existing_folder = Some(PathBuf::from(
                    args.next().ok_or("--existing-folder requires a path")?,
                ));
            }
            Some("--files") => {
                let value = args.next().ok_or("--files requires an integer")?;
                files = Some(parse_files(value.to_str().ok_or("invalid file count")?)?);
            }
            Some(s) if s.starts_with("--files=") => files = Some(parse_files(&s[8..])?),
            Some(s) if s.starts_with('-') => return Err(format!("unknown option {s}").into()),
            _ if binary.is_none() => binary = Some(PathBuf::from(arg)),
            _ => return Err("expected one executable".into()),
        }
    }
    if existing_folder.is_some() {
        if files.unwrap_or(0) == 0 {
            return Err("--existing-folder requires --files with a known positive count".into());
        }
        if application != Application::Odyssey || sorting {
            return Err("--existing-folder requires Odyssey without --sorting".into());
        }
    }
    let files = files.unwrap_or(1000);
    if compare
        && (application != Application::Odyssey
            || stress.is_some()
            || existing_folder.is_some()
            || navigation
            || sorting
            || max_load_ms.is_some()
            || !matches!(files, 1000 | 100000))
    {
        return Err("--compare-managers requires a generated 1000 or 100000 file fixture and no other measurements".into());
    }
    if application == Application::Nautilus && files == 0 {
        return Err("--nautilus requires at least one visible file".into());
    }
    if navigation && (application != Application::Odyssey || files == 0) {
        return Err("--navigation requires Odyssey and at least one visible file".into());
    }
    if sorting && (application != Application::Odyssey || files < 3) {
        return Err("--sorting requires Odyssey and at least three visible files".into());
    }
    if energy && stress.is_none() {
        return Err("--energy requires --stress N".into());
    }
    if stress.is_some()
        && (files == 0
            || application != Application::Odyssey
            || navigation
            || sorting
            || max_load_ms.is_some())
    {
        return Err(
            "--stress requires a nonempty Odyssey listing without other measurements".into(),
        );
    }
    Ok(Some(Options {
        compare,
        energy,
        stress,
        binary: binary.ok_or("missing executable")?,
        files,
        existing_folder,
        session,
        ready_desktop,
        application,
        navigation,
        navigation_stress,
        sorting,
        max_load_ms,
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
const ICON_PANEL: u32 = 30;
const LIST: u32 = 31;
const MENU: u32 = 33;
const MENU_BAR: u32 = 34;
const POPUP_MENU: u32 = 41;
const TABLE: u32 = 55;
const TREE: u32 = 65;
const TREE_TABLE: u32 = 66;
const SCROLL_BAR: u32 = 48;
const VALUE: &str = "org.a11y.atspi.Value";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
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

fn property(
    bus: &gio::DBusConnection,
    node: &Accessible,
    interface: &str,
    name: &str,
) -> Result<glib::Variant> {
    let (value,) = call(
        bus,
        node,
        PROPERTIES,
        "Get",
        Some(&(interface, name).to_variant()),
    )?
    .get::<(glib::Variant,)>()
    .ok_or("unexpected AT-SPI property reply")?;
    Ok(value)
}

fn registry_root() -> Result<Accessible> {
    Ok((
        REGISTRY.to_owned(),
        "/org/a11y/atspi/accessible/root".try_into()?,
    ))
}

fn find_node(
    bus: &gio::DBusConnection,
    root: Accessible,
    matches: impl FnMut(u32, &Accessible) -> Result<bool>,
) -> Result<Option<Accessible>> {
    find_node_skipping_icons(bus, root, false, matches)
}

fn find_node_skipping_icons(
    bus: &gio::DBusConnection,
    root: Accessible,
    skip_icons: bool,
    mut matches: impl FnMut(u32, &Accessible) -> Result<bool>,
) -> Result<Option<Accessible>> {
    walk_accessibles(root, |node, queue| {
        let (current_role,) = call(bus, node, ACCESSIBLE, "GetRole", None)?
            .get::<(u32,)>()
            .ok_or("unexpected AT-SPI role reply")?;
        if matches(current_role, node)? {
            return Ok(true);
        }
        // Avoid enumerating file rows while searching for controls or the file view.
        // A layered pane contains individual icons in GTK3 and may wrap the
        // entire status area in Qt. Only prune it for GTK3 file managers.
        if !(skip_icons && current_role == ICON_PANEL)
            && !matches!(
                current_role,
                LIST | TABLE | TREE | TREE_TABLE | MENU | MENU_BAR | POPUP_MENU
            )
        {
            let (children,) = call(bus, node, ACCESSIBLE, "GetChildren", None)?
                .get::<(Vec<Accessible>,)>()
                .ok_or("unexpected AT-SPI children reply")?;
            queue.extend(children);
        }
        Ok(false)
    })
}

fn walk_accessibles(
    root: Accessible,
    mut visit: impl FnMut(&Accessible, &mut VecDeque<Accessible>) -> Result<bool>,
) -> Result<Option<Accessible>> {
    let mut queue = VecDeque::from([root]);
    while let Some(node) = queue.pop_front() {
        match visit(&node, &mut queue) {
            Ok(true) => return Ok(Some(node)),
            Ok(false) => (),
            // GTK can remove a queued child between GetChildren and our next read.
            Err(error) if retired_accessible(error.as_ref()) => (),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn retired_accessible(error: &(dyn Error + 'static)) -> bool {
    error.downcast_ref::<glib::Error>().is_some_and(|e| {
        // The private session uses the C locale. GDBus can report UnknownMethod
        // during teardown, before or after the last interface leaves the path.
        let message = e.message();
        e.matches(gio::DBusError::UnknownObject)
            || (e.matches(gio::DBusError::UnknownMethod)
                && (message.contains("Object does not exist at path ")
                    || message.contains(
                        "No such interface “org.a11y.atspi.Accessible” on object at path ",
                    )))
    })
}

fn has_name(bus: &gio::DBusConnection, node: &Accessible, name: &str) -> Result<bool> {
    let value = property(bus, node, ACCESSIBLE, "Name")?;
    Ok(value.str().is_some_and(|actual| matches_name(actual, name)))
}

// Compare builds with either the former path label or the linked breadcrumb
// label. Require every component, including the root of the generated fixture.
fn matches_name(actual: &str, expected: &str) -> bool {
    actual == expected
        || actual.split_once(", ").is_some_and(|(count, _)| {
            // Odyssey's status bar adds drive space and selects the folder
            // we just left on Up. Match the full count, never a prefix.
            (count == expected
                && count.split_once(' ').is_some_and(|(n, unit)| {
                    n.parse::<usize>().is_ok() && matches!(unit, "item" | "items")
                }))
                || (expected == "1 item" && count == "1 of 1 selected")
        })
        || (expected.starts_with('/')
            && actual
                .split("  ›  ")
                .eq(expected
                    .split_inclusive('/')
                    .enumerate()
                    .map(|(index, part)| {
                        if index == 0 {
                            part
                        } else {
                            part.trim_end_matches('/')
                        }
                    })))
}

fn lookup(
    app: &mut Process,
    bus: &gio::DBusConnection,
    role: u32,
    name: &str,
) -> Result<Accessible> {
    app.wait_for(name, || {
        find_node(bus, registry_root()?, |current_role, node| {
            Ok(current_role == role && has_name(bus, node, name)?)
        })
    })
}

fn nautilus_count(
    app: &mut Process,
    bus: &gio::DBusConnection,
    files: usize,
) -> Result<Accessible> {
    let expected = files.to_string();
    app.wait_for("Nautilus file view to report the full count", || {
        find_node(bus, registry_root()?, |role, view| {
            if role != TABLE || !has_name(bus, view, "Content View")? {
                return Ok(false);
            }
            if property(bus, view, ACCESSIBLE, "ChildCount")?.get::<i32>() == Some(0) {
                return Ok(false);
            }
            // GTK exposes the full model size on each realized cell of the grid.
            let (cell,) = call(
                bus,
                view,
                ACCESSIBLE,
                "GetChildAtIndex",
                Some(&(0_i32,).to_variant()),
            )?
            .get::<(Accessible,)>()
            .ok_or("unexpected AT-SPI child reply")?;
            let (attrs,) = call(bus, &cell, ACCESSIBLE, "GetAttributes", None)?
                .get::<(HashMap<String, String>,)>()
                .ok_or("unexpected AT-SPI attributes reply")?;
            Ok(attrs.get("setsize") == Some(&expected))
        })
    })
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
    restore_hidden: bool,
) -> Result<(f64, f64)> {
    // Reuse the count and location labels so control discovery is outside the action timers.
    let hidden = lookup(app, bus, TOGGLE_BUTTON, "Show hidden")?;
    let up = lookup(app, bus, BUTTON, "Up")?;
    let location = lookup(app, bus, LABEL, &gio::File::for_path(folder).parse_name())?;
    let parent = gio::File::for_path(folder.parent().ok_or("missing parent")?).parse_name();
    let revealed = count_label(files + 1);
    let action_start = Instant::now();
    click(bus, &hidden, "Show hidden")?;
    // For zero visible entries "Only hidden items" is a separate
    // explanation. Follow the numeric label once it is revealed.
    let numeric = if files == 0 {
        lookup(app, bus, LABEL, &revealed)?
    } else {
        app.wait_for(&revealed, || {
            Ok(has_name(bus, count, &revealed)?.then_some(()))
        })?;
        count.clone()
    };
    let show_hidden_ms = action_start.elapsed().as_secs_f64() * 1000.;
    if restore_hidden {
        click(bus, &hidden, "Show hidden")?;
        let original = count_label(files);
        app.wait_for(&original, || {
            Ok(has_name(bus, count, &original)?.then_some(()))
        })?;
    }

    let action_start = Instant::now();
    click(bus, &up, "Up")?;
    app.wait_for("parent path and item count", || {
        Ok(
            (has_name(bus, &location, &parent)? && has_name(bus, &numeric, "1 item")?)
                .then_some(()),
        )
    })?;
    let up_ms = action_start.elapsed().as_secs_f64() * 1000.;

    Ok((show_hidden_ms, up_ms))
}

// During a permutation GTK can briefly have no realized children at all.
// Only retry this specific C-locale reply to GetChildAtIndex(0).
fn first_child_pending(error: &(dyn Error + 'static)) -> bool {
    error.downcast_ref::<glib::Error>().is_some_and(|e| {
        e.matches(gio::IOErrorEnum::InvalidArgument)
            && e.message().ends_with(": No child with index 0")
    })
}

#[derive(Clone, Copy)]
enum FirstRow<'a> {
    Sorted(&'a str),
    Generated,
    Existing(usize),
}

// Read just the first realized row. The header changes as soon as the sort is
// requested, before a worker has returned the ordered directory.
fn first_row_has(
    bus: &gio::DBusConnection,
    view: &Accessible,
    first: FirstRow<'_>,
) -> Result<bool> {
    let reply = match call(
        bus,
        view,
        ACCESSIBLE,
        "GetChildAtIndex",
        Some(&(0_i32,).to_variant()),
    ) {
        Ok(reply) => reply,
        Err(error) if first_child_pending(error.as_ref()) => return Ok(false),
        Err(error) => return Err(error),
    };
    let (row,) = reply
        .get::<(Accessible,)>()
        .ok_or("unexpected first row reply")?;
    if row.0.is_empty() || row.1.as_str() == "/org/a11y/atspi/null" {
        return Ok(false);
    }
    // GTK may keep an old file on screen across a permutation. The first
    // accessible child is the first realized row, which can be far down the list.
    let (attributes,) = call(bus, &row, ACCESSIBLE, "GetAttributes", None)?
        .get::<(HashMap<String, String>,)>()
        .ok_or("unexpected AT-SPI row attributes")?;
    // Existing folders can contain arbitrary names. Check the model size
    // without enumerating the list or counting GTK's recycled widgets.
    if let FirstRow::Existing(files) = first {
        return Ok(attributes.get("setsize").and_then(|s| s.parse().ok()) == Some(files));
    }
    if matches!(first, FirstRow::Sorted(_))
        && attributes.get("posinset").map(String::as_str) != Some("1")
    {
        return Ok(false);
    }
    Ok(find_node(bus, row, |role, node| {
        if role != LABEL {
            return Ok(false);
        }
        if let FirstRow::Sorted(name) = first {
            return has_name(bus, node, name);
        }
        Ok(property(bus, node, ACCESSIBLE, "Name")?
            .str()
            .is_some_and(|s| s.starts_with("entry-")))
    })?
    .is_some())
}

// Another list can appear before the file pane. Identify the generated
// fixture by its content. Back navigation can restore a different sort.
fn fixture_list(
    app: &mut Process,
    bus: &gio::DBusConnection,
    first: FirstRow<'_>,
) -> Result<Accessible> {
    app.wait_for("fixture file list", || {
        find_node(bus, registry_root()?, |role, node| {
            Ok(role == LIST && first_row_has(bus, node, first)?)
        })
    })
}

fn measure_sorts(app: &mut Process, bus: &gio::DBusConnection, files: usize) -> Result<String> {
    let view = fixture_list(app, bus, FirstRow::Sorted("entry-000000"))?;
    let size = lookup(app, bus, BUTTON, "Size")?;
    let modified = lookup(app, bus, BUTTON, "Modified")?;
    let mut fields = String::new();
    let pid = app.0.id();
    for (action, button, header, expected) in [
        ("size_desc", &size, "Size, descending", files - 1),
        ("size_asc", &size, "Size, ascending", 0),
        (
            "modified_desc",
            &modified,
            "Modified, descending",
            files - 2,
        ),
    ] {
        let expected = format!("entry-{expected:06}");
        let cpu = cpu_ticks(pid)?;
        let start = Instant::now();
        click(bus, button, action)?;
        app.wait_for(&expected, || {
            match first_row_has(bus, &view, FirstRow::Sorted(&expected)) {
                Ok(matches) => Ok(matches.then_some(())),
                // GTK can retire a row between the child and label requests.
                Err(error) if retired_accessible(error.as_ref()) => Ok(None),
                Err(error) => Err(error),
            }
        })?;
        let elapsed = start.elapsed().as_secs_f64() * 1000.;
        let ticks = cpu_ticks(pid)? - cpu;
        let rss = memory_mib(
            &fs::read_to_string(format!("/proc/{pid}/status"))?,
            "VmRSS:",
        )?;
        if !has_name(bus, button, header)? {
            return Err(format!("expected the active header to announce {header}").into());
        }
        use std::fmt::Write;
        write!(
            fields,
            ",\n  \"{action}_ms\": {elapsed:.1}, \"{action}_cpu_ticks\": {ticks}, \"{action}_resident_mib\": {rss:.2}"
        )?;
    }
    Ok(fields)
}

fn first_frame_ms(app: &mut Process, log: &Path, uri: &str, start_us: i64) -> Result<f64> {
    app.wait_for(
        "first populated after-paint frame in ODYSSEY_FRAME_LOG",
        || {
            let contents = fs::read_to_string(log)?;
            for line in contents.lines() {
                if let Some((timestamp, frame_uri)) = line.split_once('\t')
                    && frame_uri == uri
                {
                    let frame_us = timestamp.parse::<i64>()?;
                    if frame_us >= start_us {
                        return Ok(Some((frame_us - start_us) as f64 / 1000.));
                    }
                }
            }
            Ok(None)
        },
    )
}

// The list's own scrolled window contains a single vertical scrollbar. Avoid
// enumerating file rows over AT-SPI, which would change the memory sample.
fn scroll_to_end(app: &mut Process, bus: &gio::DBusConnection, opts: &Options) -> Result<bool> {
    let first = if opts.existing_folder.is_some() {
        FirstRow::Existing(opts.files)
    } else {
        FirstRow::Generated
    };
    let list = fixture_list(app, bus, first)?;
    let parent = property(bus, &list, ACCESSIBLE, "Parent")?
        .get::<Accessible>()
        .ok_or("invalid list parent")?;
    let Some(bar) = find_node(bus, parent, |role, _| Ok(role == SCROLL_BAR))? else {
        return Ok(false);
    };
    let value = |name: &str| -> Result<f64> {
        property(bus, &bar, VALUE, name)?
            .get::<f64>()
            .ok_or_else(|| "invalid scrollbar value".into())
    };
    let maximum = value("MaximumValue")?;
    let current = value("CurrentValue")?;
    if maximum <= current {
        return Ok(false);
    }
    call(
        bus,
        &bar,
        PROPERTIES,
        "Set",
        Some(&(VALUE, "CurrentValue", maximum.to_variant()).to_variant()),
    )?;
    app.wait_for("scrollbar to reach its end", || {
        Ok((value("CurrentValue")? >= maximum - 0.5).then_some(()))
    })?;
    Ok(true)
}

// VmHWM in a later /proc snapshot may be below an earlier observed RSS.
// Preserve the raw reading and charge the highest observation to the budget.
fn observed_peak(kernel: f64, samples: &[f64]) -> f64 {
    samples.iter().copied().fold(kernel, f64::max)
}

fn measure(
    opts: &Options,
    bus: &gio::DBusConnection,
    address: &OsString,
    folder: &Path,
) -> Result<()> {
    let mut command = Command::new(&opts.binary);
    let count_text = match opts.application {
        Application::Dolphin => {
            command
                .arg("--new-window")
                .env("QT_QPA_PLATFORM", "wayland")
                .env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1");
            match opts.files {
                0 => "0 folders, 0 files".into(),
                1 => "1 file (0 B)".into(),
                n => format!("{n} files (0 B)"),
            }
        }
        Application::Nautilus => {
            command.arg("--new-window");
            format!("setsize={}", opts.files)
        }
        Application::Odyssey => count_label(opts.files),
    };
    command
        .arg(folder)
        .env("AT_SPI_BUS_ADDRESS", address)
        .env_remove("ODYSSEY_FRAME_LOG");
    let frame_log = if opts.navigation || opts.existing_folder.is_some() {
        let runtime = env::var_os("XDG_RUNTIME_DIR").ok_or("missing private runtime directory")?;
        let path = PathBuf::from(runtime).join("frames.log");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        command.env("ODYSSEY_FRAME_LOG", &path);
        Some(path)
    } else {
        None
    };
    let started = Instant::now();
    let launch_us = glib::monotonic_time();
    let mut app = Process::start(&mut command)?;
    let count = match opts.application {
        Application::Nautilus => nautilus_count(&mut app, bus, opts.files)?,
        _ => lookup(&mut app, bus, LABEL, &count_text)?,
    };
    let elapsed = started.elapsed();
    let elapsed_ms = elapsed.as_secs_f64() * 1000.;
    let pid = app.0.id();
    let launch_ticks = cpu_ticks(pid)?;
    thread::sleep(Duration::from_secs(1));
    let before = cpu_ticks(pid)?;
    let idle_start = Instant::now();
    thread::sleep(Duration::from_secs(3));
    let idle_s = idle_start.elapsed().as_secs_f64();
    let settled_ticks = cpu_ticks(pid)?;
    let ticks = settled_ticks - before;
    let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
    let resident_mib = memory_mib(&status, "VmRSS:")?;
    let kernel_peak = memory_mib(&status, "VmHWM:")?;
    let peak_resident_mib = observed_peak(kernel_peak, &[resident_mib]);
    let resident_bytes = (resident_mib * 1_048_576.) as u64;
    let peak_resident_bytes = (peak_resident_mib * 1_048_576.) as u64;
    let settled_memory = memory::snapshot(pid, &status);

    let launch_frame = if let Some(log) = &frame_log {
        let uri = gio::File::for_path(folder).uri();
        let elapsed = first_frame_ms(&mut app, log, &uri, launch_us)?;
        format!(",\n  \"launch_to_first_populated_frame_ms\": {elapsed:.1}")
    } else {
        String::new()
    };
    let sort_fields = if opts.sorting {
        measure_sorts(&mut app, bus, opts.files)?
    } else {
        String::new()
    };
    let actions = if opts.application != Application::Odyssey
        || (opts.existing_folder.is_some() && !opts.navigation)
    {
        None
    } else {
        Some(odyssey_actions(
            &mut app,
            bus,
            &count,
            folder,
            opts.files,
            opts.navigation,
        )?)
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
    let extra = if let Some(frame_log) = frame_log.filter(|_| opts.navigation) {
        let uri = gio::File::for_path(folder).uri();
        let back = lookup(&mut app, bus, BUTTON, "Back")?;
        let before = cpu_ticks(pid)?;
        let navigation_us = glib::monotonic_time();
        click(bus, &back, "Back")?;
        let location = gio::File::for_path(folder).parse_name();
        lookup(&mut app, bus, LABEL, &location)?;
        app.wait_for(&count_text, || {
            Ok(has_name(bus, &count, &count_text)?.then_some(()))
        })?;
        let navigation_ms = (glib::monotonic_time() - navigation_us) as f64 / 1000.;
        let navigation_cpu_s = (cpu_ticks(pid)? - before) as f64 / hz as f64;
        thread::sleep(Duration::from_secs(4));
        let navigation_rss = memory_mib(
            &fs::read_to_string(format!("/proc/{pid}/status"))?,
            "VmRSS:",
        )?;
        let navigation_frame_ms = first_frame_ms(&mut app, &frame_log, &uri, navigation_us)?;
        let scrolled_rss = if scroll_to_end(&mut app, bus, opts)? {
            thread::sleep(Duration::from_secs(1));
            Some(memory_mib(
                &fs::read_to_string(format!("/proc/{pid}/status"))?,
                "VmRSS:",
            )?)
        } else {
            None
        };
        // Repeat the same round trip after scrolling, outside the timed launch.
        // Compare retained RSS with the same workload on the baseline.
        let up = lookup(&mut app, bus, BUTTON, "Up")?;
        let parent = gio::File::for_path(folder.parent().ok_or("missing parent")?).parse_name();
        let mut round_trip = || -> Result<()> {
            click(bus, &up, "Up")?;
            lookup(&mut app, bus, LABEL, &parent)?;
            app.wait_for("parent count", || {
                Ok(has_name(bus, &count, "1 item")?.then_some(()))
            })?;
            click(bus, &back, "Back")?;
            lookup(&mut app, bus, LABEL, &location)?;
            app.wait_for(&count_text, || {
                Ok(has_name(bus, &count, &count_text)?.then_some(()))
            })?;
            Ok(())
        };
        round_trip()?;
        round_trip()?;
        thread::sleep(Duration::from_secs(1));
        let returned = fs::read_to_string(format!("/proc/{pid}/status"))?;
        let returned_rss = memory_mib(&returned, "VmRSS:")?;
        let returned_memory = memory::snapshot(pid, &returned);
        let mut navigation_hwm = memory_mib(&returned, "VmHWM:")?;
        let mut cycles = Vec::new();
        if opts.navigation_stress {
            for _ in 0..20 {
                round_trip()?;
                thread::sleep(Duration::from_secs(1));
                let sample = fs::read_to_string(format!("/proc/{pid}/status"))?;
                cycles.push(memory_mib(&sample, "VmRSS:")?);
                navigation_hwm = navigation_hwm.max(memory_mib(&sample, "VmHWM:")?);
            }
        }
        let extra_peak = cycles.iter().copied().fold(0.0, f64::max);
        let cycles = serde_json::to_string(&cycles)?;
        let navigation_peak = observed_peak(
            navigation_hwm,
            &[
                peak_resident_mib,
                navigation_rss,
                scrolled_rss.unwrap_or_default(),
                returned_rss,
                extra_peak,
            ],
        );
        let scrolled_rss = serde_json::to_string(&scrolled_rss)?;
        format!(
            r#",
  "return_resident_mib": {returned_rss},
  "return_memory": {returned_memory},
  "extra_return_mib": {cycles},
  "navigation_kernel_hwm_mib": {navigation_hwm},
  "navigation_peak_resident_mib": {navigation_peak},
  "navigation_to_observed_count_ms": {navigation_ms:.1},
  "navigation_to_first_populated_frame_ms": {navigation_frame_ms:.1},
  "navigation_cpu_s": {navigation_cpu_s:.2},
  "navigation_resident_mib": {navigation_rss},
  "post_scroll_resident_mib": {scrolled_rss}"#
        )
    } else {
        String::new()
    };
    let settled_cpu_ms = 1000. * settled_ticks as f64 / hz as f64;
    let launch_cpu_s = launch_cpu_ms / 1000.;
    let digest =
        glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &fs::read(&opts.binary)?)
            .ok_or("SHA256 unavailable")?;
    let binary_bytes = opts.binary.metadata()?.len();
    let files = opts.files;
    let app_name = opts.application;
    let fixture_source = if opts.existing_folder.is_some() {
        "existing"
    } else {
        "generated"
    };
    let ready_desktop = opts.ready_desktop;
    println!(
        r#"{{
  "ready_desktop": {ready_desktop},
  "application": "{app_name:?}",
  "observed_count_label": "{count_text}",
  "binary_sha256": "{digest}",
  "binary_bytes": {binary_bytes},
  "visible_files": {files},
  "fixture_source": "{fixture_source}",
  "launch_to_observed_count_ms": {elapsed_ms:.1},
  "launch_cpu_ticks": {launch_ticks},
  "launch_cpu_ms": {launch_cpu_ms:.1},
  "settled_cpu_ms": {settled_cpu_ms:.1},
  "launch_cpu_s": {launch_cpu_s:.2},
  "resident_mib": {resident_mib},
  "kernel_hwm_mib": {kernel_peak},
  "peak_resident_mib": {peak_resident_mib},
  "resident_bytes": {resident_bytes},
  "peak_resident_bytes": {peak_resident_bytes},
  "settled_memory": {settled_memory},
  "show_hidden_to_observed_count_ms": {show_hidden_ms},
  "up_to_observed_parent_ms": {up_ms},
  "idle_cpu_ticks": {ticks},
  "ticks_per_second": {hz},
  "idle_window_s": {idle_s:.3},
  "idle_cpu_percent_one_core": {idle_cpu:.2}{launch_frame}{sort_fields}{extra}
}}"#
    );
    if let Some(limit) = opts.max_load_ms
        && elapsed >= Duration::from_millis(limit.get())
    {
        return Err(
            format!("observed count after {elapsed_ms:.3} ms, required under {limit} ms").into(),
        );
    }
    Ok(())
}

fn generated_folder(runtime: &Path, opts: &Options) -> Result<PathBuf> {
    let folder = runtime.join("fixture/listing");
    fs::create_dir(runtime.join("fixture"))?;
    fs::create_dir(&folder)?;
    for i in 0..opts.files {
        let file = fs::File::create_new(folder.join(format!("entry-{i:06}")))?;
        if opts.sorting {
            // Vary the keys independently of names without writing data blocks.
            // The last name is uniquely largest, the penultimate uniquely newest.
            let index = i as u64;
            let bytes = if i == opts.files - 1 {
                2_147_483_649
            } else {
                (index % 65_521) * 8191 % 65_521
            };
            let seconds = if i == opts.files - 2 {
                65_521
            } else {
                (index % 65_521) * 127 % 65_521
            };
            file.set_len(bytes)?;
            file.set_modified(
                std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds),
            )?;
        }
    }
    if !opts.compare {
        fs::File::create_new(folder.join(".hidden"))?;
    }
    Ok(folder)
}

fn session(opts: &Options) -> Result<()> {
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("missing runtime directory")?);
    let address = env::var_os("DBUS_SESSION_BUS_ADDRESS").ok_or("missing session bus")?;
    let folder = match &opts.existing_folder {
        Some(folder) => folder.clone(),
        None => generated_folder(&runtime, opts)?,
    };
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
    // The socket exists before KWin starts servicing clients. Preserve
    // the historical cold-compositor run and label the two modes separately.
    if opts.ready_desktop {
        let status = Command::new("timeout")
            .args(["10s", "wayland-info"])
            .stdout(Stdio::null())
            .status()?;
        if !status.success() {
            return Err("private compositor did not respond to wayland-info".into());
        }
    }
    if opts.compare {
        return managers::run(opts, &bus, &address, &folder, &runtime);
    }
    if let Some(runs) = opts.stress {
        return stress::run(opts, &bus, &address, &folder, &runtime, runs);
    }
    measure(opts, &bus, &address, &folder)
}

fn isolate(opts: &Options) -> Result<()> {
    let binary = opts.binary.canonicalize()?;
    let tmp = glib::mkdtemp(env::temp_dir().join("odyssey-smoke-XXXXXX"))
        .ok_or("cannot create private runtime directory")?;
    let home_dir = tmp.join("home");
    fs::create_dir(&home_dir)?;
    let mut command = Command::new("dbus-run-session");
    command
        .arg("--")
        .arg(env::current_exe()?)
        .arg("--session")
        .args(match opts.application {
            Application::Odyssey => None,
            Application::Dolphin => Some("--dolphin"),
            Application::Nautilus => Some("--nautilus"),
        })
        .arg(&binary)
        .arg("--files")
        .arg(opts.files.to_string());
    if opts.compare {
        command.arg("--compare-managers");
    }
    if opts.ready_desktop {
        command.arg("--ready-desktop");
    }
    if let Some(runs) = opts.stress {
        command.arg("--stress").arg(runs.to_string());
        if opts.energy {
            command.arg("--energy");
        }
    }
    if let Some(folder) = &opts.existing_folder {
        command
            .arg("--existing-folder")
            .arg(std::path::absolute(folder)?);
    }
    if let Some(limit) = opts.max_load_ms {
        command.arg("--max-load-ms").arg(limit.to_string());
    }
    if opts.navigation_stress {
        command.arg("--navigation-stress");
    } else if opts.navigation {
        command.arg("--navigation");
    }
    if opts.sorting {
        command.arg("--sorting");
    }
    let result = command
        .env_remove("DISPLAY")
        .env_remove("AT_SPI_BUS_ADDRESS")
        .env_remove("NO_AT_BRIDGE")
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

#[cfg(test)]
mod tests {
    #[test]
    fn peak_includes_every_resident_sample_even_if_kernel_high_water_mark_lags() {
        let samples = [90.9140625, 92.97265625, 93.4140625, 78.53125];
        assert_eq!(super::observed_peak(91.56640625, &samples), samples[2]);
        assert_eq!(super::observed_peak(110.5, &samples), 110.5);
    }

    #[test]
    fn folder_counts_accept_the_status_bar_but_require_the_exact_total() {
        assert!(super::matches_name("12 items, 5 GB available", "12 items"));
        assert!(super::matches_name("1 item, Checking space…", "1 item"));
        assert!(super::matches_name(
            "1 of 1 selected, Free space unknown",
            "1 item"
        ));
        assert!(!super::matches_name("12 items, 5 GB available", "2 items"));
        assert!(!super::matches_name(
            "1 of 12 selected, 5 GB available",
            "1 item"
        ));
        assert!(!super::matches_name("/tmp, other", "/tmp"));
    }

    #[test]
    fn breadcrumb_match_requires_the_entire_fixture_path() {
        assert!(super::matches_name("/  ›  tmp  ›  listing", "/tmp/listing"));
        assert!(super::matches_name("/tmp/listing", "/tmp/listing"));
        assert!(!super::matches_name(
            "/  ›  home  ›  listing",
            "/tmp/listing"
        ));
        assert!(!super::matches_name("listing", "/tmp/listing"));
    }
    use super::*;

    #[test]
    fn sorting_only_retries_a_missing_first_child() {
        let code = "org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark.Code13";
        let missing = gio::DBusError::new_for_dbus_error(code, "No child with index 0");
        assert!(first_child_pending(&missing));
        for (kind, text) in [
            (code, "No child with index 10"),
            (code, "Invalid argument"),
            (
                "org.freedesktop.DBus.Error.AccessDenied",
                "No child with index 0",
            ),
        ] {
            assert!(!first_child_pending(&gio::DBusError::new_for_dbus_error(
                kind, text
            )));
        }
    }

    #[test]
    fn lookup_reaches_live_sibling_after_gtk_retires_a_queued_child() {
        let root = registry_root().unwrap();
        let stale = (root.0.clone(), "/retired".try_into().unwrap());
        let label = (root.0.clone(), "/label".try_into().unwrap());
        for (code, message) in [
            ("UnknownMethod", "Object does not exist at path “/retired”"),
            (
                "UnknownMethod",
                "No such interface “org.a11y.atspi.Accessible” on object at path /retired",
            ),
            ("UnknownObject", "The object no longer exists"),
        ] {
            let result = walk_accessibles(root.clone(), |node, queue| {
                if node == &root {
                    queue.extend([stale.clone(), label.clone()]);
                } else if node == &stale {
                    return Err(gio::DBusError::new_for_dbus_error(
                        &format!("org.freedesktop.DBus.Error.{code}"),
                        message,
                    )
                    .into());
                }
                Ok(node == &label)
            })
            .unwrap();
            assert_eq!(result, Some(label.clone()));
        }
    }

    #[test]
    fn lookup_reports_unsupported_methods() {
        let result = walk_accessibles(registry_root().unwrap(), |_, _| {
            Err(gio::DBusError::new_for_dbus_error(
                "org.freedesktop.DBus.Error.UnknownMethod",
                "No such method “GetRole”",
            )
            .into())
        });
        assert!(
            result
                .unwrap_err()
                .downcast_ref::<glib::Error>()
                .unwrap()
                .matches(gio::DBusError::UnknownMethod)
        );
    }
}
