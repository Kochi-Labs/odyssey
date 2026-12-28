//! Optional, window-local visual feedback. A detached copy of a visible
//! icon survives monitor-driven row recycling. It never controls the job.
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashSet,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use futures_channel::oneshot;
use gtk::{gdk, gio, glib, graphene::Point, prelude::*, subclass::prelude::*};

use crate::{
    Directory,
    context_menu::FileMenu,
    files::View,
    jobs::{JobId, Jobs},
};

const LIMIT: usize = 4;
const FLIGHT_US: i64 = 220_000;
const STAGGER_US: i64 = 15_000;
const DEADLINE: Duration = Duration::from_millis(750);

#[derive(Clone)]
pub(crate) struct Source {
    view: Weak<View>,
    rows: Weak<FileMenu>,
    toolbar: glib::WeakRef<gtk::Box>,
    target: glib::WeakRef<gtk::Widget>,
}

// History is window-wide. Only the active pane maps its toolbar. Keep weak
// handles while mapped, never deleted files, thumbnails or old coordinates.
#[derive(Clone)]
struct Active {
    source: Source,
    list: glib::WeakRef<gtk::ListView>,
    directory: glib::WeakRef<Directory>,
}

thread_local! {
    static ACTIVE: RefCell<Vec<Active>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn restore<'a>(
    window: &gtk::Window,
    jobs: &Jobs,
    id: JobId,
    mut originals: impl Iterator<Item = &'a Path>,
) {
    let Some(first) = originals.next() else {
        return;
    };
    let active = ACTIVE.with_borrow(|pages| {
        pages
            .iter()
            .find(|page| {
                page.source
                    .toolbar
                    .upgrade()
                    .and_then(|t| t.root())
                    .as_ref()
                    == Some(window.upcast_ref())
            })
            .cloned()
    });
    let Some(active) = active else { return };
    let (Some(list), Some(directory)) = (active.list.upgrade(), active.directory.upgrade()) else {
        return;
    };
    let Some(folder) = directory.local_path() else {
        return;
    };
    let names: HashSet<PathBuf> = std::iter::once(first)
        .chain(originals)
        .filter(|path| path.parent() == Some(folder.as_path()))
        .filter_map(|path| path.file_name().map(PathBuf::from))
        .collect();
    if !names.is_empty()
        && let Some(capture) = active.source.context(&list, &directory)
    {
        capture.watch(jobs, id, Some(names));
    }
}

struct Icon {
    center: Point,
    size: f32,
    image: Option<gdk::Paintable>,
}

impl Icon {
    fn paint(&self, snapshot: &gtk::Snapshot, side: f32) {
        if let Some(image) = &self.image {
            image.snapshot(snapshot, side as f64, side as f64);
        } else {
            // A simple sheet for thumbnails. Never retain preview pixels.
            use gtk::graphene::Rect;
            snapshot.append_color(
                &gdk::RGBA::WHITE,
                &Rect::new(side * 0.15, 0., side * 0.7, side),
            );
            for y in [0.28, 0.45, 0.62] {
                snapshot.append_color(
                    &gdk::RGBA::new(0.3, 0.48, 0.7, 1.),
                    &Rect::new(side * 0.25, side * y, side * 0.5, side * 0.06),
                );
            }
        }
    }
}

pub(super) struct Capture {
    overlay: gtk::Overlay,
    directory: Directory,
    view: gtk::Widget,
    toolbar: gtk::Box,
    target: gtk::Widget,
    toggle: gio::Action,
    rows: Weak<FileMenu>,
    icons: Vec<Icon>,
}

fn center(widget: &gtk::Widget, overlay: &gtk::Overlay) -> Option<Point> {
    if !widget.is_mapped() || !widget.is_ancestor(overlay) {
        return None;
    }
    let bounds = widget.compute_bounds(overlay)?;
    let point = bounds.center();
    let viewport = widget.ancestor(gtk::ScrolledWindow::static_type())?;
    (bounds.width() > 0.
        && bounds.height() > 0.
        && viewport.compute_bounds(overlay)?.contains_point(&point)
        && overlay.contains(point.x() as f64, point.y() as f64))
    .then_some(point)
}

