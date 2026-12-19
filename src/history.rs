use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    rc::Rc,
    time::SystemTime,
};

use futures_util::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use gtk::{gio, glib, prelude::*};

use crate::{Directory, context_menu::FileMenu};

const LIMIT: usize = 128;
type Identity = (u64, u64, Option<SystemTime>);
type Lookup = Shared<LocalBoxFuture<'static, Option<Identity>>>;

// Check one raw path on the worker, never every filename on the GTK thread.
// Creation time distinguishes a replacement that reuses a just-freed inode.
fn identify(file: &gio::File) -> Option<Lookup> {
    if !file.is_native() {
        return None;
    }
    let path = file.path()?;
    Some(
        gio::spawn_blocking(move || {
            let meta = std::fs::symlink_metadata(path).ok()?;
            Some((meta.dev(), meta.ino(), meta.created().ok()))
        })
        .map(|r| r.ok().flatten())
        .boxed_local()
        .shared(),
    )
}

#[derive(Clone)]
struct Anchor {
    name: PathBuf,
    identity: Option<Lookup>,
    position: u32,
    offset: f32,
    highlight: bool,
}

#[derive(Clone)]
struct Visit {
    folder: gio::File,
    anchor: Option<Anchor>,
}

#[derive(Default)]
pub(crate) struct FolderHistory {
    folders: VecDeque<Visit>,
    current: usize,
    // A failed or superseded remote visit must not move the cursor.
    requested: Option<usize>,
    activation: Option<u32>,
    up: Option<Anchor>,
    pending: Option<Anchor>,
    generation: Rc<Cell<u64>>,
}

// A child column inherits visits but owns its pending navigation.
impl Clone for FolderHistory {
    fn clone(&self) -> Self {
        Self {
            folders: self.folders.clone(),
            current: self.current,
            ..Self::default()
        }
    }
}

impl FolderHistory {
    pub(crate) fn activated(&mut self, pos: u32) {
        self.activation = Some(pos);
    }

    pub(crate) fn up(&mut self, folder: &gio::File) {
        let (Some(parent), Some(name)) = (folder.parent(), folder.basename()) else {
            return;
        };
        let old = self
            .folders
            .iter()
            .rev()
            .filter(|v| v.folder.equal(&parent))
            .filter_map(|v| v.anchor.as_ref())
            .find(|a| a.name == name);
        self.up = Some(Anchor {
            name,
            identity: identify(folder),
            position: old.map_or(0, |a| a.position),
            offset: old.map_or(0., |a| a.offset),
            highlight: true,
        });
    }

    pub(crate) fn visit(&mut self, folder: &gio::File) {
        if let Some(target) = self.requested.take()
            && self.folders[target].folder.equal(folder)
        {
            self.current = target;
        }
        let up = self.up.take().filter(|anchor| {
            self.folders.get(self.current).is_some_and(|old| {
                old.folder
                    .parent()
                    .is_some_and(|parent| parent.equal(folder))
                    && old.folder.basename() == Some(anchor.name.clone())
            })
        });
        if self
            .folders
            .get(self.current)
            .is_none_or(|v| !v.folder.equal(folder))
        {
            self.folders.truncate(self.current + 1);
            if self.folders.len() == LIMIT {
                self.folders.pop_front();
            }
            self.current = self.folders.len();
            self.folders.push_back(Visit {
                folder: folder.clone(),
                anchor: up,
            });
        }
        self.pending = self.folders[self.current].anchor.clone();
    }

    fn leaving(&mut self, dir: &Directory, list: &gtk::Widget, rows: &FileMenu) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.pending = None;
        let activated = self.activation.take();
        if !dir.is_ready() {
            return;
        }
        if let Some((position, offset, highlight)) =
            rows.viewport_anchor(list, &dir.selection_model(), activated)
            && let Some(file) = dir.file_at(position)
            && let Some(name) = file.basename()
        {
            self.folders[self.current].anchor = Some(Anchor {
                name,
                identity: identify(&file),
                position,
                offset,
                highlight,
            });
        }
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.current > 0
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.current + 1 < self.folders.len()
    }

    pub(crate) fn back(&mut self) -> Option<&gio::File> {
        if !self.can_go_back() {
            return None;
        }
        self.requested = Some(self.current - 1);
        Some(&self.folders[self.current - 1].folder)
    }

    pub(crate) fn forward(&mut self) -> Option<&gio::File> {
        if !self.can_go_forward() {
            return None;
        }
        self.requested = Some(self.current + 1);
        Some(&self.folders[self.current + 1].folder)
    }
}

pub(super) fn install(
    history: &Rc<RefCell<FolderHistory>>,
    directory: &Directory,
    list: &gtk::ListView,
    rows: &Rc<FileMenu>,
    view: &Rc<crate::files::View>,
    toolbar: &gtk::Box,
) {
    directory.connect_local(
        "navigation-cancelled",
        false,
        glib::clone!(
            #[strong]
            history,
            move |_| {
                let mut history = history.borrow_mut();
                history.requested = None;
                history.activation = None;
                history.up = None;
                None
            }
        ),
    );
    directory.connect_local(
        "leaving",
        false,
        glib::clone!(
            #[strong]
            history,
            #[weak]
            directory,
            #[weak]
            list,
            #[weak]
            view,
            #[strong]
            rows,
            #[upgrade_or]
            None,
            move |_| {
                history.borrow_mut().leaving(
                    &directory,
                    view.file_widget(&list),
                    view.file_rows(&rows),
                );
                None
            }
        ),
    );
    directory.connect_status_notify(glib::clone!(
        #[weak]
        toolbar,
        #[strong]
        history,
        #[weak]
        list,
        #[weak]
        view,
        #[strong]
        rows,
        move |dir| {
            if !dir.is_ready() {
                return;
            }
            let mut history = history.borrow_mut();
            let Some(anchor) = history.pending.take() else {
                return;
            };
            restore(
                anchor,
                history.generation.clone(),
                dir,
                view.file_widget(&list),
                view.file_rows(&rows),
                toolbar.downgrade(),
            );
        }
    ));
}

