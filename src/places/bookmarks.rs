use std::{
    fs::{self, File},
    io,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::i18n::tr;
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
fn validate(uri: &str) -> io::Result<()> {
    if uri.starts_with("file:///") {
        return crate::file_manager::local_uri(uri)
            .map(|_| ())
            .ok_or_else(|| io::ErrorKind::InvalidData.into());
    }
    super::location::remote_uri(uri)
        .map(|_| ())
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

fn pinned(file: &gio::File) -> Option<Bookmark> {
    let uri = file.uri();
    let name = if file.is_native() {
        glib::filename_display_basename(file.path()?).to_string()
    } else {
        super::location::remote_uri(&uri).ok()?;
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
    // KeyFile diagnostics can quote lines from a malformed settings file.
    let invalid =
        |_: glib::Error| io::Error::new(io::ErrorKind::InvalidData, "Invalid bookmarks file");
    file.load_from_data(&data, glib::KeyFileFlags::NONE)
        .map_err(invalid)?;
    file.groups()
        .iter()
        .map(|group| {
            let uri = file.string(group, "uri").map_err(invalid)?;
            let name = file.string(group, "name").map_err(invalid)?;
            validate(&uri)?;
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
            validate(&book.uri)?;
            if books.iter().any(|b| b.uri == book.uri) {
                return Ok(books);
            }
            books.push(book);
        }
        Edit::Rename(target, name) => {
            let book = books
                .iter_mut()
                .find(|b| b.uri == target)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Bookmark was removed"))?;
            if book.name == name {
                return Ok(books);
            }
            book.name = name;
        }
        Edit::Move(target, offset) => {
            if let Some(from) = books.iter().position(|b| b.uri == target)
                && let Some(to) = from
                    .checked_add_signed(offset)
                    .filter(|&to| to < books.len())
            {
                books.swap(from, to);
            } else {
                return Ok(books);
            }
        }
        Edit::Remove(target) => {
            let old = books.len();
            books.retain(|b| b.uri != target);
            if books.len() == old {
                return Ok(books);
            }
        }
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

// A write rereads all pins under the interprocess lock. Keep unchanged
// rows in every sidebar, even if another process edited the file too.
type Item = Result<Rc<Bookmark>, String>;

fn publish(view: &gio::ListStore, books: Vec<Bookmark>) {
    let old = view.n_items() as usize;
    let new = books.len();
    let same = |i: usize, j: usize| {
        view.item(i as u32)
            .and_downcast::<glib::BoxedAnyObject>()
            .is_some_and(|item| item.borrow::<Item>().as_deref().ok() == Some(&books[j]))
    };
    let common = old.min(new);
    let start = (0..common).take_while(|&i| same(i, i)).count();
    if start == old && start == new {
        return;
    }
    let end = (0..common - start)
        .take_while(|&i| same(old - i - 1, new - i - 1))
        .count();
    let added: Vec<_> = books
        .into_iter()
        .skip(start)
        .take(new - start - end)
        .map(|book| glib::BoxedAnyObject::new(Item::Ok(Rc::new(book))))
        .collect();
    view.splice(start as u32, (old - start - end) as u32, &added);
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
                    Ok(books) => publish(&view, books),
                    Err(error) => {
                        if view
                            .item(0)
                            .and_downcast::<glib::BoxedAnyObject>()
                            .is_some_and(|item| item.borrow::<Item>().is_err())
                        {
                            view.remove(0);
                        }
                        view.insert(0, &glib::BoxedAnyObject::new(Item::Err(error.to_string())));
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
    let add = super::place_button(&tr("Pin Folder"), "bookmark-new-symbolic");
    location.directory.watch_folder(glib::clone!(
        #[weak]
        add,
        move |directory| add.set_sensitive(
            directory
                .file()
                .is_some_and(|f| f.is_native() || super::location::remote_uri(&f.uri()).is_ok())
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
            match &*item.borrow::<Item>() {
                Ok(book) => bookmark_row(&location, book).upcast(),
                Err(message) => gtk::Label::builder()
                    .label(tr("Bookmarks unavailable. {message}").replace("{message}", message))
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

fn bookmark_row(location: &Rc<Location>, book: &Rc<Bookmark>) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let uri = book.uri.as_str();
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
        .tooltip_text(if uri.starts_with("file:///") {
            gio::File::for_uri(uri).parse_name()
        } else {
            glib::GString::from(uri)
        })
        .hexpand(true)
        .css_classes(["odyssey-place"])
        .build();
    open.connect_clicked(glib::clone!(
        #[weak]
        location,
        #[strong]
        book,
        move |_| location.open_file(gio::File::for_uri(&book.uri))
    ));
    row.append(&open);
    let edit = crate::tool_button::<gtk::Button>(
        &tr("Rename, reorder or remove bookmark"),
        "document-edit-symbolic",
    );
    edit.set_tooltip_text(Some(
        &tr("Rename, reorder or remove {name}").replace("{name}", &book.name),
    ));
    let book = book.clone();
    edit.connect_clicked(move |button| {
        let Some(parent) = button.root().and_downcast::<gtk::Window>() else {
            return;
        };
        glib::spawn_future_local(edit_bookmark(parent, (*book).clone()));
    });
    row.append(&edit);
    row
}

async fn edit_bookmark(parent: gtk::Window, book: Bookmark) {
    let dialog = gtk::Dialog::builder()
        .title(tr("Edit Bookmark"))
        .transient_for(&parent)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    dialog.add_button(&tr("Remove"), gtk::ResponseType::Reject);
    dialog.add_button(&tr("Move Up"), gtk::ResponseType::Other(1));
    dialog.add_button(&tr("Move Down"), gtk::ResponseType::Other(2));
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    let rename = dialog.add_button(&tr("Rename"), gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Accept);
    let entry = gtk::Entry::builder()
        .text(&book.name)
        .activates_default(true)
        .placeholder_text(tr("Bookmark name"))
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
        let other_port = Bookmark {
            uri: "sftp://a@example.invalid:2223/A%20B%23".into(),
            name: "Second port".into(),
        };
        let raw = pinned(&gio::File::for_path(
            temp.path().join(OsStr::from_bytes(b"raw-\xff")),
        ))
        .unwrap();
        for book in [&a, &b, &other_port, &raw, &a] {
            save(&path, Edit::Add(book.clone())).unwrap();
        }
        save(&path, Edit::Move(b.uri.clone(), -1)).unwrap();
        assert_eq!(
            read(&path).unwrap(),
            [b.clone(), a.clone(), other_port.clone(), raw.clone()]
        );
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
        assert_eq!(read(&path).unwrap(), [b, other_port, raw]);
    }

    #[test]
    fn bookmark_operations_round_trip_raw_locations_and_preserve_invalid_settings() {
        let temp = glib::mkdtemp(std::env::temp_dir().join("odyssey-pins-XXXXXX")).unwrap();
        let path = temp.join("config/bookmarks.ini");
        let raw = temp.join(OsStr::from_bytes(b"raw path \xff"));
        let mut book = pinned(&gio::File::for_path(&raw)).unwrap();
        book.name = "Project #1".into();
        let uri = book.uri.clone();
        validate(&uri).unwrap();
        assert_eq!(gio::File::for_uri(&uri).path().unwrap(), raw);
        assert!(read(&path).unwrap().is_empty());
        save(&path, Edit::Add(book.clone())).unwrap();
        let original = File::open(&path).unwrap();
        save(&path, Edit::Add(book.clone())).unwrap();
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            original.metadata().unwrap().ino(),
            fs::metadata(&path).unwrap().ino()
        );
        assert_eq!(read(&path).unwrap(), [book.clone()]);
        book.name = "Archive / 旧".into();
        save(&path, Edit::Rename(uri.clone(), book.name.clone())).unwrap();
        assert_eq!(read(&path).unwrap(), [book]);
        save(&path, Edit::Remove(uri.clone())).unwrap();
        assert!(read(&path).unwrap().is_empty());
        fs::write(&path, "broken settings").unwrap();
        let error = save(&path, Edit::Remove(uri)).unwrap_err();
        assert!(!error.to_string().contains("broken settings"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken settings");
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    #[ignore = "requires GTK and a private D-Bus session"]
    fn offline_edits_preserve_unaffected_sidebar_rows() {
        crate::tests::in_private_trash_session(
            "places::bookmarks::tests::offline_edits_preserve_unaffected_sidebar_rows",
            |home| {
                use crate::places::tests::wait_for;
                gtk::init().unwrap();
                let app = gtk::Application::builder()
                    .application_id("io.github.kochi_labs.Odyssey.PinsTest")
                    .flags(gio::ApplicationFlags::NON_UNIQUE)
                    .build();
                app.register(gio::Cancellable::NONE).unwrap();
                let window = gtk::ApplicationWindow::new(&app);
                let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                server.set_nonblocking(true).unwrap();
                let host = server.local_addr().unwrap();
                let path = glib::user_config_dir().join("odyssey/bookmarks.ini");
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                let uri = |n| format!("dav://reader@{host}/Report%20{n}%23");
                let data: String = (0..200)
                    .map(|i| format!("[{i}]\nuri={}\nname=Item {i}\n", uri(i)))
                    .collect();
                fs::write(&path, data).unwrap();
                let directory = crate::Directory::for_folder(&gio::File::for_path(home));
                let location = Location::new(&directory, || {});
                let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
                install(&menu, &location);
                window.set_child(Some(&menu));
                let list = menu.last_child().and_downcast::<gtk::ListBox>().unwrap();
                wait_for(|| list.row_at_index(199).is_some());
                let first = list.row_at_index(0).unwrap();
                let last = list.row_at_index(199).unwrap();
                let submit = |edit| BOOKMARKS.with(|books| books.submit(edit, window.upcast_ref()));
                let start = std::time::Instant::now();
                for i in 0..10 {
                    let label = format!("Renamed {i}");
                    submit(Edit::Rename(uri(100), label.clone()));
                    wait_for(|| {
                        list.row_at_index(100).is_some_and(|row| {
                            crate::tests::find::<gtk::Label>(row.upcast_ref(), &|l| {
                                l.text() == label
                            })
                            .is_some()
                        })
                    });
                }
                eprintln!("10 offline renames on 200 pins took {:?}", start.elapsed());
                assert_eq!(list.row_at_index(0).unwrap(), first);
                assert_eq!(list.row_at_index(199).unwrap(), last);
                submit(Edit::Move(uri(100), -1));
                wait_for(|| {
                    list.row_at_index(99).is_some_and(|row| {
                        crate::tests::find::<gtk::Label>(row.upcast_ref(), &|l| {
                            l.text() == "Renamed 9"
                        })
                        .is_some()
                    })
                });
                submit(Edit::Remove(uri(100)));
                wait_for(|| list.row_at_index(199).is_none());
                assert_eq!(list.row_at_index(198).unwrap(), last);
                assert_eq!(read(&path).unwrap().len(), 199);
                assert_eq!(
                    server.accept().unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
                window.close();
            },
        );
    }
}
