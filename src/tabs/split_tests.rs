use super::*;
use crate::{
    jobs::Phase,
    tests::{find, wait_for},
    transfer::Action,
};
use std::{fs, sync::mpsc, time::Duration};

pub(super) fn verify(app: &gtk::Application) {
    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-split-XXXXXX")).unwrap();
    let source = root.join("left");
    let target = root.join("right");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(source.join("a"), b"new").unwrap();
    fs::write(source.join("b"), b"second").unwrap();
    fs::write(target.join("a"), b"original").unwrap();

    let jobs = Jobs::default();
    let tabs = crate::show_browser(
        app,
        Directory::for_folder(&gio::File::for_path(&source)),
        &jobs,
    );
    let window = app
        .active_window()
        .and_downcast::<gtk::ApplicationWindow>()
        .unwrap();
    let activate = |name| gtk::prelude::WidgetExt::activate_action(&window, name, None).unwrap();
    let focused = |page: &Page| {
        gtk::prelude::RootExt::focus(&window)
            .is_some_and(|w| w == *page.file_widget() || w.is_ancestor(page.file_widget()))
    };
    for (key, name) in [
        ("F3", "win.split-view"),
        ("F6", "win.switch-pane"),
        ("<Control><Alt>Return", "win.open-folder-other-pane"),
    ] {
        assert!(app.actions_for_accel(key).iter().any(|a| a == name));
    }
    assert!(!window.is_action_enabled("switch-pane"));
    let left = tabs.initial_page();
    wait_for(|| left.directory.n_items() == 2);
    activate("win.open-folder-other-pane");
    assert!(!window.is_action_enabled("switch-pane"));
    left.directory.selection_model().select_item(0, true);
    activate("win.open-folder-other-pane");
    assert!(!window.is_action_enabled("switch-pane"));
    activate("win.split-view");
    assert!(window.is_action_enabled("switch-pane"));
    assert!(left.content.has_css_class("focused-column"));
    activate("win.toggle-places");
    assert!(left.places.is_active());
    activate("win.switch-pane");
    let right = tabs.initial_page();
    assert_ne!(right.directory, left.directory);
    wait_for(|| right.directory.n_items() == 2 && focused(&right));
    let window_controls =
        |group: &gtk::Box| group.is_mapped() && group.has_css_class("od-window-buttons");
    assert!(find(left.content.upcast_ref(), &window_controls).is_none());
    assert!(find(right.toolbar.upcast_ref(), &window_controls).is_some());
    activate("win.switch-pane");
    assert!(find(left.content.upcast_ref(), &window_controls).is_some());
    activate("win.toggle-places");
    activate("win.switch-pane");
    assert_eq!(right.directory.file().unwrap().path(), Some(source.clone()));
    assert!(!left.content.has_css_class("focused-column"));
    assert!(right.content.has_css_class("focused-column"));
    assert!(right.toolbar.is_mapped() && !left.toolbar.is_mapped());
    activate("win.invert-selection");
    assert_eq!(right.directory.selection_model().selection().size(), 2);
    assert_eq!(left.directory.selection_model().selection().size(), 1);
    assert!(crate::tests::summary(left.pane.upcast_ref()).starts_with("1 of 2 selected,"));
    assert!(crate::tests::summary(right.pane.upcast_ref()).starts_with("2 of 2 selected,"));
    right.directory.set_filter_text("a");
    assert_eq!(right.directory.n_items(), 1);
    assert_eq!(left.directory.n_items(), 2);

    // Accessibility activation need not move pointer focus first.
    let pencil = find(left.pane.upcast_ref(), &|b: &gtk::Button| {
        b.tooltip_text().as_deref() == Some("Edit location (Ctrl+L)")
    })
    .unwrap();
    pencil.emit_clicked();
    assert!(find(left.pane.upcast_ref(), &|e: &gtk::Entry| e.is_mapped()).is_some());
    assert!(find(right.pane.upcast_ref(), &|e: &gtk::Entry| e.is_mapped()).is_none());
    right.file_widget().grab_focus();
    right.directory.open(&gio::File::for_path(&target));
    wait_for(|| right.directory.n_items() == 1);
    activate("win.back");
    wait_for(|| right.directory.n_items() == 2);
    left.file_widget().grab_focus();
    assert!(!window.is_action_enabled("forward"));
    assert_eq!(
        window.lookup_action("rename"),
        left.actions.lookup_action("rename")
    );
    activate("win.switch-pane");
    assert!(window.is_action_enabled("forward"));
    activate("win.forward");
    wait_for(|| right.directory.n_items() == 1);
    assert_eq!(window.title().as_deref(), Some("right"));
    activate("win.new-tab");
    assert!(!window.is_action_enabled("switch-pane"));
    assert_eq!(window.title().as_deref(), Some("right"));
    activate("win.close-tab");
    assert!(window.is_action_enabled("switch-pane") && focused(&right));

    // Cancel at review. No files are changed and background sync is opt-in.
    activate("win.sync-folders");
    let sync = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|d| d.is_visible() && d.title().as_deref() == Some("Synchronize Folders"))
    };
    wait_for(|| sync().is_some_and(|d| d.widget_for_response(gtk::ResponseType::Apply).is_some()));
    let preview_sync = sync().unwrap();
    preview_sync.response(gtk::ResponseType::Apply);
    wait_for(|| {
        preview_sync
            .widget_for_response(gtk::ResponseType::Accept)
            .is_some()
    });
    preview_sync.response(gtk::ResponseType::Cancel);
    wait_for(|| sync().is_none());
    assert!(!target.join("b").exists());
    assert_eq!(fs::read(target.join("a")).unwrap(), b"original");

    // Comparison is opt-in and dismissing its preview publishes nothing.
    activate("win.compare-folders");
    let preview = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|d| d.is_visible() && d.title().as_deref() == Some("Compare Folders"))
    };
    wait_for(|| preview().is_some());
    let dialog = preview().unwrap();
    dialog.response(gtk::ResponseType::Apply);
    wait_for(|| {
        dialog
            .widget_for_response(gtk::ResponseType::Accept)
            .is_some()
    });
    let copy = dialog
        .widget_for_response(gtk::ResponseType::Accept)
        .unwrap();
    assert!(!copy.is_sensitive());
    let choose = find(dialog.upcast_ref(), &|b: &gtk::Button| {
        b.label().as_deref() == Some("Both ways")
    })
    .unwrap();
    choose.emit_clicked();
    assert!(copy.is_sensitive());
    dialog.response(gtk::ResponseType::Cancel);
    wait_for(|| preview().is_none());
    assert!(!target.join("b").exists());
    assert!(jobs.snapshots().is_empty());

    // Clipboard and drag-and-drop use the same per-view transfer queue.
    activate("win.switch-pane");
    left.list.activate_action("transfer.copy", None).unwrap();
    activate("win.switch-pane");
    right.list.activate_action("transfer.paste", None).unwrap();
    let conflict = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
            .find(|d| {
                d.is_visible()
                    && d.text().as_deref() == Some("An item with this name already exists")
            })
    };
    wait_for(|| conflict().is_some());
    conflict().unwrap().response(gtk::ResponseType::Reject);
    let operations = find(right.toolbar.upcast_ref(), &|button: &gtk::MenuButton| {
        button.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
    })
    .unwrap();
    wait_for(|| {
        jobs.snapshots().len() == 1
            && jobs.is_idle()
            && operations.popover().is_some_and(|p| p.is_mapped())
    });
    assert_eq!(jobs.snapshots()[0].failed, 0);
    assert_eq!(jobs.snapshots()[0].skipped, 1);
    assert_eq!(fs::read(target.join("a")).unwrap(), b"original");
    assert_eq!(fs::read(source.join("a")).unwrap(), b"new");
    operations.popdown();
    wait_for(|| !operations.popover().unwrap().is_mapped());

    // Pause the worker as it reads the item, even on a fast filesystem.
    let (gate, permit) = mpsc::channel();
    let selection = left.directory.selection_model();
    selection.select_item(1, true);
    let files = left
        .directory
        .selected_paths(&selection.selection())
        .unwrap();
    jobs.enqueue_transfer(
        files.inspect(move |_| permit.recv_timeout(Duration::from_secs(10)).unwrap()),
        right.directory.file().unwrap().path().unwrap(),
        Action::Copy,
    )
    .unwrap();
    wait_for(|| jobs.snapshots()[1].phase == Phase::Running);
    let released = Rc::downgrade(&left);
    drop(left);
    activate("win.split-view");
    assert!(released.upgrade().is_none());
    assert!(!window.is_action_enabled("switch-pane"));
    assert!(focused(&right));
    gate.send(()).unwrap();
    wait_for(|| jobs.is_idle() && right.directory.n_items() == 2);
    assert_eq!(fs::read(target.join("b")).unwrap(), b"second");
    assert_eq!(right.directory.file().unwrap().path(), Some(target.clone()));
    assert!(focused(&right));
    assert!(window.is_action_enabled("back"));

    for name in [
        "win.split-view",
        "win.column-view",
        "win.split-view",
        "win.split-view",
    ] {
        activate(name);
        assert!(Rc::ptr_eq(&tabs.initial_page(), &right));
    }
    assert!(!window.is_action_enabled("switch-pane"));

    // A folder opens directly in a new split. Reusing the opposite pane
    // retains its history and never changes the source selection.
    let tab = tabs.pages.borrow()[0].clone();
    let source_page = tab.active();
    source_page.directory.open(&gio::File::for_path(&root));
    wait_for(|| source_page.directory.n_items() == 2);
    let selection = source_page.directory.selection_model();
    selection.select_all();
    activate("win.open-folder-other-pane");
    assert!(tab.split_pages().is_none());
    selection.select_item(0, true);
    activate("win.open-folder-other-pane");
    let [a, b] = tab.split_pages().unwrap();
    assert!(Rc::ptr_eq(&a, &source_page));
    wait_for(|| b.directory.n_items() == 2 && focused(&b));
    assert_eq!(b.directory.file().unwrap().path(), Some(source));
    assert!(!window.is_action_enabled("back"));
    assert!(selection.is_selected(0));

    activate("win.switch-pane");
    selection.select_item(1, true);
    let open_other = window.lookup_action("open-folder-other-pane").unwrap();
    activate("win.new-tab");
    open_other.activate(None);
    assert!(Rc::ptr_eq(&tab.active(), &a));
    assert!(!window.is_action_enabled("switch-pane"));
    activate("win.close-tab");
    activate("win.open-folder-other-pane");
    assert!(Rc::ptr_eq(&tab.active(), &b));
    wait_for(|| b.directory.n_items() == 2 && focused(&b));
    assert_eq!(b.directory.file().unwrap().path(), Some(target));
    assert_eq!(a.directory.file().unwrap().path().as_ref(), Some(&root));
    assert!(selection.is_selected(1));
    assert!(window.is_action_enabled("back"));
    activate("win.back");
    wait_for(|| b.directory.n_items() == 2);
    assert!(selection.is_selected(1));
    activate("win.split-view");
    tab.focus(&a);
    assert!(Rc::ptr_eq(&tab.active(), &b));
    assert!(focused(&b));
    window.close();
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn terminal_sessions() {
    use std::{os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

    // Supply a deterministic shell without mutating the test runner's environment.
    const FIXTURE: &str = "ODYSSEY_PANEL_FIXTURE";
    let Some(root) = std::env::var_os(FIXTURE).map(PathBuf::from) else {
        let tmp = tempfile::tempdir().unwrap();
        let shell = tmp.path().join("fixture shell");
        fs::write(
            &shell,
            r#"#!/bin/sh
[ "$#" = 0 ] || exit 42
pwd -P > cwd
echo $$ > pid
[ -f exit_now ] && exit 0
trap 'exit 0' HUP
/bin/sh -c 'echo $$ > child; exec sleep 60'
"#,
        )
        .unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "tabs::split_tests::terminal_sessions",
                "--nocapture",
            ])
            .env(FIXTURE, tmp.path())
            .env("SHELL", shell)
            .status()
            .unwrap();
        assert!(status.success(), "terminal fixture {status}");
        return;
    };
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.PanelTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let tabs = crate::show_browser(
        &app,
        Directory::for_folder(&gio::File::for_path(&root)),
        &Jobs::default(),
    );
    let window = app
        .active_window()
        .and_downcast::<gtk::ApplicationWindow>()
        .unwrap();
    assert!(
        app.actions_for_accel("<Control><Shift>o")
            .iter()
            .any(|a| a == "win.open-terminal")
    );
    assert!(!root.join("pid").exists());
    assert_eq!(
        window.lookup_action("terminal-panel").is_some(),
        cfg!(feature = "terminal-panel")
    );
    assert!(
        find(window.upcast_ref(), &|w: &gtk::Widget| w.type_().name()
            == "VteTerminal")
        .is_none()
    );
    #[cfg(feature = "terminal-panel")]
    verify_terminal(&root, &tabs, &window);
    #[cfg(not(feature = "terminal-panel"))]
    window.close();
    drop(tabs);
}

