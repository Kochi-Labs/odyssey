use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};

use gtk::{gdk, gio, glib, prelude::*};

use crate::Directory;

fn local_path(text: &str, home: &Path) -> Option<PathBuf> {
    let path = Path::new(text);
    if path.is_absolute() {
        Some(path.into())
    } else {
        path.strip_prefix("~").ok().map(|part| home.join(part))
    }
}

// Typed locations and bookmarks use the same check. Only a successful
// open reaches Directory (and therefore the existing navigation history).
pub(crate) struct Location {
    pub label: gtk::Label,
    entry: gtk::Entry,
    error: gtk::Label,
    list: gtk::ListView,
    pub directory: Directory,
    pending: RefCell<Option<gio::Cancellable>>,
}

impl Drop for Location {
    fn drop(&mut self) {
        if let Some(task) = self.pending.take() {
            task.cancel();
        }
    }
}

impl Location {
    pub fn new(directory: &Directory, list: &gtk::ListView) -> Rc<Self> {
        let location = Rc::new(Self {
            label: gtk::Label::builder()
                .xalign(0.0)
                .selectable(true)
                .single_line_mode(true)
                .css_classes(["odyssey-path"])
                .ellipsize(gtk::pango::EllipsizeMode::Start)
                .build(),
            entry: gtk::Entry::builder()
                .placeholder_text("Enter a folder path, e.g. ~/Downloads")
                .tooltip_text("Folder location (Ctrl+L)")
                .visible(false)
                .build(),
            error: gtk::Label::builder()
                .visible(false)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .css_classes(["error"])
                .build(),
            directory: directory.clone(),
            list: list.clone(),
            pending: RefCell::default(),
        });
        directory.connect_file_notify(glib::clone!(
            #[weak]
            location,
            move |_| location.dismiss()
        ));
        location.entry.connect_changed(glib::clone!(
            #[weak]
            location,
            move |_| location.cancel()
        ));
        location.entry.connect_activate(glib::clone!(
            #[weak]
            location,
            move |entry| {
                if let Some(path) = local_path(&entry.text(), &glib::home_dir()) {
                    location.open(&path);
                } else {
                    location
                        .show_error("Use an absolute path or start with ~/ for your home folder.");
                }
            }
        ));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            location,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key != gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                location.dismiss();
                location.list.grab_focus();
                glib::Propagation::Stop
            }
        ));
        location.entry.add_controller(keys);
        location
    }

    pub fn append_to(&self, heading: &gtk::Box) {
        heading.append(&self.label);
        heading.append(&self.entry);
        heading.append(&self.error);
    }

    pub fn action(self: &Rc<Self>) -> gio::SimpleAction {
        let edit = gio::SimpleAction::new("location", None);
        let location = self.clone();
        edit.connect_activate(move |_, _| {
            location.cancel();
            // Never submit a lossy display name as an actual path.
            let path = location.directory.file().and_then(|f| f.path());
            location
                .entry
                .set_text(path.as_deref().and_then(Path::to_str).unwrap_or(""));
            location.label.hide();
            location.entry.set_visible(true);
            location.entry.grab_focus();
            location.entry.select_region(0, -1);
        });
        edit
    }

    fn cancel(&self) {
        if let Some(task) = self.pending.take() {
            task.cancel();
        }
        self.error.hide();
    }

    fn dismiss(&self) {
        self.cancel();
        self.entry.hide();
        self.label.set_visible(true);
    }

    fn show_error(&self, message: &str) {
        self.error.set_label(message);
        self.error.set_visible(true);
    }

    pub fn open(self: &Rc<Self>, path: &Path) {
        self.cancel();
        let file = gio::File::for_path(path);
        let task = gio::Cancellable::new();
        self.pending.replace(Some(task.clone()));
        // Open the directory asynchronously without iterating its entries.
        file.enumerate_children_async(
            gio::FILE_ATTRIBUTE_STANDARD_NAME,
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
            Some(&task),
            glib::clone!(
                #[weak(rename_to = location)]
                self,
                #[strong]
                task,
                #[strong]
                file,
                move |result| {
                    if task.is_cancelled() {
                        return;
                    }
                    location.pending.take();
                    if let Err(error) = result {
                        location
                            .show_error(&format!("Could not open {}. {error}", file.parse_name()));
                        return;
                    }
                    location.dismiss();
                    location.directory.open(&file);
                    location.list.grab_focus();
                }
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_paths_preserve_spaces_and_expand_only_a_leading_tilde_component() {
        let home = Path::new("/home/test user");
        for (input, expected) in [
            ("~", "/home/test user"),
            ("~/a b", "/home/test user/a b"),
            ("~//foo", "/home/test user/foo"),
            ("/tmp/ a b ", "/tmp/ a b "),
            ("/", "/"),
        ] {
            assert_eq!(
                local_path(input, home).as_deref(),
                Some(Path::new(expected))
            );
        }
        for invalid in ["", "relative", "~other", "file:///tmp", "trash:///"] {
            assert!(local_path(invalid, home).is_none());
        }
    }
}
