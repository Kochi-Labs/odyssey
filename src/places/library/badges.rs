//! A sparse presence hint avoids reading a note for every visible filename.
//! Hits are verified against the original record. Collisions and removed tags
//! can only cause a redundant lookup. Never put names or paths in the hint.
use super::{
    stars::{self, Annotation},
    stars_dir, tag_ui,
};
use gtk::{gio, glib, prelude::*};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs::File,
    os::unix::fs::{FileExt as UnixFileExt, MetadataExt},
    path::Path,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

static PENDING: AtomicBool = AtomicBool::new(false);
fn hint(dir: &Path, write: bool) -> Option<File> {
    let flags = if write {
        OFlags::CREATE | OFlags::WRONLY
    } else {
        OFlags::RDONLY
    };
    let file = File::from(
        openat2(
            CWD,
            dir.join(".tag-hints-v1"),
            flags | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::from_raw_mode(if write { 0o600 } else { 0 }),
            ResolveFlags::NO_SYMLINKS,
        )
        .ok()?,
    );
    let meta = file.metadata().ok()?;
    // SAFETY: geteuid takes no arguments and has no preconditions.
    (meta.is_file()
        && meta.uid() == unsafe { libc::geteuid() }
        && meta.mode() & 0o077 == 0
        && meta.nlink() == 1)
        .then_some(file)
}

fn slot(uri: &str) -> u64 {
    // This is a hint, not an identity. Keep the whole file at most 1 MiB.
    u64::from(
        uri.bytes().fold(0x811c9dc5u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x01000193)
        }) & 0xfffff,
    )
}

pub(super) fn changed(dir: &Path, uri: &str, annotation: &Annotation) {
    if dir != stars_dir() {
        return;
    }
    if !annotation.tags.is_empty()
        && let Some(file) = hint(dir, true)
    {
        let _ = file.write_at(&[1], slot(uri));
    }
    invalidate(dir)
}

pub(super) fn invalidate(dir: &Path) {
    if dir != stars_dir() || PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    glib::idle_add_once(|| {
        glib::timeout_add_local_once(std::time::Duration::from_millis(50), || {
            PENDING.store(false, Ordering::Release);
            tag_ui::refresh();
            ROWS.with_borrow_mut(|rows| {
                for row in rows.values_mut() {
                    row.dirty = true;
                }
            });
            schedule();
        });
    });
}

struct Row {
    label: glib::WeakRef<gtk::Label>,
    item: glib::WeakRef<gtk::ListItem>,
    dirty: bool,
}

// Keep the no-tags path free of per-row allocations and lookup timers.
// Until the first tag is present, remember only one weak callback per view.
type WaitingView = Box<dyn Fn(bool) -> bool>;

thread_local! {
    static ENABLED: Cell<bool> = const {Cell::new(false)};
    static WAITING: RefCell<Vec<WaitingView>> = const {RefCell::new(Vec::new())};
    static ROWS: RefCell<HashMap<usize,Row>>=RefCell::default();
    static BUSY: Cell<bool>=const{Cell::new(false)};
}

pub(crate) fn watch<T: 'static>(view: &Rc<T>, refresh: impl Fn(&T) + 'static) {
    if ENABLED.get() {
        return;
    }
    let weak = Rc::downgrade(view);
    WAITING.with_borrow_mut(|views| {
        views.retain(|alive| alive(false));
        views.push(Box::new(move |ready| {
            let Some(view) = weak.upgrade() else {
                return false;
            };
            if ready {
                refresh(&view);
            }
            true
        }));
    });
}

pub(super) fn available() -> bool {
    hint(&stars_dir(), false).is_some()
}

pub(super) fn enable() {
    if !ENABLED.replace(true) {
        for refresh in WAITING.take() {
            refresh(true);
        }
    }
}

pub(crate) fn bind(label: &gtk::Label, item: &gtk::ListItem) {
    if !ENABLED.get() {
        return;
    }
    ROWS.with_borrow_mut(|rows| {
        let key = label.as_ptr() as usize;
        if rows.remove(&key).is_some() {
            clear(label)
        }
        if item.item().is_some() {
            rows.insert(
                key,
                Row {
                    label: label.downgrade(),
                    item: item.downgrade(),
                    dirty: true,
                },
            );
        }
    });
    schedule();
}

fn clear(label: &gtk::Label) {
    if let Some(badge) = label
        .prev_sibling()
        .filter(|w| w.widget_name() == "odyssey-tag-badge")
        && let Some(parent) = label.parent().and_downcast::<gtk::Box>()
    {
        parent.remove(&badge);
    }
}

