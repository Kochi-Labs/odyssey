use std::{
    fs::{self, File},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    rc::Rc,
};

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::{gio, glib, prelude::*};

use super::Location;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Bookmark {
    uri: String,
    name: String,
}

enum Edit {
    Add(Bookmark),
    Rename(String, String),
    Move(String, isize),
    Remove(String),
}

// Preserve the URI even when GVfs also exposes a session-specific FUSE path.
// Opening a bookmark is the only step that can initiate a connection.
fn target(uri: &str) -> io::Result<gio::File> {
    if uri.starts_with("file:///") {
        return Ok(gio::File::for_uri(uri));
    }
    super::remote_folder(uri).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn pinned(file: &gio::File) -> Option<Bookmark> {
    let uri = file.uri();
    let name = if file.is_native() {
        glib::filename_display_basename(file.path()?).to_string()
    } else {
        super::remote_folder(&uri).ok()?;
        file.basename()
            .filter(|base| base.file_name().is_some())
            .map_or_else(
                || uri.to_string(),
                |base| glib::filename_display_name(base).to_string(),
            )
    };
    Some(Bookmark {
        uri: uri.into(),
        name,
    })
}

fn read(path: &Path) -> io::Result<Vec<Bookmark>> {
    let data = match fs::read_to_string(path) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error),
    };
    let file = glib::KeyFile::new();
    file.load_from_data(&data, glib::KeyFileFlags::NONE)
        .map_err(io::Error::other)?;
    file.groups()
        .iter()
        .map(|group| {
            let uri = file.string(group, "uri").map_err(io::Error::other)?;
            let name = file.string(group, "name").map_err(io::Error::other)?;
            target(&uri)?;
            Ok(Bookmark {
                uri: uri.into(),
                name: name.into(),
            })
        })
        .collect()
}

fn save(path: &Path, edit: Edit) -> io::Result<Vec<Bookmark>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())?;
    // Other Odyssey processes can update Places too. Lock a stable sibling
    // across the read/modify/replace so independent edits survive each other.
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut books = read(path)?;
    match edit {
        Edit::Add(book) => {
            target(&book.uri)?;
            if !books.iter().any(|b| b.uri == book.uri) {
                books.push(book);
            }
        }
        Edit::Rename(target, name) => {
            let book = books
                .iter_mut()
                .find(|b| b.uri == target)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Bookmark was removed"))?;
            book.name = name;
        }
        Edit::Move(target, offset) => {
            if let Some(from) = books.iter().position(|b| b.uri == target)
                && let Some(to) = from
                    .checked_add_signed(offset)
                    .filter(|&to| to < books.len())
            {
                books.swap(from, to);
            }
        }
        Edit::Remove(target) => books.retain(|b| b.uri != target),
    }
    let file = glib::KeyFile::new();
    for (index, book) in books.iter().enumerate() {
        let group = index.to_string();
        file.set_string(&group, "uri", &book.uri);
        file.set_string(&group, "name", &book.name);
    }
    gio::File::for_path(path)
        .replace_contents(
            file.to_data().as_bytes(),
            None,
            false,
            gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
            gio::Cancellable::NONE,
        )
        .map_err(io::Error::other)?;
    Ok(books)
}

// All sidebars share a single model. Serialize edits off the GUI thread
// and hold the application until the last requested write completes.
struct Bookmarks {
    model: gio::ListStore,
    edits: mpsc::UnboundedSender<(Edit, gio::ApplicationHoldGuard)>,
}

