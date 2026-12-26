//! Shared collision review. A choice can only skip an item, cancel the
//! remaining work, or propose an unoccupied name in the same directory.
use crate::i18n::{mark, tr};
use crate::style::dialog as review;
use gtk::{gio, glib, prelude::*};
use std::{
    ffi::{OsStr, OsString},
    fs::Metadata,
    io,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

#[derive(Debug)]
pub(crate) struct Conflict {
    pub description: String,
    pub can_rename: bool,
    kinds: [gio::FileType; 2],
}

#[derive(Clone, Copy)]
pub(crate) struct Policy {
    kinds: [gio::FileType; 2],
    keep: bool,
}

pub(crate) enum Choice {
    Skip,
    KeepBoth,
    Rename(String),
    Cancel,
}

#[derive(Debug)]
pub(crate) struct Skipped;

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&tr("Skipped existing item."))
    }
}

impl std::error::Error for Skipped {}

fn kind(meta: &Metadata) -> gio::FileType {
    if meta.is_file() {
        gio::FileType::Regular
    } else if meta.is_dir() {
        gio::FileType::Directory
    } else if meta.is_symlink() {
        gio::FileType::SymbolicLink
    } else {
        gio::FileType::Special
    }
}

fn describe(path: &Path, meta: &Metadata) -> String {
    let date = glib::DateTime::from_unix_local(meta.mtime())
        .and_then(|d| d.format("%F %T"))
        .map(String::from)
        .unwrap_or_else(|_| "date unknown".into());
    format!("{path:?}\n{:?} · {} bytes · {date}", kind(meta), meta.len())
}

pub(crate) fn alternate(name: &OsStr) -> OsString {
    let id = glib::uuid_string_random();
    let suffix = format!(" (copy {})", &id[..8]);
    // Never split a multibyte or non-UTF-8 filename.
    if name.len() + suffix.len() > 255 {
        return format!("Copy-{id}").into();
    }
    let mut result = name.to_os_string();
    result.push(suffix);
    result
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\0'])
}

// GTK gives each response the same width. Keep the two name choices next
// to the editor in a second, fixed row if a word would break mid-label.
pub(super) fn actions(
    dialog: &gtk::MessageDialog,
    labels: [&str; 4],
    can_rename: bool,
) -> Option<gtk::Button> {
    let [cancel, skip, keep, rename] = labels;
    review::cancel(dialog, cancel);
    let skip = review::button(dialog, skip, gtk::ResponseType::Reject);
    if !can_rename {
        return None;
    }
    let layout = skip.create_pango_layout(None);
    // Account for the action area's 12px side margins, button padding,
    // borders and the 8px sibling gap in the review stylesheet.
    let available = (dialog.default_width() - 24) / 4 - 26;
    let split = labels
        .into_iter()
        .flat_map(str::split_whitespace)
        .any(|word| {
            layout.set_text(word);
            layout.pixel_size().0 > available
        });
    let row = split.then(|| {
        let row = gtk::Box::builder()
            .homogeneous(true)
            .css_classes(["dialog-action-area"])
            .build();
        dialog.content_area().append(&row);
        row
    });
    let add = |text: &str, response| {
        let button = gtk::Button::with_mnemonic(text);
        review::wrap_button(button.upcast_ref());
        if let Some(row) = &row {
            row.append(&button);
            button.connect_clicked(glib::clone!(
                #[weak]
                dialog,
                move |_| dialog.response(response)
            ));
        } else {
            dialog.add_action_widget(&button, response);
        }
        button
    };
    add(keep, gtk::ResponseType::Accept);
    Some(add(rename, gtk::ResponseType::Apply))
}

impl Conflict {
    pub(crate) fn new(
        kinds: [gio::FileType; 2],
        source: String,
        target: String,
        can_rename: bool,
    ) -> Self {
        use gio::FileType::{Directory, Regular};
        let message = match kinds {
            _ if !can_rename => {
                mark("The server cannot identify this version. Skip or cancel and select it again.")
            }
            [Directory, Directory] => {
                mark("Both are folders. Keep Both uses a separate folder without merging.")
            }
            [Regular, Regular] => {
                mark("Keep Both uses a separate name. The existing file stays unchanged.")
            }
            _ => {
                mark("The item types differ or a link is involved. Keep Both uses a separate name.")
            }
        };
        Self {
            can_rename,
            description: format!(
                "{} {source}\n{} {target}\n{}",
                tr("Source"),
                tr("Destination"),
                tr(message)
            ),
            kinds,
        }
    }

    pub(crate) fn local(
        source: &Path,
        meta: &Metadata,
        target: &Path,
        existing: &Metadata,
    ) -> Self {
        Self::new(
            [kind(meta), kind(existing)],
            describe(source, meta),
            describe(target, existing),
            true,
        )
    }

    pub(crate) fn automatic(&self, policy: Option<Policy>) -> Option<Choice> {
        let policy = policy.filter(|p| self.kinds == p.kinds && (!p.keep || self.can_rename))?;
        Some(if policy.keep {
            Choice::KeepBoth
        } else {
            Choice::Skip
        })
    }

    fn repeat(&self, choice: &Choice) -> Option<Policy> {
        let keep = match choice {
            Choice::KeepBoth => true,
            Choice::Skip => false,
            _ => return None,
        };
        Some(Policy {
            kinds: self.kinds,
            keep,
        })
    }