// The directory is ready, but GTK may need a few frames to bind the target
// row. Revalidate the visit after each asynchronous boundary.
fn restore(
    anchor: Anchor,
    generation: Rc<Cell<u64>>,
    dir: &Directory,
    list: &gtk::Widget,
    rows: &Rc<FileMenu>,
    toolbar: glib::WeakRef<gtk::Box>,
) {
    let visit = generation.get();
    let Some(file) = dir.file().map(|f| f.child(&anchor.name)) else {
        return;
    };
    let dir = dir.downgrade();
    let list = list.downgrade();
    let rows = rows.clone();
    glib::spawn_future_local(async move {
        let same = if let Some(before) = anchor.identity {
            let after = identify(&file);
            match (before.await, after) {
                (Some(expected), Some(actual)) => actual.await == Some(expected),
                _ => false,
            }
        } else {
            true
        };
        if generation.get() == visit
            && let (Some(dir), Some(list)) = (dir.upgrade(), list.upgrade())
            && dir.n_items() != 0
            && dir.filter_text().is_empty()
            && dir.selection_model().selection().is_empty()
        {
            let found = dir.find_child(&anchor.name).and_then(|(_, pos)| pos);
            let position = found.unwrap_or_else(|| anchor.position.min(dir.n_items() - 1));
            let highlight = same && found.is_some() && anchor.highlight;
            if highlight {
                dir.selection_model().select_item(position, true);
            }
            let _ = list.activate_action("list.scroll-to-item", Some(&position.to_variant()));
            let frames = Cell::new(0);
            list.add_tick_callback(move |list, _| {
                if generation.get() != visit {
                    return glib::ControlFlow::Break;
                }
                frames.set(frames.get() + 1);
                let horizontal = crate::files::is_filmstrip(list);
                if let Some(row) = rows.bound_row(position)
                    && row.is_mapped()
                    && row.height() > 0
                    && row.width() > 0
                    && let Some(bounds) = row.compute_bounds(list)
                    && let Some(adjustment) =
                        list.dynamic_cast_ref::<gtk::Scrollable>().and_then(|s| {
                            if horizontal {
                                s.hadjustment()
                            } else {
                                s.vadjustment()
                            }
                        })
                {
                    if highlight
                        && toolbar.upgrade().is_some_and(|bar| bar.is_mapped())
                        && dir.file_at(position).is_some_and(|f| f.equal(&file))
                        && dir.selection_model().is_selected(position)
                    {
                        row.grab_focus();
                    }
                    let (start, available) = if horizontal {
                        (bounds.x(), list.width() - row.width())
                    } else {
                        (bounds.y(), list.height() - row.height())
                    };
                    let offset = anchor.offset.min(available.max(0) as f32);
                    adjustment.set_value(adjustment.value() + f64::from(start - offset));
                    return glib::ControlFlow::Break;
                }
                if frames.get() < 6 {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};

    #[test]
    fn retains_only_a_bounded_number_of_visits() {
        let mut history = FolderHistory::default();
        let root = gio::File::for_path("/parent");
        for i in 0..LIMIT * 2 {
            history.visit(&root.child(i.to_string()));
        }
        assert_eq!(history.folders.len(), LIMIT);
        for i in (LIMIT..LIMIT * 2 - 1).rev() {
            let target = root.child(i.to_string());
            assert!(history.back().unwrap().equal(&target));
            history.visit(&target);
        }
        assert!(history.back().is_none());
    }

    #[test]
    fn walks_both_directions_without_skipping_or_wrapping() {
        let mut history = FolderHistory::default();
        let root = gio::File::for_path("/one");
        let child = root.child("two");
        let trash = gio::File::for_uri("trash:///");
        history.visit(&root);
        assert!(history.back().is_none());
        assert!(history.forward().is_none());
        history.visit(&child);
        history.visit(&trash);
        assert!(history.back().unwrap().equal(&child));
        // A stalled or denied Back must leave the previous cursor intact.
        assert!(!history.can_go_forward());
        assert!(history.back().unwrap().equal(&child));
        history.visit(&child);
        assert!(history.back().unwrap().equal(&root));
        history.visit(&root);
        assert!(history.back().is_none());
        assert!(history.forward().unwrap().equal(&child));
        history.visit(&child);
        assert!(history.forward().unwrap().equal(&trash));
        history.visit(&trash);
        assert!(history.forward().is_none());
    }

    #[test]
    fn only_a_new_visit_discards_the_forward_path() {
        let mut history = FolderHistory::default();
        let parent = gio::File::for_path("/parent");
        history.visit(&parent);
        history.visit(&parent.child("first"));
        assert!(history.back().unwrap().equal(&parent));
        history.visit(&gio::File::for_path("/parent"));
        assert!(history.can_go_forward());
        assert!(!history.can_go_back());
        let raw_path = Path::new(OsStr::from_bytes(b"/parent/non-utf8-\xff"));
        history.visit(&gio::File::for_path(raw_path));
        assert!(!history.can_go_forward());
        assert!(history.back().unwrap().equal(&parent));
        history.visit(&parent);
        assert_eq!(history.forward().unwrap().path().as_deref(), Some(raw_path));
    }
}
