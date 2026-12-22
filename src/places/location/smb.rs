//! Run through scripts/samba-tests.sh. Each mount belongs to a disposable bus.
use super::*;
use crate::places::{mounts, tests::wait_for};
use std::fs;

#[test]
#[ignore = "requires scripts/samba-tests.sh"]
fn loopback_samba() {
    let Ok(port) = std::env::var("ODYSSEY_SMB_PORT") else {
        return;
    };
    let port: u16 = port.parse().unwrap();
    let user = std::env::var("ODYSSEY_SMB_USER").unwrap();
    let home = glib::home_dir();
    let password = fs::read_to_string(home.join("odyssey-smb-fixture")).unwrap();
    gtk::init().unwrap();
    let local = gio::File::for_path(&home);
    let directory = Directory::for_folder(&local);
    let location = Location::new(&directory, || {});
    let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let jobs = crate::jobs::Jobs::default();
    let _watch = mounts::install(&menu, &location, &jobs);

    let connect = |share: &str, secret: Option<&str>| {
        let account = if secret.is_none() {
            String::new()
        } else {
            format!("{user}@")
        };
        let file = remote_folder(&format!("smb://{account}127.0.0.1:{port}/{share}/")).unwrap();
        let prompt = gio::MountOperation::new();
        let user = user.clone();
        let secret = secret.map(str::to_owned);
        let attempted = Cell::new(false);
        prompt.connect_ask_password(move |op, _, _, _, _| {
            // The fixture supplies the only reply, including for guest access.
            op.stop_signal_emission_by_name("ask-password");
            if attempted.replace(true) {
                op.reply(gio::MountOperationResult::Aborted);
                return;
            }
            if let Some(password) = &secret {
                op.set_username(Some(&user));
                op.set_password(Some(password));
                op.set_domain(Some("WORKGROUP"));
            } else {
                op.set_anonymous(true);
            }
            op.set_password_save(gio::PasswordSave::Never);
            op.reply(gio::MountOperationResult::Handled);
        });
        location.request(
            file.clone(),
            check_folder(file.clone(), move || prompt, SortKey::Name),
        );
        wait_for(|| location.pending.borrow().is_none());
        assert!(!location.feedback().error.text().contains(&password));
        assert!(!directory.file().unwrap().uri().contains(&password));
        file
    };
    connect("private", Some("incorrect"));
    assert!(directory.file().unwrap().equal(&local));
    connect("denied", Some(&password));
    assert!(directory.file().unwrap().equal(&local));

    let public = connect("public", None);
    assert!(
        directory.file().unwrap().equal(&public),
        "Guest mount failed. {}",
        location.feedback().error.text()
    );
    let private = connect("private", Some(&password));
    assert!(
        directory.file().unwrap().equal(&private),
        "Account mount failed. {}",
        location.feedback().error.text()
    );
    wait_for(|| directory.is_ready() && directory.n_items() == 1);
    let first = directory.file_at(0).unwrap();
    assert_eq!(first.basename().unwrap(), Path::new("Quarter Notes"));
    let nested = first.child("旧");
    directory.open(&nested);
    wait_for(|| directory.file().unwrap().equal(&nested) && directory.is_ready());
    assert_eq!(
        directory.file_at(0).unwrap().basename().unwrap(),
        Path::new("Report #1.txt")
    );
    let context = glib::MainContext::default();
    assert!(
        context
            .block_on(
                nested
                    .child("read-only")
                    .create_future(gio::FileCreateFlags::NONE, glib::Priority::DEFAULT)
            )
            .is_err()
    );
    // The NAS changes only letter case. A refresh must preserve the new
    // spelling and escaped characters even on a case-insensitive share.
    let shared = home.join("share/Quarter Notes/旧");
    fs::rename(shared.join("Report #1.txt"), shared.join("report #1.txt")).unwrap();
    fs::write(shared.join("Second.txt"), "a much larger file").unwrap();
    directory.refresh();
    wait_for(|| directory.is_ready() && directory.n_items() == 2);
    let name = |i| directory.file_at(i).unwrap().basename().unwrap();
    assert!((0..2).any(|i| name(i) == Path::new("report #1.txt")));
    directory.sort_by(SortKey::Size);
    wait_for(|| !directory.is_reordering());
    assert_eq!(name(0), Path::new("Second.txt"));
    directory.sort_by(SortKey::Size);
    wait_for(|| !directory.is_reordering());
    assert_eq!(name(0), Path::new("report #1.txt"));
    // Opening the same subfolder in a new tab must reuse the mount.
    let retained = {
        let app = gtk::Application::builder()
            .application_id("io.github.kochi_labs.Odyssey.SambaTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let tabs = crate::show_browser(&app, Directory::for_folder(&nested), &jobs);
        let initial = tabs.initial_page();
        wait_for(|| initial.directory.is_ready());
        let window = app.windows().pop().unwrap();
        let browser = window.upcast_ref::<gtk::Widget>();
        browser.activate_action("win.new-tab", None).unwrap();
        let notebook = crate::tests::find::<gtk::Notebook>(browser, &|_| true).unwrap();
        assert_eq!(notebook.current_page(), Some(1));
        let page = notebook.nth_page(Some(1)).unwrap();
        let list = crate::tests::find::<gtk::ListView>(&page, &|w| w.has_css_class("odyssey-list"))
            .unwrap();
        let model = list.model().unwrap();
        wait_for(|| model.n_items() == 2);
        browser.activate_action("win.close-tab", None).unwrap();
        assert!(initial.directory.file().unwrap().equal(&nested));
        window.close();
        // GTK may retain window actions, controllers and models after close.
        (initial, tabs, window)
    };
    wait_for(|| crate::network::panes_on(&private).is_empty());
    directory.open(&nested.parent().unwrap());
    wait_for(|| directory.file().unwrap().equal(&first) && directory.is_ready());

    // External removal affects only panes on that share, even when another
    // share belongs to the same host. Reconnect through the same sign-in path.
    let other = Location::new(&Directory::for_folder(&local), || {});
    let _other_watch = mounts::install(&menu, &other, &jobs);
    other.open_file(public.clone());
    wait_for(|| other.directory.file().unwrap().equal(&public));
    let mount = private
        .find_enclosing_mount(gio::Cancellable::NONE)
        .unwrap();
    context
        .block_on(mount.unmount_with_operation_future(
            gio::MountUnmountFlags::NONE,
            None::<&gio::MountOperation>,
        ))
        .unwrap();
    wait_for(|| directory.file().unwrap().equal(&local));
    assert!(other.directory.file().unwrap().equal(&public));
    // A closed pane must not navigate or start a scan on a later unmount.
    assert!(retained.0.directory.file().unwrap().equal(&nested));
    drop(retained);
    connect("private", Some(&password));
    assert!(directory.file().unwrap().equal(&private));
    // Keep the guest share open on the same host while two real browser
    // windows use the private share. The fixture retains the login prompt.
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.DisconnectTest")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let left = crate::show_browser(&app, Directory::for_folder(&private), &jobs).initial_page();
    let window = app.windows().pop().unwrap();
    let widget = window.upcast_ref::<gtk::Widget>();
    let action = || {
        crate::tests::find(widget, &|button: &gtk::Button| {
            button.is_sensitive()
                && button.tooltip_text().is_some_and(|text| {
                    text.starts_with("Disconnect ") && text.contains("/private")
                })
        })
    };
    let prompt = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::MessageDialog>().ok())
            .find(|dialog| dialog.is_mapped())
    };
    let confirm = || {
        wait_for(|| action().is_some());
        action().unwrap().emit_clicked();
        wait_for(|| prompt().is_some());
        prompt().unwrap()
    };
    wait_for(|| left.directory.is_ready() && window.is_mapped());
    let operations = crate::tests::find(widget, &|b: &gtk::MenuButton| {
        b.tooltip_text().as_deref() == Some("File Operations (Ctrl+J)")
    })
    .unwrap();
    let check_blocked = || {
        wait_for(|| operations.popover().is_some_and(|p| p.is_mapped()));
        assert!(prompt().is_none());
        assert!(left.directory.status().contains("Volume in use"));
        assert!(left.directory.file().unwrap().equal(&private));
        operations.popdown();
        wait_for(|| !operations.popover().unwrap().is_mapped());
    };
    let source = nested.child("report #1.txt");
    let target = local.child("download");
    crate::network::with_queued_transfer(source.clone(), target.clone(), || {
        assert!(!crate::network::busy(&public));
        wait_for(|| action().is_some());
        action().unwrap().emit_clicked();
        check_blocked();
    });
    let pending = confirm();
    crate::network::with_queued_transfer(target, source, || {
        pending.response(gtk::ResponseType::Accept);
        check_blocked();
    });

    // The first confirmation cannot authorize a newly opened pane.
    let pending = confirm();
    assert!(pending.secondary_text().unwrap().contains("volume: 1"));
    let right = crate::show_browser(&app, Directory::for_folder(&first), &jobs).initial_page();
    wait_for(|| right.directory.is_ready());
    pending.response(gtk::ResponseType::Accept);
    wait_for(|| left.directory.status().contains("Another pane"));
    assert_eq!(crate::network::panes_on(&private).len(), 2);

    let pending = confirm();
    assert!(pending.secondary_text().unwrap().contains("volume: 2"));
    pending.response(gtk::ResponseType::Cancel);
    wait_for(|| left.directory.status() == "Disconnect cancelled.");
    assert_eq!(crate::network::panes_on(&private).len(), 2);

    confirm().response(gtk::ResponseType::Accept);
    wait_for(|| crate::network::panes_on(&local).len() == 2);
    assert!(other.directory.file().unwrap().equal(&public));
    assert!(!crate::network::busy(&private));
    // Reauthenticate once, then retry the second window's exact subfolder.
    connect("private", Some(&password));
    assert!(directory.file().unwrap().equal(&private));
    let retry = crate::tests::find(right.pane.upcast_ref(), &|b: &gtk::Button| {
        b.label().as_deref() == Some("Retry") && b.is_visible()
    })
    .unwrap();
    retry.emit_clicked();
    wait_for(|| right.directory.is_ready() && right.directory.file().unwrap().equal(&first));
    assert!(left.directory.file().unwrap().equal(&local));
    for window in app.windows() {
        window.close();
    }
    wait_for(|| crate::network::panes_on(&private).is_empty());
    other.directory.stop();
    directory.stop();
    fs::File::create_new(home.join("passed")).unwrap();
}