#[cfg(feature = "terminal-panel")]
fn verify_terminal(root: &std::path::Path, tabs: &Rc<Tabs>, window: &gtk::ApplicationWindow) {
    use gtk::ResponseType::{Accept, Cancel};
    use std::{
        ffi::OsStr,
        os::unix::ffi::OsStrExt,
        path::{Path, PathBuf},
    };

    #[track_caller]
    fn wait_exit(pair: &[PathBuf; 2]) {
        let start = std::time::Instant::now();
        wait_for(|| {
            if start.elapsed().as_secs() > 3 {
                let states = pair.each_ref().map(|p| {
                    fs::read_to_string(p.join("status")).ok().map(|s| {
                        s.lines()
                            .filter(|l| l.starts_with("State:") || l.starts_with("PPid:"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                });
                panic!("shell and foreground task status {states:?}");
            }
            pair.iter().all(|p| !p.exists())
        });
    }

    fn processes(cwd: &Path) -> [PathBuf; 2] {
        wait_for(|| fs::read(cwd.join("child")).is_ok_and(|v| v.ends_with(b"\n")));
        let actual = fs::read(cwd.join("cwd")).unwrap();
        assert_eq!(
            actual.strip_suffix(b"\n").unwrap(),
            cwd.canonicalize().unwrap().as_os_str().as_bytes()
        );
        let pair = ["pid", "child"].map(|name| {
            let pid = fs::read_to_string(cwd.join(name))
                .unwrap()
                .trim()
                .parse::<u32>()
                .unwrap();
            let path = PathBuf::from(format!("/proc/{pid}"));
            assert!(path.exists());
            path
        });
        wait_for(|| fs::read(pair[1].join("comm")).is_ok_and(|name| name == b"sleep\n"));
        pair
    }

    let activate = |name| gtk::prelude::WidgetExt::activate_action(window, name, None).unwrap();
    let current = || tabs.pages.borrow()[tabs.book.current_page().unwrap() as usize].clone();
    let terminal = || {
        find(current().content.upcast_ref(), &|w: &gtk::Widget| {
            w.type_().name() == "VteTerminal"
        })
    };
    let button = |name: &str| {
        find(current().content.upcast_ref(), &|b: &gtk::Button| {
            b.tooltip_text().as_deref() == Some(name)
        })
        .unwrap()
    };
    let respond = |prefix: &str, response| {
        let dialog = || {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                .find(|d| d.is_visible() && d.text().is_some_and(|s| s.starts_with(prefix)))
        };
        let started = std::time::Instant::now();
        wait_for(|| {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "expected dialog {prefix}"
            );
            dialog().is_some()
        });
        dialog().unwrap().response(response);
    };
    let folder = root.join(OsStr::from_bytes(b"quotes'\n$()\xff"));
    fs::create_dir(&folder).unwrap();
    wait_for(|| current().active().directory.is_ready());
    activate("win.split-view");
    activate("win.switch-pane");
    current()
        .active()
        .directory
        .open(&gio::File::for_path(&folder));
    wait_for(|| current().active().directory.is_ready());
    // This test runs in its own process. A hidden widget alone is insufficient
    // evidence that the dynamic loader left VTE and its dependencies dormant.
    let mapped = || {
        fs::read_to_string("/proc/self/maps")
            .unwrap()
            .contains("/libvte-2.91-gtk4.so")
    };
    assert!(
        !mapped(),
        "VTE was already mapped before the first panel request"
    );
    activate("win.terminal-panel");
    if std::env::var_os("ODYSSEY_EXPECT_NO_VTE").is_some() {
        respond("GTK4 VTE is unavailable", gtk::ResponseType::Close);
        assert!(!mapped() && terminal().is_none() && !folder.join("pid").exists());
        window.close();
        return;
    }
    assert!(mapped());
    let first = processes(&folder);
    assert!(!root.join("pid").exists());
    let original = terminal().unwrap().downgrade();
    let widget = || original.upgrade().unwrap();
    assert_eq!(current().panel.scrollback_lines(), 10_000);
    assert!(widget().is_focus());
    let keys = window
        .observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|o| o.downcast::<gtk::EventControllerKey>().ok())
        .find(|k| k.name().as_deref() == Some("odyssey-terminal"))
        .unwrap();
    let focus_files = || {
        keys.emit_by_name::<bool>(
            "key-pressed",
            &[
                &gtk::gdk::Key::F6,
                &0u32,
                &(gtk::gdk::ModifierType::SHIFT_MASK | gtk::gdk::ModifierType::CONTROL_MASK),
            ],
        )
    };
    assert!(focus_files());
    assert!(!widget().is_focus());
    assert!(!focus_files());
    widget().grab_focus();
    // The shell can publish its PID before VTE delivers the spawn callback.
    wait_for(|| current().panel.ready_for_input());
    widget().clipboard().set_text("first line\nsecond line");
    widget().emit_by_name::<()>("paste-clipboard", &[]);
    respond("Paste multiple lines", Cancel);
    button("Hide Terminal").emit_clicked();
    assert!(!widget().is_mapped());
    activate("win.switch-pane");
    activate("win.column-view");
    activate("win.column-view");
    assert_eq!(
        current()
            .active()
            .directory
            .file()
            .unwrap()
            .path()
            .as_deref(),
        Some(root)
    );
    activate("win.terminal-panel");
    assert_eq!(terminal(), Some(widget()));
    assert_eq!(processes(&folder), first);
    button("Restart Here").emit_clicked();
    respond("End 1 terminal", Cancel);
    assert_eq!(terminal(), Some(widget()));
    assert!(!root.join("pid").exists());

    activate("win.new-tab");
    assert!(terminal().is_none());
    activate("win.terminal-panel");
    let second = processes(root);
    assert_ne!(first, second);
    activate("win.terminal-panel");
    window.close();
    respond("End 2 terminal", Cancel);
    assert_eq!(tabs.book.n_pages(), 2);
    assert!(first.iter().chain(&second).all(|p| p.exists()));
    activate("win.close-tab");
    respond("End 1 terminal", Accept);
    wait_exit(&second);
    assert_eq!(terminal(), Some(widget()));
    fs::remove_file(root.join("child")).unwrap();
    activate("win.reopen-tab");
    assert!(terminal().is_none());
    activate("win.close-tab");
    assert_eq!(tabs.book.n_pages(), 1);

    fs::write(root.join("exit_now"), []).unwrap();
    button("Restart Here").emit_clicked();
    respond("End 1 terminal", Accept);
    wait_exit(&first);
    wait_for(|| {
        find(current().content.upcast_ref(), &|l: &gtk::Label| {
            l.text() == "Shell exited"
        })
        .is_some()
    });
    fs::remove_file(root.join("exit_now")).unwrap();
    button("Restart Here").emit_clicked();
    if std::env::var_os("ODYSSEY_PANEL_STRESS").is_some() {
        let descriptors = || fs::read_dir("/proc/self/fd").unwrap().count();
        let before = descriptors();
        for _ in 0..100 {
            let pair = processes(root);
            let closing = terminal().unwrap().downgrade();
            activate("win.terminal-panel");
            activate("win.terminal-panel");
            assert_eq!(processes(root), pair);
            button("Close Terminal").emit_clicked();
            respond("End 1 terminal", Accept);
            wait_for(|| closing.upgrade().is_none());
            wait_exit(&pair);
            assert!(terminal().is_none());
            fs::remove_file(root.join("child")).unwrap();
            activate("win.terminal-panel");
        }
        let after = descriptors();
        eprintln!("100 panel cycles, open descriptors {before} -> {after}");
        assert!(after <= before + 4);
    }
    let restarted = processes(root);
    let last = terminal().unwrap().downgrade();
    window.close();
    respond("End 1 terminal", Accept);
    wait_for(|| last.upgrade().is_none());
    wait_exit(&restarted);
    assert!(!window.is_visible());
}