impl Bookmarks {
    fn new(path: PathBuf) -> Self {
        let model = gio::ListStore::new::<glib::BoxedAnyObject>();
        let (edits, mut pending) = mpsc::unbounded();
        let view = model.clone();
        glib::spawn_future_local(async move {
            let mut next = None;
            loop {
                let path = path.clone();
                let (change, hold) = next.take().unzip();
                let result = gio::spawn_blocking(move || match change {
                    Some(edit) => save(&path, edit),
                    None => read(&path),
                })
                .await
                .expect("bookmark worker panicked");
                match result {
                    Ok(books) => {
                        let items: Vec<_> = books
                            .into_iter()
                            .map(|b| glib::BoxedAnyObject::new(Ok::<_, String>(b)))
                            .collect();
                        view.splice(0, view.n_items(), &items);
                    }
                    Err(error) => {
                        if view
                            .item(0)
                            .and_downcast::<glib::BoxedAnyObject>()
                            .is_some_and(|item| item.borrow::<Result<Bookmark, String>>().is_err())
                        {
                            view.remove(0);
                        }
                        view.insert(
                            0,
                            &glib::BoxedAnyObject::new(Err::<Bookmark, _>(error.to_string())),
                        );
                    }
                }
                drop(hold);
                next = pending.next().await;
                if next.is_none() {
                    break;
                }
            }
        });
        Self { model, edits }
    }

    fn submit(&self, edit: Edit, window: &gtk::Window) {
        if let Some(app) = window.application() {
            let _ = self.edits.unbounded_send((edit, app.hold()));
        }
    }
}

thread_local! {
    static BOOKMARKS: Bookmarks = Bookmarks::new(glib::user_config_dir().join("odyssey/bookmarks.ini"));
}

pub(super) fn install(menu: &gtk::Box, location: &Rc<Location>) {
    let add = super::place_button("Pin Folder", "bookmark-new-symbolic");
    location.directory.watch_folder(glib::clone!(
        #[weak]
        add,
        move |directory| add.set_sensitive(
            directory
                .file()
                .is_some_and(|f| f.is_native() || super::remote_folder(&f.uri()).is_ok())
        )
    ));
    add.connect_clicked(glib::clone!(
        #[weak]
        location,
        move |button| {
            let Some(window) = button.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let Some(book) = location.directory.file().as_ref().and_then(pinned) else {
                return;
            };
            BOOKMARKS.with(|books| books.submit(Edit::Add(book), &window));
        }
    ));
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["odyssey-bookmarks"])
        .build();
    let location = location.clone();
    BOOKMARKS.with(|books| {
        list.bind_model(Some(&books.model), move |item| {
            let item = item.downcast_ref::<glib::BoxedAnyObject>().unwrap();
            match &*item.borrow::<Result<Bookmark, String>>() {
                Ok(book) => bookmark_row(&location, book).upcast(),
                Err(message) => gtk::Label::builder()
                    .label(format!("Bookmarks unavailable. {message}"))
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .max_width_chars(16)
                    .build()
                    .upcast(),
            }
        });
    });
    menu.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    menu.append(&add);
    menu.append(&list);
}

fn bookmark_row(location: &Rc<Location>, book: &Bookmark) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let file = gio::File::for_uri(&book.uri);
    let open = gtk::Button::builder()
        .child(
            &gtk::Label::builder()
                .label(&book.name)
                .xalign(0.0)
                .single_line_mode(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(12)
                .build(),
        )
        .tooltip_text(if file.is_native() {
            file.parse_name()
        } else {
            file.uri()
        })
        .hexpand(true)
        .css_classes(["odyssey-place"])
        .build();
    open.connect_clicked(glib::clone!(
        #[weak]
        location,
        move |_| location.open_file(file.clone())
    ));
    row.append(&open);
    let edit = crate::tool_button::<gtk::Button>(
        "Rename, reorder or remove bookmark",
        "document-edit-symbolic",
    );
    edit.set_tooltip_text(Some(&format!("Rename, reorder or remove {}", book.name)));
    let book = book.clone();
    edit.connect_clicked(move |button| {
        let Some(parent) = button.root().and_downcast::<gtk::Window>() else {
            return;
        };
        glib::spawn_future_local(edit_bookmark(parent, book.clone()));
    });
    row.append(&edit);
    row
}

