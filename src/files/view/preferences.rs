//! View preferences are snapshots. Only explicit menu actions write them.
pub(crate) mod appearance;
mod grouping;

use std::{
    cell::Cell,
    fs,
    io::{self, Read, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    rc::Rc,
};

use futures_channel::mpsc;
use futures_util::{StreamExt, future::LocalBoxFuture};
use gtk::{gio, glib, prelude::*};

use super::{Layout, MAX, MIN, Mode, View};

fn folder_key(file: &gio::File) -> Option<String> {
    // Keep path bytes distinct, including non-UTF-8 names. Never store a URI.
    if !file.is_native() {
        return None;
    }
    let path = file.path()?;
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, path.as_os_str().as_bytes())
        .map(Into::into)
}

fn read_setting(path: &Path) -> Option<String> {
    // A valid entry is a short line. Reject oversized or special files
    // without letting a bad setting stall queued saves.
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut data = String::new();
    if file.take(64).read_to_string(&mut data).ok()? == 64 {
        return None;
    }
    Some(data)
}

fn read(path: &Path) -> Option<Layout> {
    let data = read_setting(path)?;
    let mut parts = data.split_whitespace();
    if parts.next()? != "v1" {
        return None;
    }
    let layout = Layout {
        mode: Mode::parse(parts.next()?)?,
        zoom: parts.next()?.parse().ok()?,
        ..Layout::default()
    };
    ((MIN..=MAX).contains(&layout.zoom) && parts.next().is_none()).then_some(layout)
}

fn save(path: &Path, layout: Layout) -> io::Result<()> {
    write_setting(path, &format!("v1 {} {}", layout.mode.key(), layout.zoom))
}

fn write_setting(path: &Path, setting: &str) -> io::Result<()> {
    let parent = path.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    // A separate atomic replacement for each key keeps independent windows
    // and processes from overwriting each other's folder choices.
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    writeln!(temp, "{setting}")?;
    temp.persist(path)?;
    Ok(())
}

// Serialize saves and subsequent opens, including across windows. All file
// access runs off GTK's main thread, once per folder change, never per row.
thread_local! {
    static QUEUE: mpsc::UnboundedSender<LocalBoxFuture<'static, ()>> = {
        let (send, mut pending) = mpsc::unbounded();
        glib::spawn_future_local(async move {
            while let Some(task) = pending.next().await {
                task.await;
            }
        });
        send
    };
}

pub(super) fn enqueue(task: impl Future<Output = ()> + 'static) {
    QUEUE.with(|queue| queue.unbounded_send(Box::pin(task)).unwrap());
}

fn report(view: &View, error: io::Error) {
    let Some(window) = view.headings.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let dialog = gtk::MessageDialog::builder()
        .transient_for(&window)
        .modal(true)
        .destroy_with_parent(true)
        .text("Could not save view preferences")
        .secondary_text(error.to_string())
        .buttons(gtk::ButtonsType::Close)
        .build();
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}

const DEFAULT: &str = "default";

fn config() -> PathBuf {
    glib::user_config_dir().join("odyssey/views")
}

