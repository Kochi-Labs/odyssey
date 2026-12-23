use super::*;
use crate::tests::{in_private_trash_session, wait_for};
use gtk::gio;
use std::fs;

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn file_shortcuts_respect_editors_and_review_the_exact_redo() {
    in_private_trash_session(
        "undo::ui::tests::file_shortcuts_respect_editors_and_review_the_exact_redo",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.UndoTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let window = gtk::ApplicationWindow::new(&app);
            let jobs = Jobs::default();
            install(&window, &jobs);
            let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let entry = gtk::Entry::new();
            let undo = button(&jobs);
            let redo = redo_button(&jobs);
            content.append(&entry);
            content.append(&undo.widget);
            content.append(&redo.widget);
            window.set_child(Some(&content));
            window.present();
            let keys = window
                .observe_controllers()
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|o| o.downcast::<gtk::EventControllerKey>().ok())
                .find(|k| k.name().as_deref() == Some("odyssey-history"))
                .unwrap();
            let press = |redo: bool| {
                let (key, mods) = if redo {
                    (
                        gdk::Key::Z,
                        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
                    )
                } else {
                    (gdk::Key::z, gdk::ModifierType::CONTROL_MASK)
                };
                keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &mods])
            };
            let review = || {
                let screens = gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .filter(|d| d.is_visible() && d.widget_name() == REVIEW)
                    .collect::<Vec<_>>();
                assert_eq!(screens.len(), 1);
                screens.into_iter().next().unwrap()
            };
            let original = home.join("original");
            let renamed = home.join("renamed");
            fs::write(&original, b"data").unwrap();
            jobs.remember(Batch::rename(original.clone(), renamed.clone()).unwrap());
            undo.update(&jobs);
            redo.update(&jobs);
            assert!(!redo.widget.is_sensitive());
            // Reopening Operations must never expose the previous batch,
            // even before its asynchronous queue subscription wakes up.
            wait_for(|| undo.widget.is_mapped());
            undo.widget.set_visible(false);
            let other = home.join("other");
            let latest = home.join("latest");
            fs::write(&other, b"other").unwrap();
            jobs.remember(Batch::rename(other.clone(), latest.clone()).unwrap());
            undo.widget.set_visible(true);
            wait_for(|| undo.widget.is_mapped());
            undo.widget.emit_clicked();
            let dialog = review();
            let details = jobs.latest_undo().unwrap().details();
            assert!(details.contains("latest"));
            assert!(
                crate::tests::find(dialog.upcast_ref(), &|label: &gtk::Label| label.text()
                    == details)
                .is_some()
            );
            dialog.response(gtk::ResponseType::Reject);
            undo.update(&jobs);
            assert!(entry.grab_focus());
            assert!(!press(false));
            assert!(undo.widget.grab_focus());
            assert!(press(false));
            undo.widget.emit_clicked();
            assert!(renamed.exists());
            review().response(gtk::ResponseType::Accept);
            wait_for(|| jobs.is_idle());
            assert!(original.exists());

            redo.update(&jobs);
            assert!(redo.widget.is_sensitive());
            assert!(entry.grab_focus());
            assert!(!press(true));
            assert!(redo.widget.grab_focus());
            assert!(press(true));
            review().response(gtk::ResponseType::Cancel);
            assert!(original.exists());
            redo.widget.emit_clicked();
            review().response(gtk::ResponseType::Accept);
            wait_for(|| jobs.is_idle());
            assert_eq!(fs::read(&renamed).unwrap(), b"data");
            assert!(!original.exists());
            redo.update(&jobs);
            assert!(!redo.widget.is_sensitive());

            undo.update(&jobs);
            undo.widget.emit_clicked();
            review().response(gtk::ResponseType::Accept);
            wait_for(|| jobs.is_idle());
            redo.update(&jobs);
            redo.widget.emit_clicked();
            review().response(gtk::ResponseType::Reject);
            assert!(jobs.latest_redo().is_none());
            assert_eq!(fs::read(&original).unwrap(), b"data");
            assert!(!renamed.exists());
            window.close();
        },
    );
}