async fn edit_bookmark(parent: gtk::Window, book: Bookmark) {
    let dialog = gtk::Dialog::builder()
        .title("Edit Bookmark")
        .transient_for(&parent)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    dialog.add_button("Remove", gtk::ResponseType::Reject);
    dialog.add_button("Move Up", gtk::ResponseType::Other(1));
    dialog.add_button("Move Down", gtk::ResponseType::Other(2));
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    let rename = dialog.add_button("Rename", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let entry = gtk::Entry::builder()
        .text(&book.name)
        .activates_default(true)
        .placeholder_text("Bookmark name")
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    entry.connect_changed(move |entry| rename.set_sensitive(!entry.text().trim().is_empty()));
    dialog.content_area().append(&entry);
    let response = dialog.run_future().await;
    dialog.close();
    let edit = match response {
        gtk::ResponseType::Accept if !entry.text().trim().is_empty() => {
            Edit::Rename(book.uri, entry.text().trim().into())
        }
        gtk::ResponseType::Reject => Edit::Remove(book.uri),
        gtk::ResponseType::Other(1) => Edit::Move(book.uri, -1),
        gtk::ResponseType::Other(2) => Edit::Move(book.uri, 1),
        _ => return,
    };
    BOOKMARKS.with(|books| books.submit(edit, &parent));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    fn remote_pins_keep_escaped_paths_and_accounts_and_reject_secrets_offline() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bookmarks.ini");
        let a = Bookmark {
            uri: "sftp://a@example.invalid:2222/A%20B%23".into(),
            name: "First".into(),
        };
        let b = Bookmark {
            uri: "sftp://b@example.invalid:2222/A%20B%23".into(),
            name: "Other".into(),
        };
        for book in [&a, &b, &a] {
            save(&path, Edit::Add(book.clone())).unwrap();
        }
        save(&path, Edit::Move(b.uri.clone(), -1)).unwrap();
        assert_eq!(read(&path).unwrap(), [b.clone(), a.clone()]);
        for uri in [
            "sftp://a:secret@example.invalid/",
            "davs://host/?secret",
            "smb://a;secret@host/share",
        ] {
            assert!(
                save(
                    &path,
                    Edit::Add(Bookmark {
                        uri: uri.into(),
                        name: "Rejected".into()
                    })
                )
                .is_err()
            );
        }
        assert!(!fs::read_to_string(&path).unwrap().contains("secret"));
        save(&path, Edit::Remove(a.uri)).unwrap();
        assert_eq!(read(&path).unwrap(), [b]);
    }

    #[test]
    fn bookmark_operations_round_trip_raw_locations_and_preserve_invalid_settings() {
        let temp = glib::mkdtemp(std::env::temp_dir().join("odyssey-pins-XXXXXX")).unwrap();
        let path = temp.join("config/bookmarks.ini");
        let raw = temp.join(OsStr::from_bytes(b"raw path \xff"));
        let mut book = pinned(&gio::File::for_path(&raw)).unwrap();
        book.name = "Project #1".into();
        let uri = book.uri.clone();
        assert_eq!(target(&uri).unwrap().path().unwrap(), raw);
        assert!(read(&path).unwrap().is_empty());
        save(&path, Edit::Add(book.clone())).unwrap();
        save(&path, Edit::Add(book.clone())).unwrap();
        assert_eq!(read(&path).unwrap(), [book.clone()]);
        book.name = "Archive / 旧".into();
        save(&path, Edit::Rename(uri.clone(), book.name.clone())).unwrap();
        assert_eq!(read(&path).unwrap(), [book]);
        save(&path, Edit::Remove(uri.clone())).unwrap();
        assert!(read(&path).unwrap().is_empty());
        fs::write(&path, "broken settings").unwrap();
        assert!(save(&path, Edit::Remove(uri)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken settings");
        fs::remove_dir_all(temp).unwrap();
    }
}