pub(super) fn install(
    view: &Rc<View>,
    app: &gtk::Application,
    actions: &impl IsA<gio::ActionMap>,
    body: &gtk::Box,
    change: impl Fn(Layout) + Clone + 'static,
) {
    let Some(directory) = view.directory.upgrade() else {
        return;
    };
    grouping::install(view, &directory, app, actions);
    let menu = gio::Menu::new();
    let folder = gio::SimpleAction::new("save-folder-view", None);
    let default = gio::SimpleAction::new("save-default-view", None);
    let reset = gio::SimpleAction::new("reset-folder-view", None);
    let overridden = Rc::new(Cell::new(false));
    let restore = glib::clone!(
        #[weak]
        view,
        #[strong]
        overridden,
        move |key: Option<String>, reset: Option<gio::ApplicationHoldGuard>| {
            // Navigation and manual adjustments supersede pending reads.
            let revision = view.revision.get() + 1;
            view.revision.set(revision);
            let view = Rc::downgrade(&view);
            let overridden = overridden.clone();
            let change = change.clone();
            enqueue(async move {
                // A reset also deletes the saved override. Only discard stale reads.
                let resetting = reset.is_some();
                if !resetting && view.upgrade().is_none_or(|v| v.revision.get() != revision) {
                    return;
                }
                let result = gio::spawn_blocking(move || -> io::Result<_> {
                    let root = config();
                    if let Some(key) = key {
                        let path = root.join(key);
                        if resetting {
                            if let Err(error) = fs::remove_file(path)
                                && error.kind() != io::ErrorKind::NotFound
                            {
                                return Err(error);
                            }
                        } else if let Some(layout) = read(&path) {
                            return Ok((Some(layout), true));
                        }
                    }
                    Ok((read(&root.join(DEFAULT)), false))
                })
                .await
                .expect("view preference worker panicked");
                drop(reset);
                let Some(view) = view.upgrade() else { return };
                let (saved, local) = match result {
                    Ok(loaded) => loaded,
                    Err(error) => return report(&view, error),
                };
                if view.revision.get() != revision {
                    return;
                }
                let current = view.layout.get();
                let leaving_override = overridden.replace(local);
                // Preserve temporary choices between unconfigured folders.
                if saved.is_none() && !leaving_override && !resetting {
                    return;
                }
                let mut layout = saved.unwrap_or_default();
                layout.thumbnails = current.thumbnails;
                if layout != current {
                    change(layout);
                }
            });
        }
    );
    let update_actions = glib::clone!(
        #[weak]
        body,
        #[weak]
        folder,
        #[weak]
        reset,
        #[weak]
        default,
        move |has_key| {
            let visible = body.get_visible();
            default.set_enabled(visible);
            folder.set_enabled(visible && has_key);
            reset.set_enabled(visible && has_key);
        }
    );
    directory.watch_folder(glib::clone!(
        #[strong]
        update_actions,
        #[strong]
        restore,
        move |directory| {
            let key = directory.file().as_ref().and_then(folder_key);
            update_actions(key.is_some());
            restore(key, None);
        }
    ));
    body.connect_visible_notify(glib::clone!(
        #[weak]
        directory,
        move |_| update_actions(directory.file().as_ref().and_then(folder_key).is_some())
    ));
    reset.connect_activate(glib::clone!(
        #[weak]
        app,
        #[weak]
        directory,
        move |_, _| {
            if let Some(key) = directory.file().as_ref().and_then(folder_key) {
                restore(Some(key), Some(app.hold()));
            }
        }
    ));
    for (action, local) in [(&folder, true), (&default, false)] {
        action.connect_activate(glib::clone!(
            #[weak]
            app,
            #[weak]
            directory,
            #[weak]
            view,
            #[strong]
            overridden,
            move |_, _| {
                let key = if local {
                    let Some(key) = directory.file().as_ref().and_then(folder_key) else {
                        return;
                    };
                    key
                } else {
                    DEFAULT.to_owned()
                };
                view.revision.set(view.revision.get() + 1);
                let layout = view.layout.get();
                let view = Rc::downgrade(&view);
                let hold = app.hold();
                let overridden = overridden.clone();
                enqueue(async move {
                    let result = gio::spawn_blocking(move || save(&config().join(key), layout))
                        .await
                        .expect("view preference worker panicked");
                    match result {
                        Ok(()) if local => overridden.set(true),
                        Err(error) if let Some(view) = view.upgrade() => report(&view, error),
                        _ => {}
                    }
                    drop(hold);
                });
            }
        ));
    }
    for (action, label) in [
        (&default, "Use as Default View"),
        (&folder, "Save View for This Folder"),
        (&reset, "Reset Folder to Default"),
    ] {
        actions.add_action(action);
        menu.append(Some(label), Some(&format!("win.{}", action.name())));
    }
    view.menu.append_section(None, &menu);
}