    pub(crate) async fn ask(
        &self,
        window: &gtk::Window,
        cancelled: gio::Cancellable,
    ) -> (Choice, Option<Policy>) {
        use futures_util::future::{Either, select};
        if cancelled.is_cancelled() {
            return (Choice::Cancel, None);
        }
        let dialog = gtk::MessageDialog::builder()
            .transient_for(window)
            .destroy_with_parent(true)
            .modal(true)
            .text(tr("An item with this name already exists"))
            .build();
        let area = review::body(&dialog, 560);
        let details = review::details(&self.description);
        area.append(&details);
        crate::accessibility::describe(dialog.upcast_ref(), &details);
        let name = gtk::Entry::builder()
            .placeholder_text(tr("New name"))
            .max_length(255)
            .build();
        crate::accessibility::set_label(name.upcast_ref(), &tr("New name"));
        let repeat = gtk::CheckButton::with_label(&tr(
            "Apply Skip or Keep Both to matching types in this batch",
        ));
        review::wrap_check(&repeat);
        area.append(&name);
        area.append(&repeat);
        name.set_visible(self.can_rename);
        if let Some(rename) = actions(
            &dialog,
            [
                &tr("Cancel Batch"),
                &tr("Skip"),
                &tr("Keep Both"),
                &tr("Use New Name"),
            ],
            self.can_rename,
        ) {
            rename.set_sensitive(false);
            name.connect_changed(move |entry| rename.set_sensitive(valid(&entry.text())));
        }
        // Enter in the editor applies only a valid alternative. It must
        // never implicitly activate the batch-wide default.
        name.connect_activate(glib::clone!(
            #[weak]
            dialog,
            move |entry| {
                if WidgetExt::is_visible(entry) && valid(&entry.text()) {
                    dialog.response(gtk::ResponseType::Apply);
                }
            }
        ));
        // An external cancellation or a closing parent must release the
        // queue even when GTK never emits a dialog response.
        let closed = cancelled.clone();
        let handler = window.connect_hide(move |_| closed.cancel());
        let response = match select(dialog.run_future(), cancelled.future()).await {
            Either::Left((response, _)) => response,
            Either::Right(_) => gtk::ResponseType::Cancel,
        };
        window.disconnect(handler);
        let choice = match response {
            gtk::ResponseType::Accept if self.can_rename => Choice::KeepBoth,
            gtk::ResponseType::Reject => Choice::Skip,
            gtk::ResponseType::Apply if self.can_rename && valid(&name.text()) => {
                Choice::Rename(name.text().to_string())
            }
            _ => Choice::Cancel,
        };
        let policy = if repeat.is_active() {
            self.repeat(&choice)
        } else {
            None
        };
        dialog.close();
        (choice, policy)
    }

    // The queue lock is released before entering the worker. Wait for one
    // decision while GTK continues handling cancellation and window closure.
    pub(crate) fn resolve(
        self,
        owner: glib::SendWeakRef<gtk::Window>,
        policy: &mut Option<Policy>,
        name: &OsStr,
        cancel: &AtomicBool,
    ) -> io::Result<OsString> {
        let choice = if let Some(choice) = self.automatic(*policy) {
            choice
        } else {
            let (send, recv) = mpsc::sync_channel(1);
            let abort = gio::Cancellable::new();
            let cancelled = abort.clone();
            glib::idle_add_once(move || {
                if let Some(window) = owner.upgrade() {
                    glib::spawn_future_local(async move {
                        let _ = send.send(self.ask(&window, cancelled).await);
                    });
                }
            });
            loop {
                if cancel.load(Ordering::Relaxed) {
                    abort.cancel();
                    return Err(io::ErrorKind::Interrupted.into());
                }
                match recv.recv_timeout(Duration::from_millis(200)) {
                    Ok((choice, apply)) => {
                        if apply.is_some() {
                            *policy = apply;
                        }
                        break choice;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break Choice::Cancel,
                }
            }
        };
        match choice {
            Choice::KeepBoth => Ok(alternate(name)),
            Choice::Rename(name) => Ok(name.into()),
            Choice::Skip => Err(io::Error::new(io::ErrorKind::AlreadyExists, Skipped)),
            Choice::Cancel => {
                cancel.store(true, Ordering::Relaxed);
                Err(io::ErrorKind::Interrupted.into())
            }
        }
    }
}

#[test]
fn names_are_single_components_and_repeat_applies_only_to_matching_pairs() {
    use gio::FileType::{Directory, Regular};
    for invalid in [
        "",
        ".",
        "..",
        "/tmp/file",
        "file/child",
        "a\0b",
        &"é".repeat(128),
    ] {
        assert!(!valid(invalid));
    }
    for name in ["space here", ".hidden", "file.txt", &"x".repeat(255)] {
        assert!(valid(name));
        let other = alternate(OsStr::new(name));
        assert!(valid(other.to_str().unwrap()));
        assert_ne!(other, name);
    }
    let make = |kinds| Conflict::new(kinds, String::new(), String::new(), true);
    let pair = make([Regular, Directory]);
    assert!(pair.repeat(&Choice::Rename("one".into())).is_none());
    assert!(pair.repeat(&Choice::Cancel).is_none());
    let policy = pair.repeat(&Choice::KeepBoth);
    let unverified = Conflict::new([Regular, Directory], String::new(), String::new(), false);
    assert!(unverified.automatic(policy).is_none());
    assert!(matches!(pair.automatic(policy), Some(Choice::KeepBoth)));
    assert!(make([Directory, Regular]).automatic(policy).is_none());
    assert!(make([Regular, Regular]).automatic(policy).is_none());
    assert!(matches!(
        pair.automatic(pair.repeat(&Choice::Skip)),
        Some(Choice::Skip)
    ));
}