impl Source {
    pub(crate) fn new(
        view: &Rc<View>,
        rows: &Rc<FileMenu>,
        toolbar: &gtk::Box,
        target: glib::WeakRef<gtk::Widget>,
    ) -> Self {
        Self {
            view: Rc::downgrade(view),
            rows: Rc::downgrade(rows),
            toolbar: toolbar.downgrade(),
            target,
        }
    }

    pub(super) fn track_active(&self, list: &gtk::ListView, directory: &Directory) {
        let Some(toolbar) = self.toolbar.upgrade() else {
            return;
        };
        let active = Active {
            source: self.clone(),
            list: list.downgrade(),
            directory: directory.downgrade(),
        };
        toolbar.connect_map(move |_| {
            ACTIVE.with_borrow_mut(|pages| pages.push(active.clone()));
        });
        toolbar.connect_unmap(|toolbar| {
            ACTIVE.with_borrow_mut(|pages| {
                pages.retain(|p| p.source.toolbar.upgrade().is_some_and(|t| t != *toolbar));
            });
        });
    }

    pub(super) fn capture(
        &self,
        list: &gtk::ListView,
        directory: &Directory,
        selected: &gtk::Bitset,
    ) -> Option<Capture> {
        let mut capture = self.context(list, directory)?;
        capture.icons =
            Capture::visible_icons(&capture.rows, &capture.view, &capture.overlay, |item| {
                selected.contains(item.position())
            });
        (!capture.icons.is_empty()).then_some(capture)
    }

    fn context(&self, list: &gtk::ListView, directory: &Directory) -> Option<Capture> {
        let toolbar = self.toolbar.upgrade().filter(|w| w.is_mapped())?;
        let window = toolbar.root().and_downcast::<gtk::Window>()?;
        cancel(&window);
        let toggle = window.application()?.lookup_action("animate-trash")?;
        if !toggle.state()?.get::<bool>()?
            || !window.settings().is_gtk_enable_animations()
            || !directory.is_local()
            || directory.is_library()
        {
            return None;
        }
        let overlay = window.child().and_downcast::<gtk::Overlay>()?;
        let target = self.target.upgrade()?;
        center(&target, &overlay)?;
        let owner = self.view.upgrade()?;
        let rows = self.rows.upgrade()?;
        let view = owner.file_widget(list);
        if !view.is_mapped() || crate::files::is_filmstrip(view) {
            return None;
        }
        Some(Capture {
            overlay,
            directory: directory.clone(),
            view: view.clone(),
            toolbar,
            target,
            toggle,
            rows: Rc::downgrade(owner.file_rows(&rows)),
            icons: Vec::new(),
        })
    }
}

impl Capture {
    fn visible_icons(
        rows: &Weak<FileMenu>,
        view: &gtk::Widget,
        overlay: &gtk::Overlay,
        matches: impl Fn(&gtk::ListItem) -> bool,
    ) -> Vec<Icon> {
        let Some(rows) = rows.upgrade() else {
            return Vec::new();
        };
        let mut visible = Vec::with_capacity(LIMIT);
        rows.matching_icons(matches, |pos, icon| {
            let index = visible.partition_point(|(i, _, _)| *i < pos);
            if index < LIMIT
                && icon.is_ancestor(view)
                && let Some(point) = center(icon.upcast_ref(), overlay)
            {
                if visible.len() == LIMIT {
                    visible.pop();
                }
                visible.insert(index, (pos, icon, point));
            }
        });
        visible
            .into_iter()
            .map(|(_, icon, center)| {
                // The folder and document glyphs are shared immutable paintables.
                // GTK theme icons can instead reuse the last painted frame.
                let image = match icon.paintable() {
                    Some(p) if p.is::<gdk::Texture>() => None,
                    Some(p) => Some(p),
                    None => Some(gtk::WidgetPaintable::new(Some(&icon)).current_image()),
                };
                Icon {
                    center,
                    size: icon.width().min(icon.height()).clamp(16, 80) as f32,
                    image,
                }
            })
            .collect()
    }
}

// The overlay owns at most one layer, invisible while waiting for its exact
// job. Removing it drops the observer, never the underlying file operation.
pub(crate) fn cancel(window: &gtk::Window) {
    if let Some(overlay) = window.child().and_downcast::<gtk::Overlay>()
        && let Some(layer) = overlay.last_child().and_downcast::<Layer>()
    {
        layer.stop();
    }
}

impl Capture {
    pub(super) fn observe(self, jobs: &Jobs, id: JobId) {
        self.watch(jobs, id, None);
    }

