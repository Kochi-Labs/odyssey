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
    path: PathBuf,
    name: String,
}

enum Edit {
    Add(Bookmark),
    Rename(PathBuf, String),
    Remove(PathBuf),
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
            let path = gio::File::for_uri(&uri)
                .path()
                .ok_or(io::ErrorKind::InvalidData)?;
            Ok(Bookmark {
                path,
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
            if !books.iter().any(|b| b.path == book.path) {
                books.push(book);
            }
        }
        Edit::Rename(target, name) => {
            let book = books
                .iter_mut()
                .find(|b| b.path == target)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Bookmark was removed"))?;
            book.name = name;
        }
        Edit::Remove(target) => books.retain(|b| b.path != target),
    }
    let file = glib::KeyFile::new();
    for (index, book) in books.iter().enumerate() {
        let group = index.to_string();
        file.set_string(&group, "uri", &gio::File::for_path(&book.path).uri());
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
        move |directory| add.set_sensitive(directory.file().is_some_and(|f| f.is_native()))
    ));
    add.connect_clicked(glib::clone!(
        #[weak]
        location,
        move |button| {
            let Some(window) = button.root().and_downcast::<gtk::Window>() else {
                return;
            };
            let Some(path) = location.directory.file().and_then(|f| f.path()) else {
                return;
            };
            let name = glib::filename_display_basename(&path).to_string();
            BOOKMARKS.with(|books| books.submit(Edit::Add(Bookmark { path, name }), &window));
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
        .tooltip_text(gio::File::for_path(&book.path).parse_name())
        .hexpand(true)
        .css_classes(["odyssey-place"])
        .build();
    let path = book.path.clone();
    open.connect_clicked(glib::clone!(
        #[weak]
        location,
        move |_| location.open(&path)
    ));
    row.append(&open);
    let edit =
        crate::tool_button::<gtk::Button>("Rename or remove bookmark", "document-edit-symbolic");
    edit.set_tooltip_text(Some(&format!("Rename or remove {}", book.name)));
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
            Edit::Rename(book.path, entry.text().trim().into())
        }
        gtk::ResponseType::Reject => Edit::Remove(book.path),
        _ => return,
    };
    BOOKMARKS.with(|books| books.submit(edit, &parent));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    fn bookmark_operations_round_trip_raw_locations_and_preserve_invalid_settings() {
        let temp = glib::mkdtemp(std::env::temp_dir().join("odyssey-pins-XXXXXX")).unwrap();
        let path = temp.join("config/bookmarks.ini");
        let raw = temp.join(OsStr::from_bytes(b"raw path \xff"));
        let mut book = Bookmark {
            path: raw.clone(),
            name: "Project #1".into(),
        };
        assert!(read(&path).unwrap().is_empty());
        save(&path, Edit::Add(book.clone())).unwrap();
        save(&path, Edit::Add(book.clone())).unwrap();
        assert_eq!(read(&path).unwrap(), [book.clone()]);
        book.name = "Archive / 旧".into();
        save(&path, Edit::Rename(raw.clone(), book.name.clone())).unwrap();
        assert_eq!(read(&path).unwrap(), [book]);
        save(&path, Edit::Remove(raw.clone())).unwrap();
        assert!(read(&path).unwrap().is_empty());
        fs::write(&path, "broken settings").unwrap();
        assert!(save(&path, Edit::Remove(raw)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken settings");
        fs::remove_dir_all(temp).unwrap();
    }
}
