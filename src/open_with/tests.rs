use super::*;
use std::{
    env,
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[test]
#[ignore = "uses a private D-Bus session and application registry"]
fn one_time_handler_keeps_default_and_checks_for_removal() {
    // GIO caches XDG directories. Reuse the isolated process used by the
    // desktop Trash tests so the user's applications are never modified.
    crate::tests::in_private_trash_session(
        "open_with::tests::one_time_handler_keeps_default_and_checks_for_removal",
        check_handler,
    );
}

fn check_handler(home: &Path) {
    let apps = PathBuf::from(env::var_os("XDG_DATA_HOME").unwrap()).join("applications");
    fs::create_dir_all(&apps).unwrap();
    let script = home.join("capture");
    fs::write(&script, r#"printf %s "$1" > "$HOME/received""#).unwrap();
    for (id, exec) in [
        ("default", "/bin/true %f".to_owned()),
        ("alternate", format!("/bin/sh \"{}\" %f", script.display())),
    ] {
        fs::write(
            apps.join(format!("odyssey-{id}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName={id}\nExec={exec}\nMimeType=text/plain;\n"
            ),
        )
        .unwrap();
    }
    fs::write(
        apps.join("mimeinfo.cache"),
        "[MIME Cache]\ntext/plain=odyssey-default.desktop;odyssey-alternate.desktop;\n",
    )
    .unwrap();
    let config = PathBuf::from(env::var_os("XDG_CONFIG_HOME").unwrap());
    fs::write(
        config.join("mimeapps.list"),
        "[Default Applications]\ntext/plain=odyssey-default.desktop;\n",
    )
    .unwrap();

    let path = home.join(OsStr::from_bytes(b"with spaces \xff.txt"));
    fs::write(&path, b"test").unwrap();
    let file = gio::File::for_path(&path);
    let context = glib::MainContext::default();
    let info = context.block_on(regular_file(&file)).unwrap();
    let content = info.content_type().unwrap();
    let default_id = || {
        gio::AppInfo::default_for_type(&content, false)
            .unwrap()
            .id()
            .unwrap()
    };
    assert_eq!(default_id(), "odyssey-default.desktop");
    let alternate = gio::AppInfo::all_for_type(&content)
        .into_iter()
        .find(|app| app.id().as_deref() == Some("odyssey-alternate.desktop"))
        .unwrap();
    let launch = || {
        context.block_on(launch(
            &file,
            &info,
            &alternate,
            &gio::AppLaunchContext::new(),
        ))
    };
    launch().unwrap();
    let received = home.join("received");
    let end = Instant::now() + Duration::from_secs(5);
    while fs::read(&received).unwrap_or_default() != path.as_os_str().as_bytes() {
        assert!(
            Instant::now() < end,
            "handler did not receive the exact original path"
        );
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(default_id(), "odyssey-default.desktop");
    fs::remove_file(&path).unwrap();
    assert!(launch().unwrap_err().matches(gio::IOErrorEnum::NotFound));
}

#[test]
#[ignore = "uses GTK and a private D-Bus session and application registry"]
fn multiple_documents_use_default_handlers_and_keep_the_selection() {
    crate::tests::in_private_trash_session(
        "open_with::tests::multiple_documents_use_default_handlers_and_keep_the_selection",
        check_documents,
    );
}

fn register_handlers(home: &Path) {
    let apps = PathBuf::from(env::var_os("XDG_DATA_HOME").unwrap()).join("applications");
    fs::create_dir_all(&apps).unwrap();
    let script = home.join("capture");
    fs::write(&script, r#"printf '%s\0' "$2" >> "$HOME/$1""#).unwrap();
    let mut defaults = String::new();
    for (id, mime) in [("pdf", "application/pdf"), ("text", "text/plain")] {
        fs::write(
            apps.join(format!("odyssey-{id}.desktop")),
            format!(
                "[Desktop Entry]\nType=Application\nName={id}\nExec=/bin/sh \"{}\" {id} %f\nMimeType={mime};\n",
                script.display()
            ),
        )
        .unwrap();
        defaults.push_str(&format!("{mime}=odyssey-{id}.desktop;\n"));
    }
    fs::write(
        apps.join("mimeinfo.cache"),
        format!("[MIME Cache]\n{defaults}"),
    )
    .unwrap();
    let config = PathBuf::from(env::var_os("XDG_CONFIG_HOME").unwrap());
    fs::write(
        config.join("mimeapps.list"),
        format!("[Default Applications]\n{defaults}"),
    )
    .unwrap();
}

fn check_documents(home: &Path) {
    use crate::tests::{find, wait_for};
    use gtk::gdk;
    register_handlers(home);
    let root = home.join("documents");
    fs::create_dir(&root).unwrap();
    let pdfs = [root.join("one 100% #1.pdf"), root.join("two.pdf")];
    let text = [
        root.join(OsStr::from_bytes(b"raw-\xff.txt")),
        root.join("last.txt"),
    ];
    let removed = root.join("deleted.txt");
    let replaced = root.join("replaced.txt");
    for file in &pdfs {
        fs::write(file, b"%PDF-1.4\n%%EOF\n").unwrap();
    }
    for file in [&text[0], &text[1], &removed, &replaced] {
        fs::write(file, b"document").unwrap();
    }

    gtk::init().unwrap();
    for (mime, id) in [
        ("application/pdf", "odyssey-pdf.desktop"),
        ("text/plain", "odyssey-text.desktop"),
    ] {
        assert_eq!(
            gio::AppInfo::default_for_type(mime, false)
                .unwrap()
                .id()
                .as_deref(),
            Some(id)
        );
    }
    let directory = crate::Directory::for_folder(&gio::File::for_path(&root));
    let model = directory.selection_model();
    let list = gtk::ListView::new(Some(model.clone()), None::<gtk::ListItemFactory>);
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| item.set_child(Some(&gtk::Label::new(Some("Document")))));
    let hidden = gtk::ToggleButton::new();
    crate::context_menu::install(
        &list,
        &factory,
        &directory,
        &hidden,
        &crate::jobs::Jobs::default(),
    );
    list.set_factory(Some(&factory));
    let window = gtk::Window::builder().child(&list).build();
    window.present();
    wait_for(|| model.n_items() == 6 && list.grab_focus() && list.focus_child().is_some());
    let key = |key: gdk::Key| {
        assert!(
            list.observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
                .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
                .any(|keys| keys.emit_by_name::<bool>(
                    "key-pressed",
                    &[&key, &0u32, &gdk::ModifierType::empty()]
                ))
        );
    };
    let message = || {
        let visible = || {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::MessageDialog>().ok())
                .find(|d| d.is_visible())
        };
        wait_for(|| visible().is_some());
        visible().unwrap()
    };

    model.select_all();
    key(gdk::Key::Return);
    let dialog = message();
    assert_eq!(dialog.text().as_deref(), Some("Open 6 documents?"));
    dialog.response(gtk::ResponseType::Cancel);
    wait_for(|| !dialog.is_visible());
    assert_eq!(model.selection().size(), 6);
    assert!(!home.join("pdf").exists() && !home.join("text").exists());

    window.present();
    wait_for(|| window.is_active() && list.grab_focus());
    key(gdk::Key::Menu);
    let menu = find(list.upcast_ref(), &|popup: &gtk::PopoverMenu| {
        popup.is_visible()
    })
    .unwrap();
    let open = find(menu.upcast_ref(), &|item: &gtk::Widget| {
        item.property::<gtk::AccessibleRole>("accessible-role") == gtk::AccessibleRole::MenuItem
            && find(item, &|label: &gtk::Label| label.text() == "Open").is_some()
    })
    .unwrap();
    assert!(open.activate());
    let dialog = message();
    assert_eq!(dialog.text().as_deref(), Some("Open 6 documents?"));

    // Move the rows and replace an item during confirmation. Only the
    // surviving original documents should reach their respective handlers.
    fs::remove_file(&removed).unwrap();
    fs::write(home.join("replacement"), b"new").unwrap();
    fs::rename(home.join("replacement"), &replaced).unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    wait_for(|| directory.file_at(0).unwrap().path() == Some(root.join("folder")));
    dialog.response(gtk::ResponseType::Accept);
    wait_for(|| !dialog.is_visible());
    let report = message();
    assert!(
        find(report.upcast_ref(), &|label: &gtk::Label| {
            label.text().contains("deleted.txt") && label.text().contains("replaced.txt")
        })
        .is_some()
    );
    report.response(gtk::ResponseType::Close);
    let received = |handler: &str| {
        let mut paths = fs::read(home.join(handler))
            .unwrap_or_default()
            .split(|byte| *byte == 0)
            .filter(|bytes| !bytes.is_empty())
            .map(|bytes| PathBuf::from(OsStr::from_bytes(bytes)))
            .collect::<Vec<_>>();
        paths.sort();
        paths
    };
    for (handler, mut expected) in [("pdf", pdfs.clone()), ("text", text.clone())] {
        wait_for(|| received(handler).len() >= 2);
        expected.sort();
        assert_eq!(received(handler), expected);
    }

    let mut survivors = directory
        .selected_paths(&model.selection())
        .unwrap()
        .collect::<Vec<_>>();
    let mut expected = [pdfs.clone(), text].concat();
    survivors.sort();
    expected.sort();
    assert_eq!(survivors, expected);

    model.select_all();
    key(gdk::Key::KP_Enter);
    let report = message();
    assert!(
        find(report.upcast_ref(), &|label: &gtk::Label| label
            .text()
            .contains("Select only regular files"))
        .is_some()
    );
    report.response(gtk::ResponseType::Close);
    assert_eq!(model.selection().size(), 6);
    // Enter opens a small selection immediately, once per document.
    model.unselect_all();
    for position in 0..model.n_items() {
        if pdfs.contains(&directory.file_at(position).unwrap().path().unwrap()) {
            model.select_item(position, false);
        }
    }
    key(gdk::Key::Return);
    wait_for(|| received("pdf").len() >= 4);
    let mut expected = [pdfs.clone(), pdfs].concat();
    expected.sort();
    assert_eq!(received("pdf"), expected);
    assert_eq!(model.selection().size(), 2);

    for number in 0..101 {
        fs::write(root.join(format!("{number}.txt")), b"document").unwrap();
    }
    wait_for(|| model.n_items() == 107);
    model.select_range(1, 101, true);
    key(gdk::Key::Return);
    let report = message();
    assert!(
        find(report.upcast_ref(), &|label: &gtk::Label| label
            .text()
            .contains("at most 100"))
        .is_some()
    );
    report.response(gtk::ResponseType::Close);
    assert_eq!(model.selection().size(), 101);
    window.close();
}

#[test]
fn one_time_launch_and_download_reject_replaced_or_changed_files() {
    let old = gio::FileInfo::new();
    old.set_attribute_string("id::file", "old");
    old.set_attribute_string("etag::value", "revision-1");
    let new = old.dup();
    assert!(check_revision(&old, &new).is_ok());
    new.set_attribute_string("etag::value", "revision-2");
    assert!(check_revision(&old, &new).is_err());
    new.set_attribute_string("etag::value", "revision-1");
    new.set_attribute_string("id::file", "replaced");
    assert!(check_revision(&old, &new).is_err());
}
