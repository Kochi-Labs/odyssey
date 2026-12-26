mod fixture_build;
pub(crate) mod scroll;
mod transfer_failures;

use std::path::Path;

use super::*;

pub(crate) fn compile_fixture(program: &Path) {
    assert!(
        fixture_build::compiler(program, None)
            .status()
            .unwrap()
            .success()
    );
}

// Query the private bus without activating the service. A metadata writer
// may still be flushing its files after dbus-run-session returns.
fn metadata_writer() -> Option<u32> {
    gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .ok()?
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            Some(&("org.gtk.vfs.Metadata",).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            1000,
            gio::Cancellable::NONE,
        )
        .ok()?
        .get::<(u32,)>()
        .map(|(pid,)| pid)
}

// GIO caches home/data paths and GVfs inherits the activating bus's environment.
// Start both in a fresh process before touching GTK or the desktop Trash.
pub(crate) fn in_private_trash_session(test_name: &str, check: impl FnOnce(&Path)) {
    use std::{ffi::OsStr, fs, path::PathBuf, process::Command};

    const CHILD: &str = "ODYSSEY_PRIVATE_TRASH_TEST";
    if env::var_os(CHILD).as_deref() == Some(OsStr::new(test_name)) {
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        let session = home.parent().unwrap();
        assert!(session.join("odyssey-test-fixture").is_file());
        assert_eq!(
            PathBuf::from(env::var_os("XDG_DATA_HOME").unwrap()),
            session.join("data")
        );
        check(&home);
        if session.join("data/gvfs-metadata").is_dir()
            && let Some(pid) = metadata_writer()
        {
            fs::write(session.join("metadata-writer"), pid.to_string()).unwrap();
        }
        fs::write(session.join("passed"), []).unwrap();
        return;
    }

    let session = glib::mkdtemp(env::temp_dir().join("odyssey-trash-test-XXXXXX")).unwrap();
    for name in ["home", "data", "runtime", "config", "cache", "state"] {
        fs::create_dir(session.join(name)).unwrap();
    }
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(session.join("runtime"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(session.join("odyssey-test-fixture"), []).unwrap();
    let mut child = Command::new("dbus-run-session");
    // Keep access to the test display when replacing its original runtime/home.
    if let (Some(runtime), Some(display)) = (
        env::var_os("XDG_RUNTIME_DIR"),
        env::var_os("WAYLAND_DISPLAY"),
    ) {
        child.env("WAYLAND_DISPLAY", PathBuf::from(runtime).join(display));
    }
    if env::var_os("XAUTHORITY").is_none() {
        child.env("XAUTHORITY", glib::home_dir().join(".Xauthority"));
    }
    // This test opens and tears down four windows on a private display.
    // Use the same software renderer as the desktop benchmark when the
    // caller did not explicitly select one (including on headless X11).
    if test_name == "file_manager::tests::show_items_on_private_bus"
        && env::var_os("GSK_RENDERER").is_none()
    {
        child.env("GSK_RENDERER", "cairo");
    }
    // The menu and file row assertions need a live accessibility context even on
    // headless displays that disable AT-SPI or set GTK_A11Y=none.
    if matches!(
        test_name,
        "context_menu::tests::blank_click_clears_selection_and_context_menu_in_both_views"
            | "files::view::tests::file_rows_follow_keyboard_focus_and_selection"
    ) {
        child.env("GTK_A11Y", "test");
    }
    let result = child
        .arg("--")
        .arg(env::current_exe().unwrap())
        .args(["--ignored", "--exact", test_name, "--nocapture"])
        .env(CHILD, test_name)
        .env("HOME", session.join("home"))
        .env("XDG_DATA_HOME", session.join("data"))
        .env("XDG_RUNTIME_DIR", session.join("runtime"))
        .env("XDG_CONFIG_HOME", session.join("config"))
        .env("XDG_CACHE_HOME", session.join("cache"))
        .env("XDG_STATE_HOME", session.join("state"))
        .env("GSETTINGS_BACKEND", "memory")
        .env("GDK_DEBUG", "no-portals")
        .env_remove("GIO_USE_VFS")
        .env_remove("AT_SPI_BUS_ADDRESS")
        .status();
    let passed = session.join("passed").is_file();
    // Do not unlink the private metadata tree while GVfs is still saving it.
    if let Ok(pid) = fs::read_to_string(session.join("metadata-writer")) {
        let pid = pid.parse::<u32>().unwrap();
        let exe = PathBuf::from(format!("/proc/{pid}/exe"));
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while exe.exists() {
            assert!(
                std::time::Instant::now() < limit,
                "private GVfs writer still active"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match fs::remove_dir_all(&session) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error)
                if error.kind() == std::io::ErrorKind::DirectoryNotEmpty
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) => panic!("could not clean up {}: {error}", session.display()),
        }
    }
    let status = result.unwrap();
    assert!(
        status.success() && passed,
        "{test_name} failed in private Trash session ({status}, completed assertions: {passed})"
    );
}

pub(super) fn find<T: IsA<gtk::Widget>>(
    widget: &gtk::Widget,
    matches: &impl Fn(&T) -> bool,
) -> Option<T> {
    if let Some(found) = widget.downcast_ref::<T>().filter(|found| matches(found)) {
        return Some(found.clone());
    }
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(found) = find(&current, matches) {
            return Some(found);
        }
        child = current.next_sibling();
    }
    None
}

pub(crate) fn summary(widget: &gtk::Widget) -> String {
    find(widget, &|label: &gtk::Label| {
        label.is_mapped() && label.widget_name() == "odyssey-summary"
    })
    .map(|label| label.text().to_string())
    .unwrap_or_default()
}