    fn watch(self, jobs: &Jobs, id: JobId, returning: Option<HashSet<PathBuf>>) {
        let layer: Layer = glib::Object::builder()
            .property("visible", false)
            .property("can-target", false)
            .property("focusable", false)
            .property("accessible-role", gtk::AccessibleRole::Presentation)
            .build();
        let landing = returning.map(|names| Landing {
            names,
            rows: self.rows,
            directory: self.directory.downgrade(),
            view: self.view.downgrade(),
        });
        layer.imp().reverse.set(landing.is_some());
        if landing.is_none() {
            layer.imp().icons.set(self.icons).ok();
        }
        layer.imp().target.set(Some(&self.target));
        layer
            .imp()
            .size
            .set((self.overlay.width(), self.overlay.height()));
        self.overlay.add_overlay(&layer);
        self.overlay.set_clip_overlay(&layer, true);
        layer.cancel_on(&self.directory, "notify::file");
        layer.cancel_on(&self.toolbar, "unmap");
        layer.cancel_on(&self.target, "unmap");
        layer.cancel_on(&self.view, "unmap");
        layer.cancel_on(&self.toggle, "notify::state");
        layer.cancel_on(&self.overlay.settings(), "notify::gtk-enable-animations");
        if let Some(scroll) = self
            .view
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        {
            layer.cancel_on(&scroll.vadjustment(), "value-changed");
            layer.cancel_on(&scroll.hadjustment(), "value-changed");
        }
        let jobs = jobs.clone();
        let weak = layer.downgrade();
        let submitted = Instant::now();
        let wait = glib::spawn_future_local(async move {
            let result = glib::future_with_timeout(DEADLINE, async {
                if !jobs.wait_for_success(id).await {
                    return None;
                }
                if let Some(landing) = landing {
                    let pending = landing.after_layout(&weak.upgrade()?)?;
                    pending.await.ok()?;
                }
                Some(())
            })
            .await;
            let Some(layer) = weak.upgrade() else { return };
            layer.imp().wait.take();
            if matches!(result, Ok(Some(())))
                && submitted.elapsed() < DEADLINE
                && layer.destination().is_some()
            {
                layer.play();
            } else {
                layer.stop();
            }
        });
        layer.imp().wait.set(Some(wait));
    }
}

struct Landing {
    names: HashSet<PathBuf>,
    directory: glib::WeakRef<Directory>,
    rows: Weak<FileMenu>,
    view: glib::WeakRef<gtk::Widget>,
}

impl Landing {
    // Monitor delivery can precede or follow the worker's completion. Measure
    // bound rows after GTK lays them out, once initially and once per refresh.
    fn after_layout(self, layer: &Layer) -> Option<oneshot::Receiver<()>> {
        let view = self.view.upgrade()?;
        let clock = view.frame_clock()?;
        let overlay = layer.parent().and_downcast::<gtk::Overlay>()?.downgrade();
        let directory = self.directory.upgrade()?;
        let dirty = Rc::new(Cell::new(true));
        let changed = dirty.clone();
        let weak = layer.downgrade();
        let handler = directory.connect_items_changed(move |_, _, _, _| {
            if let Some(layer) = weak.upgrade() {
                if layer.imp().icons.get().is_some() {
                    // A sort or filter changed the measured landing positions.
                    layer.stop();
                } else {
                    changed.set(true);
                }
            }
        });
        layer.track(&directory, handler);
        let (tx, rx) = oneshot::channel();
        let send = Cell::new(Some(tx));
        let weak = layer.downgrade();
        let handler = clock.connect_after_paint(move |_| {
            if !dirty.replace(false) {
                return;
            }
            let (Some(view), Some(overlay)) = (self.view.upgrade(), overlay.upgrade()) else {
                return;
            };
            let icons = Capture::visible_icons(&self.rows, &view, &overlay, |item| {
                item.item()
                    .and_downcast::<gio::FileInfo>()
                    .is_some_and(|info| self.names.contains(&info.name()))
            });
            if !icons.is_empty()
                && let Some(layer) = weak.upgrade()
                && let Some(tx) = send.take()
            {
                layer.imp().icons.set(icons).ok();
                let _ = tx.send(());
            }
        });
        layer.track(&clock, handler);
        view.queue_draw();
        Some(rx)
    }
}