pub(super) fn display(label: &gtk::Label, names: &str) {
    clear(label);
    if names.is_empty() {
        return;
    }
    let Some(parent) = label.parent().and_downcast::<gtk::Box>() else {
        return;
    };
    let tags = tag_ui::tags();
    let dots = gtk::Label::builder()
        .name("odyssey-tag-badge")
        .tooltip_text(names)
        .can_target(true)
        .build();
    let mut text = String::new();
    for name in names.split(", ").take(3) {
        let [r, g, b] = tags
            .iter()
            .find(|tag| glib::casefold(&tag.name) == glib::casefold(name))
            .map_or([143, 143, 148], |t| t.color);
        text.push_str(&format!(
            "<span foreground=\"#{r:02x}{g:02x}{b:02x}\">●</span>"
        ));
    }
    dots.set_markup(&text);
    crate::accessibility::set_label(dots.upcast_ref(), names);
    parent.insert_child_after(&dots, label.prev_sibling().as_ref());
}

fn visible(label: &gtk::Label) -> bool {
    if !label.is_mapped() {
        return false;
    }
    let Some(view) = label.ancestor(gtk::ScrolledWindow::static_type()) else {
        return false;
    };
    label.compute_bounds(&view).is_some_and(|b| {
        b.y() < view.height() as f32
            && b.y() + b.height() > 0.
            && b.x() < view.width() as f32
            && b.x() + b.width() > 0.
    })
}

pub(crate) fn schedule() {
    if !ENABLED.get() || BUSY.replace(true) {
        return;
    }
    glib::timeout_add_local_once(std::time::Duration::from_millis(40), || {
        glib::spawn_future_local(async {
            let mut targets = Vec::new();
            let mut uris = Vec::new();
            ROWS.with_borrow_mut(|rows| {
                rows.retain(|_, r| {
                    let (Some(label), Some(item)) = (r.label.upgrade(), r.item.upgrade()) else {
                        return false;
                    };
                    if !r.dirty || !visible(&label) {
                        return true;
                    }
                    let Some(info) = item.item().and_downcast::<gio::FileInfo>() else {
                        return false;
                    };
                    let Some(file) = info
                        .attribute_object("standard::file")
                        .and_downcast::<gio::File>()
                    else {
                        return false;
                    };
                    r.dirty = false;
                    uris.push(file.uri().to_string());
                    targets.push((r.label.clone(), r.item.clone(), info));
                    true
                })
            });
            if !uris.is_empty()
                && let Ok(results) = gio::spawn_blocking(move || lookup(&uris)).await
            {
                for ((label, item, info), names) in targets.into_iter().zip(results) {
                    if let Some(label) = label.upgrade()
                        && let Some(item) = item.upgrade()
                        && item.item().as_ref() == Some(info.upcast_ref())
                    {
                        display(&label, &names);
                    }
                }
            }
            BUSY.set(false);
            if ROWS.with_borrow(|rows| {
                rows.values()
                    .any(|r| r.dirty && r.label.upgrade().is_some_and(|l| visible(&l)))
            }) {
                schedule()
            }
        });
    });
}

fn lookup(uris: &[String]) -> Vec<String> {
    let dir = stars_dir();
    let Some(hints) = hint(&dir, false) else {
        return vec![String::new(); uris.len()];
    };
    let mounts = std::cell::OnceCell::new();
    uris.iter()
        .map(|uri| {
            let mut b = [0];
            if hints.read_at(&mut b, slot(uri)).ok() != Some(1) || b[0] == 0 {
                return String::new();
            }
            // Drawing a badge must never contact or activate a share.
            let Some(path) = crate::file_manager::local_uri(uri) else {
                return String::new();
            };
            let excluded = mounts.get_or_init(|| {
                std::fs::read_to_string("/proc/self/mountinfo")
                    .ok()
                    .and_then(|s| super::view::excluded_mounts(&s))
            });
            if excluded
                .as_ref()
                .is_none_or(|blocked| blocked.iter().any(|p| path.starts_with(p)))
            {
                return String::new();
            }
            stars::existing(&dir, uri)
                .ok()
                .flatten()
                .filter(|item| {
                    item.is_bound()
                        && !item.annotation.tags.is_empty()
                        && stars::validate(item).is_ok()
                })
                .map(|item| item.annotation.tags)
                .unwrap_or_default()
        })
        .collect()
}
