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
    activate("win.switch-pane");
    let right = tabs.initial_page();
    assert_ne!(right.directory, left.directory);
    wait_for(|| right.directory.n_items() == 2 && focused(&right));
    assert_eq!(right.directory.file().unwrap().path(), Some(source.clone()));
    assert!(!left.content.has_css_class("focused-column"));
    assert!(right.content.has_css_class("focused-column"));
    assert!(right.toolbar.is_mapped() && !left.toolbar.is_mapped());
    activate("win.invert-selection");
    assert_eq!(right.directory.selection_model().selection().size(), 2);
    assert_eq!(left.directory.selection_model().selection().size(), 1);
    right.directory.set_filter_text("a");
    assert_eq!(right.directory.n_items(), 1);
    assert_eq!(left.directory.n_items(), 2);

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

    // Clipboard and drag-and-drop use the same per-view transfer queue.
    activate("win.switch-pane");
    left.list.activate_action("transfer.copy", None).unwrap();
    activate("win.switch-pane");
    right.list.activate_action("transfer.paste", None).unwrap();
    let operations = find(right.toolbar.upcast_ref(), &|button: &gtk::MenuButton| {
        button.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
    })
    .unwrap();
    wait_for(|| {
        jobs.snapshots().len() == 1
            && jobs.is_idle()
            && operations.popover().is_some_and(|p| p.is_mapped())
    });
    assert_eq!(jobs.snapshots()[0].failed, 1);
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