fn pose(start: Point, end: Point, elapsed: i64) -> (Point, f32, f64) {
    let t = (elapsed as f32 / FLIGHT_US as f32).clamp(0., 1.);
    let q = t * t * (3. - 2. * t);
    let dx = end.x() - start.x();
    let dy = end.y() - start.y();
    let bend = (dx.abs() * 0.22).min(80.);
    let point = Point::new(
        start.x() + dx * q,
        start.y() + dy * q - 4. * bend * q * (1. - q),
    );
    (point, 1. - 0.85 * q, f64::from(((1. - t) * 3.).min(1.)))
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Layer {
        pub(super) icons: OnceCell<Vec<Icon>>,
        pub(super) target: glib::WeakRef<gtk::Widget>,
        pub(super) size: Cell<(i32, i32)>,
        pub(super) wait: Cell<Option<glib::JoinHandle<()>>>,
        pub(super) signals: RefCell<Vec<(glib::WeakRef<glib::Object>, glib::SignalHandlerId)>>,
        pub(super) elapsed: Cell<i64>,
        pub(super) reverse: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Layer {
        const NAME: &'static str = "OdysseyTrashFlight";
        type Type = super::Layer;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Layer {
        fn dispose(&self) {
            self.obj().disconnect_observers();
        }
    }

    impl WidgetImpl for Layer {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(end) = self.obj().destination() else {
                return;
            };
            let icons = self.icons.get().unwrap();
            for (index, icon) in icons.iter().enumerate() {
                let order = if self.reverse.get() {
                    icons.len() - 1 - index
                } else {
                    index
                };
                let age = self.elapsed.get() - order as i64 * STAGGER_US;
                if age >= FLIGHT_US {
                    continue;
                }
                let time = if self.reverse.get() {
                    FLIGHT_US - age
                } else {
                    age
                };
                let (point, scale, alpha) = pose(icon.center, end, time);
                let side = icon.size * scale;
                snapshot.save();
                snapshot.translate(&Point::new(point.x() - side / 2., point.y() - side / 2.));
                snapshot.push_opacity(alpha);
                icon.paint(snapshot, side);
                snapshot.pop();
                snapshot.restore();
            }
        }
    }
}

glib::wrapper! {
    pub struct Layer(ObjectSubclass<imp::Layer>)
        @extends gtk::Widget, @implements gtk::Buildable, gtk::ConstraintTarget;
}

impl Layer {
    fn destination(&self) -> Option<Point> {
        let overlay = self.parent().and_downcast::<gtk::Overlay>()?;
        if self.imp().size.get() != (overlay.width(), overlay.height()) {
            return None;
        }
        center(&self.imp().target.upgrade()?, &overlay)
    }

    fn cancel_on(&self, object: &impl IsA<glib::Object>, signal: &str) {
        let weak = self.downgrade();
        let handler = object.connect_local(signal, false, move |_| {
            if let Some(layer) = weak.upgrade() {
                layer.stop();
            }
            None
        });
        self.track(object, handler);
    }

    fn track(&self, object: &impl IsA<glib::Object>, handler: glib::SignalHandlerId) {
        self.imp()
            .signals
            .borrow_mut()
            .push((object.upcast_ref::<glib::Object>().downgrade(), handler));
    }

    fn disconnect_observers(&self) {
        if let Some(wait) = self.imp().wait.take() {
            wait.abort();
        }
        for (weak, id) in self.imp().signals.take() {
            if let Some(obj) = weak.upgrade() {
                obj.disconnect(id);
            }
        }
    }

    fn stop(&self) {
        self.disconnect_observers();
        if let Some(overlay) = self.parent().and_downcast::<gtk::Overlay>() {
            overlay.remove_overlay(self);
        }
    }

    fn play(&self) {
        let duration = FLIGHT_US + STAGGER_US * (self.imp().icons.get().unwrap().len() as i64 - 1);
        self.set_visible(true);
        let start = Cell::new(None);
        self.add_tick_callback(move |layer, clock| {
            let now = clock.frame_time();
            let initial = start.get().unwrap_or(now);
            start.set(Some(initial));
            if now - initial >= duration || layer.destination().is_none() {
                layer.stop();
                return glib::ControlFlow::Break;
            }
            layer.imp().elapsed.set(now - initial);
            layer.queue_draw();
            glib::ControlFlow::Continue
        });
    }
}

#[cfg(test)]
mod tests;
