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
    mounts::install(&menu, &location, &jobs);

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
        assert!(!location.error.text().contains(&password));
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
        location.error.text()
    );
    let private = connect("private", Some(&password));
    assert!(
        directory.file().unwrap().equal(&private),
        "Account mount failed. {}",
        location.error.text()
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
    fs::write(home.join("share/Quarter Notes/旧/Second.txt"), "updated").unwrap();
    directory.refresh();
    wait_for(|| directory.n_items() == 2);
    directory.sort_by(SortKey::Size);
    directory.open(&nested.parent().unwrap());
    wait_for(|| directory.file().unwrap().equal(&first) && directory.is_ready());

    // External removal affects only panes on that share, even when another
    // share belongs to the same host. Reconnect through the same sign-in path.
    let other = Location::new(&Directory::for_folder(&local), || {});
    mounts::install(&menu, &other, &jobs);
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
    connect("private", Some(&password));
    assert!(directory.file().unwrap().equal(&private));
    let window = gtk::Window::builder().child(&menu).build();
    window.present();
    crate::network::watch(&directory);
    crate::network::watch(&other.directory);
    other.open_file(first);
    wait_for(|| crate::network::panes_on(&private) == 2);
    let action = || {
        crate::tests::find(menu.upcast_ref(), &|button: &gtk::Button| {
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
    for response in [gtk::ResponseType::Cancel, gtk::ResponseType::Accept] {
        wait_for(|| action().is_some());
        action().unwrap().emit_clicked();
        wait_for(|| prompt().is_some());
        let confirm = prompt().unwrap();
        assert!(confirm.secondary_text().unwrap().contains("volume: 2"));
        confirm.response(response);
        wait_for(|| prompt().is_none());
        if response == gtk::ResponseType::Cancel {
            assert_eq!(crate::network::panes_on(&private), 2);
        }
    }
    wait_for(|| crate::network::panes_on(&local) == 2);
    window.close();
    other.directory.stop();
    directory.stop();
    fs::File::create_new(home.join("passed")).unwrap();
}
