//! Folder decorations are local view preferences. A digest identifies the
//! location without storing paths or writing anything inside the folder.
mod editor;
mod store;
#[cfg(test)]
mod tests;

use super::{config, enqueue, folder_key};
use crate::Directory;
use crate::finder_icons::SYMBOLS;
pub(crate) use crate::finder_icons::{COLORS, styled_folder as preview};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Decoration {
    // Zero follows Appearance. The other IDs are 1-based so users can pin
    // blue even when the app-wide default is a different color.
    color: u8,
    symbol: u8,
}

impl Decoration {
    fn effective_color(self) -> u8 {
        self.color.checked_sub(1).unwrap_or_else(default_color)
    }
}

// A mixed field stays untouched when only its companion is changed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Choice {
    color: Option<u8>,
    symbol: Option<u8>,
}

impl Choice {
    fn common(mut styles: impl Iterator<Item = Decoration>) -> Self {
        let Some(first) = styles.next() else {
            return Self::default();
        };
        let mut choice = Self {
            color: Some(first.color),
            symbol: Some(first.symbol),
        };
        for next in styles {
            choice.color = choice.color.filter(|c| *c == next.color);
            choice.symbol = choice.symbol.filter(|s| *s == next.symbol);
        }
        choice
    }

    fn apply(self, previous: Decoration) -> Decoration {
        Decoration {
            color: self.color.unwrap_or(previous.color),
            symbol: self.symbol.unwrap_or(previous.symbol),
        }
    }
}

type Styles = HashMap<String, Decoration>;

struct Binding {
    icon: glib::WeakRef<gtk::Image>,
    file: Option<gio::File>,
}

thread_local! {
    static STARTED: Cell<bool> = const { Cell::new(false) };
    static DEFAULT: Cell<u8> = const { Cell::new(0) };
    static STYLES: RefCell<Styles> = RefCell::default();
    static BINDINGS: RefCell<HashMap<*mut gtk::ffi::GtkImage, Binding>> = RefCell::default();
}

pub(crate) fn default_color() -> u8 {
    DEFAULT.get()
}

pub(crate) fn set_default_color(color: u8) {
    if DEFAULT.replace(color) != color {
        repaint();
    }
}

fn paint(icon: &gtk::Image, file: Option<&gio::File>) {
    let style = STYLES.with_borrow(|styles| {
        if styles.is_empty() {
            return Decoration::default();
        }
        file.and_then(folder_key)
            .and_then(|key| styles.get(&key).copied())
            .unwrap_or_default()
    });
    let folder = preview(style.effective_color(), style.symbol);
    if icon.paintable().as_ref() != Some(&folder) {
        icon.set_paintable(Some(&folder));
    }
}

pub(crate) fn bind(icon: &gtk::Image, file: Option<gio::File>) {
    icon.add_css_class("odyssey-folder-icon");
    paint(icon, file.as_ref());
    // One entry per recycled widget, never one per directory entry.
    BINDINGS.with_borrow_mut(|bindings| {
        let id = icon.as_ptr();
        if let Some(binding) = bindings.get_mut(&id) {
            binding.file = file;
            return;
        }
        bindings.insert(
            id,
            Binding {
                icon: icon.downgrade(),
                file,
            },
        );
        icon.add_weak_ref_notify_local(move || {
            let _ = BINDINGS.try_with(|bindings| bindings.borrow_mut().remove(&id));
        });
    });
}

fn repaint() {
    // Never hold the registry borrow across GTK notifications.
    let icons: Vec<_> = BINDINGS.with_borrow(|bindings| {
        bindings
            .values()
            .filter_map(|binding| Some((binding.icon.upgrade()?, binding.file.clone())))
            .collect()
    });
    for (icon, file) in icons {
        if icon.has_css_class("odyssey-folder-icon") && icon.paintable().is_some() {
            paint(&icon, file.as_ref());
        }
    }
}

fn publish(styles: Styles) {
    if STYLES.with_borrow(|current| *current != styles) {
        STYLES.set(styles);
        repaint();
    }
}

pub(crate) fn load() {
    if !STARTED.replace(true) {
        enqueue(async {
            if let Ok(Ok(styles)) = gio::spawn_blocking(|| store::read(&config())).await {
                publish(styles);
            }
        });
    }
}

pub(crate) fn selection(directory: &Directory, selected: &gtk::Bitset) -> Option<Vec<gio::File>> {
    // Opening the context menu for a huge selection must stay cheap.
    if !directory.is_local()
        || directory.is_trash()
        || directory.is_library()
        || selected.size() > 1024
    {
        return None;
    }
    let (rest, first) = gtk::BitsetIter::init_first(selected)?;
    std::iter::once(first)
        .chain(rest)
        .map(|i| directory.child_folder(i))
        .collect()
}

pub(crate) fn install(actions: &impl IsA<gio::ActionMap>, body: &gtk::Box, directory: &Directory) {
    let action = gio::SimpleAction::new("customize-folder", None);
    directory.watch_folder(glib::clone!(
        #[weak]
        action,
        move |dir| action.set_enabled(dir.is_local() && !dir.is_library() && !dir.is_trash())
    ));
    action.connect_activate(glib::clone!(
        #[weak]
        body,
        #[weak]
        directory,
        move |_, _| {
            if let Some(folder) = directory.file() {
                show(body.upcast_ref(), &[folder]);
            }
        }
    ));
    actions.add_action(&action);
}

pub(crate) fn show(widget: &gtk::Widget, files: &[gio::File]) {
    let Some(window) = widget.root().and_downcast::<gtk::ApplicationWindow>() else {
        return;
    };
    let Some(keys) = files.iter().map(folder_key).collect::<Option<Vec<_>>>() else {
        return;
    };
    let title = match files {
        [] => return,
        [file] => file
            .basename()
            .map(|name| glib::filename_display_name(name).to_string())
            .unwrap_or_else(|| "File System".into()),
        _ => format!("{} folders", files.len()),
    };
    let window = window.downgrade();
    enqueue(async move {
        if let Some(window) = window.upgrade() {
            let choice = STYLES.with_borrow(|styles| {
                Choice::common(
                    keys.iter()
                        .map(|key| styles.get(key).copied().unwrap_or_default()),
                )
            });
            editor::open(&window, &title, keys, choice);
        }
    });
}