#[track_caller]
pub(super) fn wait_for(ready: impl Fn() -> bool) {
    use std::time::{Duration, Instant};
    let context = glib::MainContext::default();
    let limit = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < limit, "timed out waiting for the browser");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn toolbar_sorts_and_filters_the_current_folder() {
    in_private_trash_session(
        "tests::toolbar_sorts_and_filters_the_current_folder",
        |home| {
            use std::{fs, os::unix::fs::symlink};
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ArrangeTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("listing");
            fs::create_dir_all(folder.join("photos")).unwrap();
            fs::write(folder.join("a.jpg"), b"aa").unwrap();
            fs::write(folder.join("b.jpg"), b"bbbb").unwrap();
            fs::write(folder.join("z.txt"), b"z").unwrap();
            symlink("a.jpg", folder.join("alias")).unwrap();
            let dir = Directory::for_folder(&gio::File::for_path(&folder));
            show_browser(&app, dir.clone(), &jobs::Jobs::default());
            let window = app.active_window().unwrap();
            let widget = window.upcast_ref::<gtk::Widget>();
            assert!(find(widget, &|_: &gtk::SearchEntry| true).is_none());
            let action = |name: &str, value: &str| {
                widget
                    .activate_action(name, Some(&value.to_variant()))
                    .unwrap();
            };
            let expect = |names: &[&str]| {
                wait_for(|| {
                    dir.is_ready()
                        && !dir.is_reordering()
                        && dir.n_items() as usize == names.len()
                        && dir
                            .iter::<gio::FileInfo>()
                            .zip(names)
                            .all(|(info, name)| info.unwrap().name() == Path::new(name))
                });
            };
            wait_for(|| dir.n_items() == 5);
            action("win.view", "icons");
            action("win.filter-kind", "files");
            expect(&["a.jpg", "b.jpg", "z.txt"]);
            let entry = find(widget, &|_: &gtk::SearchEntry| true).unwrap();
            assert!(entry.is_mapped());
            action("win.sort-order", "size-desc");
            expect(&["b.jpg", "a.jpg", "z.txt"]);
            action("win.sort-order", "size-desc");
            assert!(
                !dir.is_reordering(),
                "reselecting an order restarts the scan"
            );
            action("win.filter-mode", "extension");
            entry.set_text("jpg");
            expect(&["b.jpg", "a.jpg"]);
            action("win.sort-order", "size-asc");
            expect(&["a.jpg", "b.jpg"]);
            action("win.view", "details");
            let size = find(widget, &|button: &gtk::Button| {
                button.tooltip_text().as_deref() == Some("Size, ascending")
            })
            .unwrap();
            size.emit_clicked();
            expect(&["b.jpg", "a.jpg"]);
            action("win.sort-order", "deleted-desc");
            assert_eq!(dir.sort_order().key, crate::scan::SortKey::Size);
            action("win.sort-order", "name-desc");
            action("win.filter-kind", "folders");
            expect(&[]);
            assert_eq!(entry.text(), "jpg");
            entry.set_text("");
            expect(&["photos"]);
            action("win.filter-kind", "links");
            expect(&["alias"]);
            widget.activate_action("win.clear-filters", None).unwrap();
            expect(&["photos", "z.txt", "b.jpg", "alias", "a.jpg"]);
            assert!(!entry.is_mapped());
            action("win.filter-mode", "name");
            entry.set_text("photo");
            expect(&["photos"]);
            entry.emit_stop_search();
            expect(&["photos", "z.txt", "b.jpg", "alias", "a.jpg"]);
            window.close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn toolbar_menus_open_on_demand_and_follow_tab_actions() {
    in_private_trash_session(
        "tests::toolbar_menus_open_on_demand_and_follow_tab_actions",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.MenuTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(home));
            show_browser(&app, directory, &jobs::Jobs::default());
            let window = app.active_window().unwrap();
            let widget = window.upcast_ref::<gtk::Widget>();
            let button = |name: &str| {
                find(widget, &|b: &gtk::MenuButton| {
                    b.is_mapped()
                        && (b.label().as_deref() == Some(name)
                            || b.tooltip_text().as_deref() == Some(name))
                })
            };
            wait_for(|| button("View").is_some());
            let visible_controls = || {
                find(widget, &|group: &gtk::Box| {
                    group.is_mapped() && group.has_css_class("od-window-buttons")
                })
                .expect("active window controls")
            };
            let controls = visible_controls();
            assert!(find(widget, &|_: &gtk::SearchEntry| true).is_none());
            let sidebar = find(widget, &|w: &gtk::Box| w.has_css_class("odyssey-sidebar")).unwrap();
            window.set_default_size(600, 500);
            wait_for(|| window.width() < 700 && !sidebar.is_mapped());
            assert!(window.measure(gtk::Orientation::Horizontal, -1).0 <= 600);
            widget.activate_action("win.filter", None).unwrap();
            let search = find(widget, &|_: &gtk::SearchEntry| true).unwrap();
            wait_for(|| search.is_mapped());
            assert!(
                gtk::prelude::RootExt::focus(&window)
                    .unwrap()
                    .is_ancestor(&search)
            );
            search.emit_stop_search();
            assert!(!search.is_mapped());
            window.set_default_size(960, 620);
            wait_for(|| window.width() >= 900 && sidebar.is_mapped());
            widget.activate_action("win.toggle-places", None).unwrap();
            assert!(!sidebar.is_mapped());
            window.set_default_size(600, 500);
            wait_for(|| window.width() <= 600);
            window.set_default_size(960, 620);
            wait_for(|| window.width() >= 900);
            assert!(!sidebar.is_mapped(), "resizing undid the user's F9 choice");
            widget.activate_action("win.toggle-places", None).unwrap();
            window.set_default_size(600, 500);
            wait_for(|| window.width() < 700 && !sidebar.is_mapped());
            for expected in [true, false] {
                widget.activate_action("win.toggle-places", None).unwrap();
                assert_eq!(sidebar.is_mapped(), expected);
                assert_eq!(visible_controls(), controls);
            }
            window.set_default_size(960, 620);
            wait_for(|| window.width() >= 900);
            assert!(!sidebar.is_mapped(), "compact F9 choice was lost");
            widget
                .activate_action("win.search-subfolders", None)
                .unwrap();
            wait_for(|| search.is_mapped());
            search.emit_stop_search();
            assert!(!search.is_mapped());
            let view = button("View").unwrap();
            let select = button("Select").unwrap();
            let tabs = button("More Actions").unwrap();
            assert!(
                [&view, &select, &tabs]
                    .iter()
                    .all(|b| b.popover().is_none())
            );
            assert!(
                app.actions_for_accel("<Control>i")
                    .iter()
                    .any(|a| a == "win.invert-selection")
            );

            let open = |button: &gtk::MenuButton, label: &str| {
                button.popup();
                let popup = button.popover().unwrap();
                wait_for(|| popup.is_mapped());
                find(popup.upcast_ref(), &|l: &gtk::Label| l.text() == label).unwrap()
            };
            let close = |button: &gtk::MenuButton| {
                button.popdown();
                wait_for(|| !button.popover().unwrap().is_mapped());
            };
            let icons = find(widget, &|b: &gtk::ToggleButton| {
                b.is_mapped() && b.action_target_value().as_ref() == Some(&"icons".to_variant())
            })
            .expect("direct icon view switch at desktop width");
            icons.emit_clicked();
            assert!(icons.is_active());
            let arrange = button("Sort & Filter").expect("sort and filter outside Details");
            assert!(arrange.popover().is_none());
            assert!(open(&arrange, "Size (largest first)").is_sensitive());
            close(&arrange);
            assert!(open(&view, "Sort & Filter").is_sensitive());
            close(&view);
            assert!(open(&view, "File Thumbnails").is_sensitive());
            let first_popup = view.popover().unwrap();
            close(&view);
            widget
                .activate_action("win.view", Some(&"details".to_variant()))
                .unwrap();
            assert!(!open(&view, "File Thumbnails").is_sensitive());
            assert_eq!(view.popover().unwrap(), first_popup);
            close(&view);
            let share = button("Share").unwrap();
            assert!(open(&share, "Copy Path").is_sensitive());
            let model = share
                .popover()
                .unwrap()
                .downcast::<gtk::PopoverMenu>()
                .unwrap()
                .menu_model()
                .unwrap();
            assert_eq!(model.n_items(), 3);
            for (i, action) in [
                "win.copy-location",
                "win.copy-files-to",
                "win.move-files-to",
            ]
            .iter()
            .enumerate()
            {
                assert_eq!(
                    model
                        .item_attribute_value(i as i32, "action", None)
                        .unwrap()
                        .str(),
                    Some(*action)
                );
            }
            close(&share);
            let tags = button("Tags").unwrap();
            assert!(!open(&tags, "Add to Starred").is_sensitive());
            close(&tags);
            let switch = |name: &str| {
                find(widget, &|b: &gtk::ToggleButton| {
                    b.is_mapped() && b.tooltip_text().as_deref() == Some(name)
                })
                .unwrap()
            };
            let columns = switch("Column View (F4)");
            columns.emit_clicked();
            wait_for(|| columns.is_active());
            let gallery = switch("Gallery");
            gallery.emit_clicked();
            wait_for(|| gallery.is_active() && !columns.is_active());
            switch("Details").emit_clicked();
            open(&select, "Invert Selection");
            close(&select);
            open(&tabs, "New Tab");
            close(&tabs);
            widget.activate_action("win.new-tab", None).unwrap();
            wait_for(|| button("View").is_some_and(|b| b != view && b.popover().is_none()));
            window.close();
        },
    );
}

// Run with an isolated display, e.g. xvfb-run -a cargo test -- --ignored.
#[test]
#[ignore = "requires a GTK display"]
fn browser_navigates_filters_and_preserves_filename_bytes() {
    use std::{ffi::OsStr, fs, os::unix::ffi::OsStrExt, path::Path, time::Duration};

    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-test-XXXXXX")).unwrap();
    let child = root.join("folder with spaces");
    fs::create_dir(&child).unwrap();
    // A large first batch should still be pending when the user navigates back.
    for i in 0..250 {
        fs::write(child.join(i.to_string()), b"").unwrap();
    }
    fs::write(child.join("0"), b"last row").unwrap();
    // The largest file is also the oldest. Rename preserves its mtime.
    fs::File::open(child.join("0"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
        .unwrap();
    fs::write(root.join(".hidden"), b"").unwrap();
    let raw = OsStr::from_bytes(b"bad utf8 \xff");
    fs::write(root.join(raw), b"").unwrap();

    // Reading the directory and selecting entries must not open their contents.
    use rustix::fs::inotify;
    let reads = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(&reads, root.join(raw), inotify::WatchFlags::ACCESS).unwrap();
    let mut events = [0u8; 512];

    glib::set_application_name("Odyssey");
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.Test")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>).unwrap();
    crate::directory::verify_selection_model(&app);
    // Back and Forward remember one raw name and position from each listing.
    // Many hard links keep this large-directory fixture small on disk.
    {
        let big = glib::mkdtemp(env::temp_dir().join("odyssey-history-XXXXXX")).unwrap();
        let folder = big.join("child");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside"), []).unwrap();
        for i in 0..99_998 {
            let name = big.join(format!("entry-{i:05}"));
            if i % 50_000 == 0 {
                fs::write(name, []).unwrap();
            } else {
                fs::hard_link(big.join(format!("entry-{:05}", i / 50_000 * 50_000)), name).unwrap();
            }
        }
        let last = big.join(OsStr::from_bytes(b"zz last \xff"));
        fs::write(&last, []).unwrap();
        let dir = Directory::for_folder(&gio::File::for_path(&big));
        show_browser(&app, dir.clone(), &jobs::Jobs::default());
        let window = app.active_window().unwrap();
        let list = find(window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
        let scroll = list.vadjustment().unwrap();
        let model = list.model().unwrap();
        let navigate =
            |action| gtk::prelude::WidgetExt::activate_action(&window, action, None).unwrap();
        let near_end = || scroll.value() > scroll.upper() * 0.95;
        wait_for(|| dir.n_items() == 100_000 && scroll.page_size() > 0.);
        assert_eq!(dir.file_at(99_999).unwrap().path().unwrap(), last);
        model.select_item(99_999, true);
        list.activate_action("list.scroll-to-item", Some(&99_999u32.to_variant()))
            .unwrap();
        wait_for(|| {
            near_end()
                && find(list.upcast_ref(), &|l: &gtk::Label| {
                    l.is_mapped() && l.text().starts_with("zz last")
                })
                .is_some()
        });
        dir.open(&gio::File::for_path(&folder));
        wait_for(|| {
            dir.n_items() == 1
                && find(list.upcast_ref(), &|l: &gtk::Label| {
                    l.is_mapped() && l.text() == "inside"
                })
                .is_some()
        });
        model.select_item(0, true);
        navigate("win.back");
        wait_for(|| {
            model.is_selected(99_999)
                && near_end()
                && list.focus_child().is_some_and(|w| {
                    find(&w, &|l: &gtk::Label| l.text().starts_with("zz last")).is_some()
                })
        });
        navigate("win.forward");
        wait_for(|| dir.n_items() == 1 && model.is_selected(0));
        fs::remove_file(&last).unwrap();
        navigate("win.back");
        wait_for(|| dir.n_items() == 99_999 && near_end());
        assert!(model.selection().is_empty());
        navigate("win.forward");
        wait_for(|| dir.n_items() == 1 && model.is_selected(0));
        let up = find(window.upcast_ref(), &|b: &gtk::Button| {
            b.tooltip_text().as_deref() == Some("Up")
        })
        .unwrap();
        up.emit_clicked();
        wait_for(|| dir.n_items() == 99_999 && model.is_selected(0) && scroll.value() < 1.);
        assert_eq!(dir.file_at(0).unwrap().path().unwrap(), folder);
        navigate("win.back");
        navigate("win.forward");
        wait_for(|| dir.n_items() == 99_999 && model.is_selected(0));
        window.close();
        dir.stop();
        fs::remove_dir_all(big).unwrap();
    }
    // Finish enumeration before attaching a window, then rename a file.
    // The initial title and rows must be correct and the monitor must carry
    // changes across the interval between enumeration and attachment.
    let early = Directory::for_folder(&gio::File::for_path(&child));
    wait_for(|| early.n_items() == 250);
    fs::rename(child.join("0"), child.join("renamed")).unwrap();
    let jobs = jobs::Jobs::default();
    show_browser(&app, early.clone(), &jobs);
    let early_window = app.active_window().unwrap();
    let early_list = find(early_window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
    let early_model = early_list.model().unwrap();
    assert_eq!(early_window.title().as_deref(), Some("folder with spaces"));
    wait_for(|| {
        early_model
            .item(249)
            .and_downcast::<gio::FileInfo>()
            .is_some_and(|i| i.name() == Path::new("renamed"))
    });
    let scroll = early_list.vadjustment().unwrap();
    wait_for(|| scroll.page_size() > 0. && scroll.upper() > scroll.page_size());
    scroll.set_value(scroll.upper() - scroll.page_size());
    let last_size = format!("Size {}", glib::format_size(8));
    wait_for(|| {
        find(early_list.upcast_ref(), &|label: &gtk::Label| {
            label.is_mapped() && label.tooltip_text().as_deref() == Some(last_size.as_str())
        })
        .is_some()
    });
    let header = find(early_window.upcast_ref(), &|w: &gtk::Box| {
        w.has_css_class("odyssey-file-headings")
    })
    .unwrap();
    let button = |text: &str| {
        find(header.upcast_ref(), &|button: &gtk::Button| {
            button
                .child()
                .and_downcast::<gtk::Label>()
                .is_some_and(|label| label.text() == text)
        })
        .unwrap()
    };
    let renamed_at = |row| {
        early_model
            .item(row)
            .and_downcast::<gio::FileInfo>()
            .is_some_and(|i| i.name() == Path::new("renamed"))
    };
    let name = button("Name ↑");
    let size = button("Size");
    let modified = button("Modified");
    size.emit_clicked();
    wait_for(|| renamed_at(0) && scroll.value() < 1.0);
    assert_eq!(button("Size ↓"), size);
    assert_eq!(button("Name"), name);
    assert!(size.grab_focus());
    early_window.emit_by_name::<()>("activate-focus", &[]);
    wait_for(|| renamed_at(249) && scroll.value() < 1.0);
    assert_eq!(button("Size ↑"), size);
    assert!(header.child_focus(gtk::DirectionType::TabForward));
    assert_eq!(
        gtk::prelude::RootExt::focus(&early_window).as_ref(),
        Some(modified.upcast_ref())
    );
    early_window.emit_by_name::<()>("activate-focus", &[]);
    wait_for(|| {
        modified
            .child()
            .and_downcast::<gtk::Label>()
            .unwrap()
            .text()
            == "Modified ↓"
    });
    wait_for(|| renamed_at(249));
    early_window.emit_by_name::<()>("activate-focus", &[]);
    wait_for(|| renamed_at(0));
    assert_eq!(button("Modified ↑"), modified);
    assert!(name.grab_focus());
    early_window.emit_by_name::<()>("activate-focus", &[]);
    wait_for(|| renamed_at(249));
    assert_eq!(button("Name ↑"), name);
    name.emit_clicked();
    wait_for(|| renamed_at(0));
    assert_eq!(button("Name ↓"), name);
    // Rebinding an ordinary row must hide its previous section heading.
    // Headings are never part of the file selection in either view.
    early_model.select_item(0, true);
    let heading_visible = || {
        find(early_window.upcast_ref(), &|label: &gtk::Label| {
            label.is_mapped() && label.has_css_class("odyssey-group-heading")
        })
        .is_some()
    };
    for mode in ["details", "icons"] {
        gtk::prelude::WidgetExt::activate_action(
            &early_window,
            "win.view",
            Some(&mode.to_variant()),
        )
        .unwrap();
        wait_for(|| early_list.is_mapped() == (mode == "details"));
        early.group_by(crate::directory::GroupBy::Kind);
        wait_for(|| !early.is_reordering() && heading_visible());
        early.group_by(crate::directory::GroupBy::None);
        wait_for(|| !early.is_reordering() && !heading_visible());
        assert!(renamed_at(0) && early_model.is_selected(0));
    }
    early_window.close();

    tabs::verify_tabs(&app, &jobs, &root, &child);

    let missing = root.join("missing folder");
    let directory = Directory::for_folder(&gio::File::for_path(&missing));
    show_browser(&app, directory.clone(), &jobs);
    let window = app.active_window().unwrap();
    let widget = window.upcast_ref::<gtk::Widget>();
    let list = find(widget, &|_: &gtk::ListView| true).unwrap();
    let hidden = find(widget, &|b: &gtk::ToggleButton| {
        b.tooltip_text().as_deref() == Some("Show hidden")
    })
    .unwrap();
    let up = find(widget, &|b: &gtk::Button| {
        b.tooltip_text().as_deref() == Some("Up")
    })
    .unwrap();
    let history_button = |action: &str| {
        find(widget, &|b: &gtk::Button| {
            b.action_name().as_deref() == Some(action)
        })
        .unwrap()
    };
    let back = history_button("win.back");
    let forward = history_button("win.forward");
    assert!(!back.is_sensitive());
    assert!(!forward.is_sensitive());
    assert!(
        app.actions_for_accel("<Alt>Left")
            .iter()
            .any(|a| a == "win.back")
    );
    assert!(
        app.actions_for_accel("<Alt>Right")
            .iter()
            .any(|a| a == "win.forward")
    );
    let model = list.model().unwrap();
    widget.activate_action("win.filter", None).unwrap();
    let filter = find(widget, &|_: &gtk::SearchEntry| true).unwrap();
    let names = || {
        model
            .iter::<glib::Object>()
            .map(|i| i.unwrap().downcast::<gio::FileInfo>().unwrap().name())
            .collect::<Vec<_>>()
    };
    let folder = Path::new("folder with spaces");
    let initial = [folder.to_owned(), Path::new(raw).to_owned()];
    let read_error = || {
        find(widget, &|label: &gtk::Label| {
            label.is_visible() && label.text().starts_with("Could not read folder:")
        })
        .is_some()
    };
    wait_for(read_error);
    filter.set_text("missing");
    assert!(read_error());
    assert!(names().is_empty());
    assert_eq!(window.title().as_deref(), Some("missing folder"));
    assert!(find(widget, &|label: &gtk::Label| label.text() == "Odyssey").is_none());
    assert!(up.is_sensitive());
    up.emit_clicked();
    wait_for(|| names() == initial && summary(widget).starts_with("2 items,"));
    assert!(filter.text().is_empty());
    assert!(
        app.actions_for_accel("<Control>f")
            .iter()
            .any(|a| a == "win.filter")
    );
    gtk::prelude::WidgetExt::activate_action(&window, "win.filter", None).unwrap();
    assert!(gtk::prelude::RootExt::focus(&window).is_some_and(|w| w.is_ancestor(&filter)));
    filter.set_text("UTF8");
    assert_eq!(names(), [Path::new(raw)]);
    assert_eq!(
        directory.file_at(0).unwrap().path().unwrap(),
        root.join(raw)
    );
    filter.set_text("hidden");
    assert!(names().is_empty());
    assert!(find(widget, &|l: &gtk::Label| l.text() == "No matches").is_some());
    hidden.set_active(true);
    assert_eq!(names(), [Path::new(".hidden")]);
    hidden.set_active(false);
    filter.emit_stop_search();
    assert!(filter.text().is_empty());
    assert_eq!(names(), initial);
    let expected_size = format!("Size {}", glib::format_size(0));
    wait_for(|| {
        find(widget, &|label: &gtk::Label| {
            label.tooltip_text().as_deref() == Some(expected_size.as_str())
        })
        .is_some()
    });
    // Pattern selection keeps the list live and resolves each selected raw name.
    {
        assert!(
            app.actions_for_accel("<Control>s")
                .iter()
                .any(|a| a == "win.select-pattern")
        );
        assert!(
            app.actions_for_accel("<Control>i")
                .iter()
                .any(|a| a == "win.invert-selection")
        );
        let select = |pattern: &str| {
            gtk::prelude::WidgetExt::activate_action(&window, "win.select-pattern", None).unwrap();
            let dialog = gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                .find(|w| w.is_visible() && w.title().as_deref() == Some("Select by Pattern"))
                .unwrap();
            let entry = find(dialog.upcast_ref(), &|_: &gtk::Entry| true).unwrap();
            entry.set_text(pattern);
            dialog
        };
        let count = |dialog: &gtk::Dialog, expected: &str| {
            find(dialog.upcast_ref(), &|label: &gtk::Label| {
                label.text() == expected
            })
            .is_some()
        };
        let dialog = select("bad utf8 *");
        assert!(count(&dialog, "1 match"));
        dialog.response(gtk::ResponseType::Accept);
        assert_eq!(model.selection().size(), 1);
        let selected = || {
            directory
                .selected_paths(&model.selection())
                .unwrap()
                .collect::<Vec<_>>()
        };
        assert_eq!(selected(), [root.join(raw)]);
        let dialog = select("*.png");
        assert!(count(&dialog, "0 matches"));
        assert!(
            !dialog
                .widget_for_response(gtk::ResponseType::Accept)
                .unwrap()
                .is_sensitive()
        );
        let photo = root.join("photo with spaces.png");
        let map = root.join("map.PNG");
        let secret = root.join(".secret.png");
        for path in [&photo, &map, &secret] {
            fs::write(path, []).unwrap();
        }
        wait_for(|| count(&dialog, "2 matches") && model.n_items() == 4);
        hidden.set_active(true);
        assert!(count(&dialog, "3 matches"));
        hidden.set_active(false);
        let case = find(dialog.upcast_ref(), &|_: &gtk::CheckButton| true).unwrap();
        case.set_active(true);
        assert!(count(&dialog, "1 match"));
        case.set_active(false);
        dialog.response(gtk::ResponseType::Apply);
        assert_eq!(model.selection().size(), 3);
        assert!(selected().contains(&root.join(raw)));
        select("photo with *.png").response(gtk::ResponseType::Other(1));
        assert_eq!(model.selection().size(), 2);
        assert!(!selected().contains(&photo));
        select("*").response(gtk::ResponseType::Cancel);
        assert_eq!(model.selection().size(), 2);
        filter.set_text(".png");
        assert_eq!(model.n_items(), 2);
        let dialog = select("*");
        assert!(count(&dialog, "2 matches"));
        dialog.response(gtk::ResponseType::Cancel);
        gtk::prelude::WidgetExt::activate_action(&window, "win.invert-selection", None).unwrap();
        assert_eq!(selected(), std::slice::from_ref(&photo));
        assert_eq!(filter.text(), ".png");
        filter.emit_stop_search();
        model.unselect_all();
        for path in [&photo, &map, &secret] {
            fs::remove_file(path).unwrap();
        }
        wait_for(|| names() == initial);
        window.present();
    }
    // Exercise the same built-in list action GTK uses for Ctrl+A.
    list.activate_action("list.select-all", None).unwrap();
    assert_eq!(model.selection().size(), 2);
    let chosen_paths = directory.selected_paths(&model.selection()).unwrap();
    assert_eq!(chosen_paths.len(), 2);
    assert!(summary(widget).starts_with("2 of 2 selected,"));
    wait_for(|| summary(widget).ends_with(" available"));
    let partial = format!("{} (partial)", glib::format_size(0));
    let subtotal = || {
        find(widget, &|label: &gtk::Label| {
            label.is_mapped() && label.text() == partial
        })
    };
    wait_for(|| subtotal().is_some());
    let total = subtotal().unwrap();
    let folders = find(widget, &|b: &gtk::ToggleButton| {
        b.tooltip_text().as_deref() == Some("Include folder contents")
    })
    .unwrap();
    assert!(folders.is_visible() && !folders.is_active());
    folders.emit_clicked();
    wait_for(|| total.text() == glib::format_size(8));
    folders.emit_clicked();
    wait_for(|| total.text() == partial);
    // A new selection supersedes an in-flight recursive request.
    folders.emit_clicked();
    model.select_item(1, true);
    wait_for(|| total.text() == glib::format_size(0));
    assert!(!folders.is_visible() && !folders.is_active());
    list.activate_action("list.select-all", None).unwrap();
    wait_for(|| total.text() == partial);

    let click = list
        .observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .find_map(|controller| {
            controller
                .downcast::<gtk::GestureClick>()
                .ok()
                .filter(|click| click.button() == gtk::gdk::BUTTON_SECONDARY)
        })
        .unwrap();
    let open_menu_at = |x: f64, y: f64| {
        click.emit_by_name::<()>("pressed", &[&1_i32, &x, &y]);
        find(list.upcast_ref(), &|popup: &gtk::PopoverMenu| {
            popup.is_visible()
        })
        .unwrap()
    };
    let folder_bounds = || {
        find(list.upcast_ref(), &|label: &gtk::Label| {
            label.is_mapped() && label.width() > 0 && label.text() == "folder with spaces"
        })
        .and_then(|label| label.compute_bounds(&list))
    };
    wait_for(|| folder_bounds().is_some());
    let bounds = folder_bounds().unwrap();
    let x = f64::from(bounds.x() + bounds.width() / 2.);
    let y = f64::from(bounds.y() + bounds.height() / 2.);
    let menu = open_menu_at(x, y);
    assert_eq!(model.selection().size(), 2);
    let choose = |menu: &gtk::PopoverMenu, name: &str| {
        let item = find(menu.upcast_ref(), &|item: &gtk::Widget| {
            item.property::<gtk::AccessibleRole>("accessible-role") == gtk::AccessibleRole::MenuItem
                && find(item, &|label: &gtk::Label| label.text() == name).is_some()
        })
        .unwrap_or_else(|| panic!("missing {name} menu item"));
        assert!(item.activate(), "could not activate the {name} menu item");
        wait_for(|| menu.parent().is_none());
    };
    let offers_choice = |menu: &gtk::PopoverMenu| {
        find(menu.upcast_ref(), &|label: &gtk::Label| {
            label.text() == "Open With…"
        })
        .is_some()
    };
    assert!(!offers_choice(&menu));
    let offers_terminal = |menu: &gtk::PopoverMenu| {
        find(menu.upcast_ref(), &|label: &gtk::Label| {
            label.text() == "Open in Terminal"
        })
        .is_some()
    };
    assert!(!offers_terminal(&menu));
    choose(&menu, "Copy Locations (URIs)");
    let copied = glib::MainContext::default()
        .block_on(list.clipboard().read_text_future())
        .unwrap()
        .unwrap();
    let expected = [
        gio::File::for_path(root.join(folder)).uri(),
        gio::File::for_path(root.join(raw)).uri(),
    ]
    .join("\n");
    assert_eq!(copied.as_str(), expected);
    choose(&open_menu_at(x, y), "Clear Selection");
    assert!(model.selection().is_empty());

    let raw_bounds = || {
        find(list.upcast_ref(), &|label: &gtk::Label| {
            label.is_mapped() && label.width() > 0 && label.text().starts_with("bad utf8 ")
        })
        .and_then(|label| label.compute_bounds(&list))
    };
    wait_for(|| raw_bounds().is_some());
    let bounds = raw_bounds().unwrap();
    let menu = open_menu_at(x, f64::from(bounds.y() + bounds.height() / 2.));
    assert!(offers_choice(&menu));
    menu.popdown();
    wait_for(|| menu.parent().is_none());
    assert!(
        list.observe_controllers()
            .iter::<glib::Object>()
            .flatten()
            .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
            .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
            .any(|keys| keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gtk::gdk::Key::F10,
                    &0u32,
                    &gtk::gdk::ModifierType::SHIFT_MASK
                ]
            ))
    );
    let menu = find(list.upcast_ref(), &|popup: &gtk::PopoverMenu| {
        popup.is_visible()
    })
    .unwrap();
    choose(&menu, "Open With…");
    let chooser = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|d| d.is_visible() && d.title().as_deref() == Some("Open With"))
    };
    wait_for(|| chooser().is_some());
    let dialog = chooser().unwrap();
    assert!(find(dialog.upcast_ref(), &|_: &gtk::AppChooserWidget| true).is_some());
    dialog.response(gtk::ResponseType::Cancel);
    wait_for(|| !dialog.is_visible());
    window.present();
    wait_for(|| window.is_active());
    assert!(model.is_selected(1));

    let menu = open_menu_at(x, y);
    assert!(model.is_selected(0));
    assert!(offers_terminal(&menu));
    assert!(!offers_choice(&menu));
    choose(&menu, "Properties");
    let dialog = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|window| window.downcast::<gtk::Dialog>().ok())
        .find(|d| d.title().as_deref() == Some("Properties"))
        .unwrap();
    wait_for(|| find(dialog.upcast_ref(), &|l: &gtk::Label| l.text() == "Folder").is_some());
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = || fs::metadata(&child).unwrap().permissions().mode() & 0o7777;
        let previous = mode();
        let save = || {
            find(dialog.upcast_ref(), &|button: &gtk::Button| {
                button.label().as_deref() == Some("Apply Permissions")
            })
        };
        wait_for(|| save().is_some());
        let apply = save().unwrap();
        assert!(!apply.is_sensitive());
        let execute = find(dialog.upcast_ref(), &|check: &gtk::CheckButton| {
            check.tooltip_text().as_deref() == Some("Group Execute")
        })
        .unwrap();
        assert_eq!(execute.is_active(), previous & 0o010 != 0);
        execute.set_active(!execute.is_active());
        assert_eq!(mode(), previous);
        assert!(apply.is_sensitive());
        apply.emit_clicked();
        wait_for(|| execute.is_sensitive() && !apply.is_sensitive());
        assert_eq!(mode(), previous ^ 0o010);
        execute.set_active(!execute.is_active());
        apply.emit_clicked();
        wait_for(|| execute.is_sensitive() && mode() == previous);
    }
    dialog.response(gtk::ResponseType::Close);
    wait_for(|| gtk::prelude::RootExt::focus(&window).is_some_and(|w| w.is_ancestor(&list)));
    assert!(model.is_selected(0));
    wait_for(|| folder_bounds().is_some());
    choose(&open_menu_at(x, y), "Open");
    wait_for(|| window.title().as_deref() == Some("folder with spaces"));
    assert_eq!(
        chosen_paths.collect::<Vec<_>>(),
        [root.join(folder), root.join(raw)]
    );
    up.emit_clicked();
    wait_for(|| names() == initial);
    wait_for(|| folder_bounds().is_some());

    let background_menu = || open_menu_at(4., f64::from(list.height() - 4));
    let menu = background_menu();
    assert!(offers_terminal(&menu));
    choose(&menu, "Select All");
    assert_eq!(model.selection().size(), 2);
    let menu = background_menu();
    assert!(model.selection().is_empty());
    choose(&menu, "Show Hidden Files");
    wait_for(|| names().contains(&Path::new(".hidden").to_owned()));
    choose(&background_menu(), "Hide Hidden Files");
    wait_for(|| names() == initial);

    fs::write(root.join(raw), b"updated").unwrap();
    let updated_size = format!("Size {}", glib::format_size(7));
    wait_for(|| {
        find(widget, &|label: &gtk::Label| {
            label.tooltip_text().as_deref() == Some(updated_size.as_str())
        })
        .is_some()
    });
    assert!(!read_error());
    let info = model.item(1).and_downcast::<gio::FileInfo>().unwrap();
    let file = info
        .attribute_object("standard::file")
        .and_downcast::<gio::File>()
        .unwrap();
    assert_eq!(file.path().unwrap(), root.join(raw));

    model.select_item(1, true);
    assert_eq!(
        rustix::io::read(&reads, &mut events),
        Err(rustix::io::Errno::WOULDBLOCK)
    );
    list.activate_action("inspect.preview", None).unwrap();
    model.select_item(0, true);
    model.select_item(1, true);
    wait_for(|| {
        find(widget, &|v: &gtk::TextView| {
            let b = v.buffer();
            b.text(&b.start_iter(), &b.end_iter(), false) == "updated"
        })
        .is_some()
    });
    assert!(rustix::io::read(&reads, &mut events).unwrap() > 0);
    model.select_item(0, true);
    model.select_item(1, true);
    list.activate_action("inspect.preview", None).unwrap();
    model.unselect_all();
    glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(150)));
    assert_eq!(
        rustix::io::read(&reads, &mut events),
        Err(rustix::io::Errno::WOULDBLOCK)
    );
    assert!(find(widget, &|_: &gtk::TextView| true).is_none());
    hidden.set_active(true);
    wait_for(|| names().contains(&Path::new(".hidden").to_owned()));
    hidden.set_active(false);
    wait_for(|| names() == initial);

    let literal = "résumé 100% #1.txt";
    let path = root.join(literal);
    fs::write(&path, b"").unwrap();
    let bounds = || {
        find(list.upcast_ref(), &|label: &gtk::Label| {
            label.is_mapped() && label.width() > 0 && label.text() == literal
        })
        .and_then(|label| label.compute_bounds(&list))
    };
    wait_for(|| bounds().is_some());
    let bounds = bounds().unwrap();
    let menu = open_menu_at(
        f64::from(bounds.x() + 5.),
        f64::from(bounds.y() + bounds.height() / 2.),
    );
    choose(&menu, "Copy Path");
    let clipboard = || {
        glib::MainContext::default()
            .block_on(list.clipboard().read_text_future())
            .unwrap()
            .unwrap()
    };
    assert_eq!(clipboard(), path.to_str().unwrap());
    model.select_item(0, false);
    assert!(
        list.observe_controllers()
            .iter::<glib::Object>()
            .flatten()
            .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
            .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
            .any(|keys| keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gtk::gdk::Key::Menu,
                    &0u32,
                    &gtk::gdk::ModifierType::empty()
                ]
            ))
    );
    let menu = find(list.upcast_ref(), &|popup: &gtk::PopoverMenu| {
        popup.is_visible()
    })
    .unwrap();
    choose(&menu, "Copy Paths");
    assert_eq!(
        clipboard(),
        format!("{}\n{}", child.display(), path.display())
    );
    model.unselect_all();
    fs::remove_file(path).unwrap();
    wait_for(|| names() == initial);

    let scope = find(widget, &|b: &gtk::ToggleButton| {
        b.label().as_deref() == Some("Subfolders")
    })
    .unwrap();
    let results = || {
        find(widget, &|v: &gtk::ListView| {
            v.is_mapped() && v.widget_name() == "odyssey-search-results"
        })
    };
    let open_search = || {
        gtk::prelude::WidgetExt::activate_action(&window, "win.search-subfolders", None).unwrap();
        assert!(scope.is_active());
        assert!(
            gtk::Window::list_toplevels()
                .iter()
                .all(|w| { !w.is_visible() || w == window.upcast_ref::<gtk::Widget>() })
        );
    };
    filter.set_text("WITH SPACES");
    assert_eq!(names(), [folder]);
    open_search();
    assert_eq!(filter.text(), "WITH SPACES");
    let actions = window.downcast_ref::<gtk::ApplicationWindow>().unwrap();
    assert!(!actions.is_action_enabled("zoom-in"));
    gtk::prelude::WidgetExt::activate_action(&window, "win.filter", None).unwrap();
    assert!(actions.is_action_enabled("zoom-in"));
    assert!(!actions.is_action_enabled("thumbnails"));
    assert!(!scope.is_active() && results().is_none());
    assert_eq!(names(), [folder]);
    list.grab_focus();
    scope.emit_clicked();
    assert!(scope.is_active());
    assert!(
        gtk::prelude::RootExt::focus(&window).is_some_and(|focus| focus
            == *filter.upcast_ref::<gtk::Widget>()
            || focus.is_ancestor(&filter))
    );
    filter.set_text("2");
    let cancel = find(widget, &|b: &gtk::Button| {
        b.is_mapped() && b.label().as_deref() == Some("Cancel")
    })
    .unwrap();
    cancel.emit_clicked();
    assert!(!cancel.is_sensitive());
    filter.set_text("RENAMED");
    wait_for(|| {
        find(widget, &|l: &gtk::Label| {
            l.is_mapped() && l.text() == "1 found"
        })
        .is_some()
    });
    assert!(directory.filter_text().is_empty());
    assert_eq!(names(), initial);
    let result_list = results().unwrap();
    assert_eq!(result_list.model().unwrap().n_items(), 1);
    result_list.emit_by_name::<()>("activate", &[&0u32]);
    wait_for(|| results().is_none() && names().contains(&Path::new("renamed").to_owned()));
    wait_for(|| {
        model.selection().size() == 1
            && directory
                .file_at(model.selection().minimum())
                .unwrap()
                .path()
                == Some(child.join("renamed"))
    });
    up.emit_clicked();
    wait_for(|| names() == initial);

    open_search();
    filter.set_text("1");
    filter.emit_stop_search();
    wait_for(|| !scope.is_active() && filter.text().is_empty() && results().is_none());
    scope.set_active(true);
    filter.set_text("1");
    directory.open(&gio::File::for_path(&child));
    wait_for(|| !scope.is_active() && filter.text().is_empty() && results().is_none());
    up.emit_clicked();
    wait_for(|| summary(widget).starts_with("1 of 2 selected,") && names() == initial);
    filter.set_text("WITH SPACES");
    assert_eq!(names(), [folder]);
    list.emit_by_name::<()>("activate", &[&0u32]);
    assert!(filter.text().is_empty());
    wait_for(|| names().len() == 250 && summary(widget).starts_with("250 items,"));
    let nested = child.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("leaf"), b"").unwrap();
    let in_child = || {
        names()
            .first()
            .is_some_and(|name| name == Path::new("nested"))
    };
    let in_nested = || names() == [Path::new("leaf")];
    filter.set_text("nested");
    wait_for(in_child);
    assert_eq!(names(), [Path::new("nested")]);
    list.emit_by_name::<()>("activate", &[&0u32]);
    wait_for(in_nested);
    assert!(!forward.is_sensitive());

    back.emit_clicked();
    wait_for(in_child);
    back.emit_clicked();
    wait_for(|| names() == initial);
    forward.emit_clicked();
    wait_for(in_child);
    forward.emit_clicked();
    wait_for(in_nested);
    assert!(!forward.is_sensitive());

    back.emit_clicked();
    wait_for(in_child);
    assert!(forward.is_sensitive());
    up.emit_clicked();
    wait_for(|| names() == initial);
    assert!(!forward.is_sensitive());
    fs::remove_dir_all(&child).unwrap();
    fs::remove_file(root.join(raw)).unwrap();
    wait_for(|| find(widget, &|l: &gtk::Label| l.text() == "Only hidden items").is_some());
    fs::remove_file(root.join(".hidden")).unwrap();
    wait_for(|| find(widget, &|l: &gtk::Label| l.text() == "Empty folder").is_some());
    filter.set_text("missing");
    assert_eq!(directory.status(), "Empty folder");
    let places = find(widget, &|b: &gtk::ToggleButton| {
        b.tooltip_text().as_deref() == Some("Places")
    })
    .expect("Places toggle");
    let sidebar =
        find(widget, &|b: &gtk::Box| b.has_css_class("odyssey-sidebar")).expect("Places sidebar");
    places.set_active(false);
    wait_for(|| !sidebar.is_visible());
    places.set_active(true);
    wait_for(|| sidebar.is_visible());
    let filesystem = find(widget, &|button: &gtk::Button| {
        find(button.upcast_ref(), &|label: &gtk::Label| {
            label.text() == "File System"
        })
        .is_some()
    })
    .expect("File System place");
    filesystem.emit_clicked();
    wait_for(|| !up.is_sensitive() && filesystem.has_css_class("current"));
    assert_eq!(window.title().as_deref(), Some("File System"));
    back.emit_clicked();
    wait_for(|| {
        up.is_sensitive()
            && find(widget, &|label: &gtk::Label| label.text() == "Empty folder").is_some()
    });
    job_ui::verify_panel(&app, window.downcast_ref().unwrap(), &jobs, &directory);
    wait_for(|| names().is_empty());
    let edit = |action: &str, title: &str| {
        list.activate_action(action, None).unwrap();
        let current = || {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                .find(|d| d.title().as_deref() == Some(title) && d.is_mapped())
        };
        wait_for(|| current().is_some());
        let dialog = current().unwrap();
        let entry = find(dialog.upcast_ref(), &|_: &gtk::Entry| true).unwrap();
        (dialog, entry)
    };
    let focused = |name: &str| {
        list.focus_child()
            .is_some_and(|child| find(&child, &|label: &gtk::Label| label.text() == name).is_some())
    };
    let (dialog, entry) = edit("document.new", "New Document");
    let choices = find(dialog.upcast_ref(), &|_: &gtk::DropDown| true).unwrap();
    assert_eq!(choices.selected(), 0);
    entry.set_text("a/b");
    assert!(
        !dialog
            .widget_for_response(gtk::ResponseType::Accept)
            .unwrap()
            .is_sensitive()
    );
    entry.set_text("Empty notes");
    dialog.response(gtk::ResponseType::Accept);
    wait_for(|| {
        names() == [Path::new("Empty notes")] && focused("Empty notes") && model.is_selected(0)
    });
    assert_eq!(fs::metadata(root.join("Empty notes")).unwrap().len(), 0);
    fs::remove_file(root.join("Empty notes")).unwrap();
    wait_for(|| names().is_empty());
    let (dialog, entry) = edit("win.new-folder", "New Folder");
    entry.set_text("New");
    dialog.response(gtk::ResponseType::Accept);
    wait_for(|| names() == [Path::new("New")] && focused("New") && model.is_selected(0));
    assert!(
        app.actions_for_accel("F2")
            .iter()
            .any(|a| a == "win.rename")
    );
    let (dialog, entry) = edit("win.rename", "Rename");
    assert_eq!(entry.text(), "New");
    entry.set_text("cancelled");
    dialog.response(gtk::ResponseType::Cancel);
    wait_for(|| !dialog.is_mapped());
    assert!(!root.join("cancelled").exists());
    let (dialog, entry) = edit("win.rename", "Rename");
    entry.set_text("Renamed");
    dialog.response(gtk::ResponseType::Accept);
    wait_for(|| names() == [Path::new("Renamed")] && focused("Renamed") && model.is_selected(0));
    fs::remove_dir(root.join("Renamed")).unwrap();
    fs::write(root.join("notes.txt"), b"hello").unwrap();
    wait_for(|| names() == [Path::new("notes.txt")]);
    model.select_item(0, true);
    let (dialog, entry) = edit("win.rename", "Rename");
    let suffix = find(dialog.upcast_ref(), &|_: &gtk::CheckButton| true).unwrap();
    suffix.set_active(true);
    assert_eq!(entry.text(), "txt");
    entry.set_text("md");
    assert!(
        find(dialog.upcast_ref(), &|l: &gtk::Label| l.is_visible()
            && l.text().ends_with("notes.md"))
        .is_some()
    );
    dialog.response(gtk::ResponseType::Apply);
    wait_for(|| names() == [Path::new("notes.md"), Path::new("notes.txt")] && focused("notes.md"));
    for name in ["notes.txt", "notes.md"] {
        assert_eq!(fs::read(root.join(name)).unwrap(), b"hello");
        fs::remove_file(root.join(name)).unwrap();
    }
    wait_for(|| names().is_empty());
    window.close();
    fs::remove_dir(root).unwrap();

    // Exercise both targets with a raw Unix folder name and a job that is
    // guaranteed to remain in flight until its originating window closes.
    let jobs = jobs::Jobs::default();
    let folder = glib::mkdtemp(env::temp_dir().join("odyssey-windows-XXXXXX")).unwrap();
    let raw = folder.join(OsStr::from_bytes(b"folder-\xff"));
    fs::create_dir(&raw).unwrap();
    fs::write(raw.join("leaf"), b"child").unwrap();
    for i in 0..200 {
        fs::write(folder.join(format!("item-{i}")), b"source").unwrap();
    }
    let origin = Directory::for_folder(&gio::File::for_path(&folder));
    show_browser(&app, origin.clone(), &jobs);
    let source = app.active_window().unwrap();
    let view = |window: &gtk::Window| find(window.upcast_ref(), &|_: &gtk::ListView| true).unwrap();
    let original = view(&source);
    let adjustment = original.vadjustment().unwrap();
    wait_for(|| {
        origin.n_items() == 201
            && adjustment.page_size() > 0.
            && adjustment.upper() > adjustment.page_size()
    });
    let selection = original.model().unwrap();
    selection.select_item(0, true);
    adjustment.set_value(adjustment.upper() - adjustment.page_size());
    let open = |name, keys| {
        assert!(app.actions_for_accel(keys).iter().any(|a| a == name));
        let before = app.windows();
        gtk::prelude::WidgetExt::activate_action(&source, name, None).unwrap();
        app.windows()
            .into_iter()
            .find(|window| !before.contains(window))
            .unwrap()
    };
    let duplicate = open("win.new-window", "<Control>n");
    let separate = view(&duplicate);
    let model = separate.model().unwrap();
    wait_for(|| model.n_items() == 201);
    assert!(model.selection().is_empty());
    assert!(separate.vadjustment().unwrap().value() < 1.);
    gtk::prelude::WidgetExt::activate_action(&duplicate, "win.filter", None).unwrap();
    let entry = find(duplicate.upcast_ref(), &|_: &gtk::SearchEntry| true).unwrap();
    entry.set_text("no match");
    assert_eq!(model.n_items(), 0);
    assert!(gtk::prelude::RootExt::focus(&duplicate).is_some_and(|w| w.is_ancestor(&entry)));
    assert_eq!(origin.n_items(), 201);
    assert!(adjustment.value() > 0.);
    duplicate.close();

    let other = open("win.open-folder-window", "<Control><Shift>Return");
    let model = view(&other).model().unwrap();
    wait_for(|| model.n_items() == 1);
    let item = model.item(0).and_downcast::<gio::FileInfo>().unwrap();
    assert_eq!(
        item.attribute_object("standard::file")
            .and_downcast::<gio::File>()
            .unwrap()
            .path(),
        Some(raw.join("leaf"))
    );
    assert!(selection.is_selected(0));
    assert_eq!(origin.file().unwrap().path(), Some(folder.clone()));

    let (gate, permit) = std::sync::mpsc::channel();
    let target = raw.clone();
    let batch = job_copy::CopyBatch::default();
    jobs.enqueue_operation(
        jobs::Operation::CopyTo(raw.clone().into()),
        [folder.join("item-0")],
        move |path, cancelled, progress| {
            permit
                .recv_timeout(Duration::from_secs(10))
                .map_err(std::io::Error::other)?;
            batch.copy_file(path, &target, cancelled, progress)
        },
    )
    .unwrap();
    job_ui::track(&app, &jobs, &Rc::new(Cell::new(false)));
    wait_for(|| jobs.snapshots()[0].phase == jobs::Phase::Running);
    source.close();
    gate.send(()).unwrap();
    wait_for(|| jobs.is_idle() && model.n_items() == 2);
    let snapshots = jobs.snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!((snapshots[0].completed, snapshots[0].failed), (1, 0));
    assert_eq!(fs::read(raw.join("item-0")).unwrap(), b"source");
    gtk::prelude::WidgetExt::activate_action(&other, "win.operations", None).unwrap();
    let completed = || {
        find(other.upcast_ref(), &|section: &gtk::Expander| {
            section.is_mapped() && section.label().as_deref() == Some("Completed (1)")
        })
    };
    wait_for(|| completed().is_some());
    completed().unwrap().set_expanded(true);
    wait_for(|| {
        find(other.upcast_ref(), &|label: &gtk::Label| {
            label.is_mapped() && label.text().contains("1 of 1 copied")
        })
        .is_some()
    });
    other.close();
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn launch_targets_preserve_native_bytes_and_validate_addresses() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let raw = OsStr::from_bytes(b"/tmp/dir://a\xff");
    assert_eq!(
        launch_folder(raw).unwrap().path().as_deref(),
        Some(Path::new(raw))
    );
    let parse = |s: &str| launch_folder(OsStr::new(s));
    let path = parse("file://localhost/tmp/a%23%FF")
        .unwrap()
        .path()
        .unwrap();
    assert_eq!(path.as_os_str().as_bytes(), b"/tmp/a#\xff");
    let file = parse("sftp://sam@[::1]:2222/Quarter Notes%23%3F").unwrap();
    assert_eq!(file.basename().unwrap(), Path::new("Quarter Notes#?"));
    assert!(file.uri().contains("[::1]:2222"));
    for bad in [
        "file://remote/tmp/a",
        "https://unknown.invalid/a",
        "smb://a:secret@host/share",
        "dav://host/path?secret",
        "file:///tmp/a#secret",
    ] {
        assert!(!parse(bad).unwrap_err().contains("secret"));
    }
    assert!(launch_folder(OsStr::from_bytes(b"sftp://a:secret@host/\xff")).is_err());
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn responsive_layout_tracks_the_viewport() {
    in_private_trash_session("tests::responsive_layout_tracks_the_viewport", |home| {
        gtk::init().unwrap();
        let app = gtk::Application::builder()
            .application_id("io.github.kochi_labs.Odyssey.ResizeTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let directory = Directory::for_folder(&gio::File::for_path(home));
        let tabs = show_browser(&app, directory, &jobs::Jobs::default());
        let window = app.active_window().unwrap();
        let widget = window.upcast_ref::<gtk::Widget>();
        let activate = |name| widget.activate_action(name, None).unwrap();
        let first = tabs.initial_page();
        wait_for(|| first.toolbar.is_mapped() && window.width() > 900);
        // Check the width *before* resizing. Window managers honor that
        // minimum, whereas set_default_size alone can bypass it.
        assert!(window.measure(gtk::Orientation::Horizontal, -1).0 <= 480);
        widget
            .activate_action("win.view", Some(&"icons".to_variant()))
            .unwrap();
        window.set_default_size(480, 520);
        wait_for(|| window.width() <= 480 && !first.places.is_active());
        activate("win.split-view");
        let row = find(widget, &|b: &gtk::Box| b.has_css_class("odyssey-split")).unwrap();
        wait_for(|| row.orientation() == gtk::Orientation::Vertical && first.content.width() > 400);
        activate("win.switch-pane");
        let second = tabs.initial_page();
        assert_ne!(first.content, second.content);
        wait_for(|| second.content.width() > 400 && second.toolbar.is_mapped());
        window.set_default_size(1040, 620);
        wait_for(|| row.orientation() == gtk::Orientation::Horizontal && window.width() > 900);
        assert!(second.toolbar.is_mapped());
        window.set_default_size(640, 530);
        wait_for(|| {
            row.orientation() == gtk::Orientation::Vertical && second.content.width() > 550
        });
        activate("win.split-view");
        assert_eq!(tabs.initial_page().content, second.content);
        window.close();
    });
}