#[cfg(test)]
mod tests {
    use std::{env, ffi::OsStr, process::Command};

    use super::*;
    use crate::{Directory, tabs::Page, tests::wait_for};

    #[test]
    fn v1_view_settings_round_trip_every_mode_and_zoom() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("setting");
        for mode in Mode::ALL {
            let key = mode.key();
            for zoom in MIN..=MAX {
                let layout = Layout {
                    mode,
                    zoom,
                    thumbnails: true,
                };
                save(&path, layout).unwrap();
                assert_eq!(
                    fs::read(&path).unwrap(),
                    format!("v1 {key} {zoom}\n").as_bytes()
                );
                assert_eq!(
                    read(&path),
                    Some(Layout {
                        thumbnails: false,
                        ..layout
                    })
                );
            }
        }
    }

    #[test]
    fn invalid_preferences_fall_back_and_paths_stay_private() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("setting");
        assert!(read(&path).is_none());
        assert!(read(root.path()).is_none());
        for data in [
            "v0 compact 1",
            "v1 other 0",
            "v1 icons 5",
            "v1 details -2",
            "v1 compact",
            "v1 icons 0 unexpected",
        ] {
            fs::write(&path, data).unwrap();
            assert!(read(&path).is_none(), "{data}");
        }
        fs::write(&path, format!("v1 icons 1{}", " ".repeat(64))).unwrap();
        assert!(read(&path).is_none());
        let key = |bytes| folder_key(&gio::File::for_path(OsStr::from_bytes(bytes))).unwrap();
        assert_ne!(key(b"/tmp/\xff"), key(b"/tmp/\xfe"));
        assert!(!key(b"/tmp/private").contains("private"));
        assert!(folder_key(&gio::File::for_uri("sftp://name@host/path")).is_none());
    }

    fn flush() {
        let done = Rc::new(Cell::new(false));
        let flag = done.clone();
        enqueue(async move { flag.set(true) });
        wait_for(|| done.get());
    }

    #[track_caller]
    fn check(page: &Page, mode: &str, zoom: i8) {
        flush();
        let layout = page.view.layout.get();
        assert_eq!((layout.mode.key(), layout.zoom), (mode, zoom));
        assert_eq!(page.actions.action_state("view"), Some(mode.to_variant()));
        assert_eq!(
            page.file_widget().is::<gtk::GridView>(),
            matches!(mode, "icons" | "gallery")
        );
        assert_eq!(page.actions.is_action_enabled("zoom-out"), zoom > MIN);
    }

    #[test]
    #[ignore = "requires a GTK display and a private session bus"]
    fn view_preferences_across_windows_and_restart() {
        const TEST: &str =
            "files::view::preferences::tests::view_preferences_across_windows_and_restart";
        const RESTART: &str = "ODYSSEY_VIEW_TEST_RESTART";
        crate::tests::in_private_trash_session(TEST, |home| {
            let a = home.join(OsStr::from_bytes(b"folder-\xff"));
            let b = home.join("second");
            fs::create_dir_all(&a).unwrap();
            fs::create_dir_all(&b).unwrap();
            use rustix::fs::inotify;
            let restart = env::var_os(RESTART).is_some();
            let reads = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
            if restart {
                for i in 0..250 {
                    fs::write(b.join(i.to_string()), []).unwrap();
                }
                // Include close events so repeated opens cannot coalesce.
                inotify::add_watch(
                    &reads,
                    config().join(DEFAULT),
                    inotify::WatchFlags::OPEN | inotify::WatchFlags::CLOSE_NOWRITE,
                )
                .unwrap();
            }
            let a = gio::File::for_path(a);
            let b = gio::File::for_path(b);
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ViewTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let jobs = crate::jobs::Jobs::default();
            let open =
                |dir| crate::show_browser(&app, Directory::for_folder(dir), &jobs).initial_page();
            let first = open(&a);
            let second = open(&b);
            let activate = |page: &Page, name| page.actions.activate_action(name, None);
            if restart {
                wait_for(|| second.directory.n_items() == 250);
                check(&first, "icons", 1);
                assert!(!first.view.layout.get().thumbnails);
                check(&second, "compact", MIN);
                let mut buffer = [std::mem::MaybeUninit::uninit(); 512];
                let mut events = inotify::Reader::new(&reads, &mut buffer);
                assert!(
                    events
                        .next()
                        .unwrap()
                        .events()
                        .contains(inotify::ReadFlags::OPEN)
                );
                assert!(
                    events
                        .next()
                        .unwrap()
                        .events()
                        .contains(inotify::ReadFlags::CLOSE_NOWRITE)
                );
                assert_eq!(events.next().unwrap_err(), rustix::io::Errno::AGAIN);
                // Both restores queue before the main context runs. The stale visit
                // must not read either the default layout or its grouping file.
                let groups = config().join("groups");
                fs::create_dir_all(&groups).unwrap();
                let setting = groups.join(folder_key(&b).unwrap());
                fs::write(&setting, "v1 none").unwrap();
                inotify::add_watch(&reads, setting, inotify::WatchFlags::OPEN).unwrap();
                first.directory.open(&b);
                first.directory.open(&a);
                check(&first, "icons", 1);
                assert_eq!(events.next().unwrap_err(), rustix::io::Errno::AGAIN);
                activate(&first, "reset-folder-view");
                check(&first, "compact", MIN);
                first.directory.open(&b);
                first.directory.open(&a);
                check(&first, "compact", MIN);
                assert!(!config().join(folder_key(&a).unwrap()).exists());
                first.directory.open(&gio::File::for_path(home));
                check(&first, "gallery", 0);
                return;
            }

            check(&first, "details", 0);
            check(&second, "details", 0);
            second
                .actions
                .activate_action("view", Some(&"compact".to_variant()));
            activate(&second, "zoom-out");
            activate(&second, "save-default-view");
            first
                .actions
                .activate_action("view", Some(&"icons".to_variant()));
            activate(&first, "zoom-in");
            activate(&first, "thumbnails");
            activate(&first, "save-folder-view");
            // A new visit sees both pending saves. The existing window keeps
            // its temporary thumbnail choice, the second window does not.
            second.directory.open(&a);
            activate(&second, "filter");
            let root = second.list.root().unwrap();
            let filter = root.focus().unwrap();
            check(&second, "icons", 1);
            assert_eq!(root.focus(), Some(filter));
            assert!(!second.view.layout.get().thumbnails);
            assert!(first.view.layout.get().thumbnails);
            second.directory.open(&b);
            check(&second, "compact", MIN);
            check(&first, "icons", 1);
            // An explicit adjustment wins over a pending folder restore.
            second.directory.open(&a);
            activate(&second, "zoom-reset");
            check(&second, "compact", 0);
            for file in [&a, &b] {
                assert_eq!(fs::read_dir(file.path().unwrap()).unwrap().count(), 0);
            }
            second.directory.open(&gio::File::for_path(home));
            second
                .actions
                .activate_action("view", Some(&"gallery".to_variant()));
            activate(&second, "zoom-reset");
            activate(&second, "save-folder-view");
            check(&second, "gallery", 0);
            for window in app.windows() {
                window.close();
            }
            let status = Command::new(env::current_exe().unwrap())
                .args(["--ignored", "--exact", TEST, "--nocapture"])
                .env(RESTART, "1")
                .status()
                .unwrap();
            assert!(status.success());
            assert!(!config().join(folder_key(&a).unwrap()).exists());
        });
    }
}
