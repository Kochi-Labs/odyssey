//! Icons and the single-row Gallery filmstrip reuse the same grid and tiles
//! over the same selection and directory that the details list uses.
pub(crate) mod thumbnails;

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::{Rc, Weak},
};

use gtk::{gio, glib, prelude::*};

use super::{launcher, view::Mode};
use crate::{Directory, context_menu, jobs::Jobs};

const MAX_COLUMNS: u32 = 24;
const TILE_MARGIN: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IconLayout {
    pub size: i32,
    pub spacing: u32,
    pub lines: i32,
}

impl Default for IconLayout {
    fn default() -> Self {
        Self {
            size: 72,
            spacing: 1,
            lines: 2,
        }
    }
}

impl IconLayout {
    fn tile_width(self, size: i32) -> i32 {
        let padding = match self.spacing {
            0 => 10,
            2 => 64,
            _ => 32,
        };
        (size + padding).max(74)
    }

    fn vertical_margin(self) -> i32 {
        match self.spacing {
            0 => 1,
            2 => 10,
            _ => 4,
        }
    }
}

thread_local! {
    static LAYOUT: Cell<IconLayout> = Cell::default();
    static GRIDS: RefCell<Vec<Weak<Active>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn current_layout() -> IconLayout {
    LAYOUT.get()
}

pub(crate) fn set_layout(layout: IconLayout) {
    let previous = LAYOUT.replace(layout);
    if previous == layout {
        return;
    }
    GRIDS.with_borrow(|grids| {
        for active in grids.iter().filter_map(Weak::upgrade) {
            if active.grid.model().is_none()
                || active.grid.orientation() == gtk::Orientation::Horizontal
            {
                continue;
            }
            // Preserve each pane's zoom offset from the saved default.
            let size = active.tiles.size.get() + layout.size - previous.size;
            active
                .tiles
                .apply(size, active.tiles.thumbnails.get(), layout);
            if let Some(scale) = active.zoom.upgrade() {
                super::slider_pixels(&scale, size);
            }
            update_columns(&active.grid, active.grid.width(), size);
            active.grid.queue_resize();
        }
    });
}

// A file's name must never determine the width of every column. Bound the
// offscreen tile pool using the same width request as the visible tiles.
fn icon_columns(width: i32, size: i32) -> u32 {
    if width <= 0 {
        return MAX_COLUMNS;
    }
    let minimum = current_layout().tile_width(size) + 2 * TILE_MARGIN;
    (width as u32 / minimum as u32).clamp(1, MAX_COLUMNS)
}

fn update_columns(grid: &gtk::GridView, width: i32, size: i32) {
    let columns = icon_columns(width, size);
    if columns != grid.max_columns() {
        grid.set_max_columns(columns);
    }
}

pub(super) struct Grid {
    directory: Directory,
    hidden: gtk::ToggleButton,
    pub(super) jobs: Jobs,
    active: OnceCell<Rc<Active>>,
    pub(super) zoom: glib::WeakRef<gtk::Scale>,
}

struct Active {
    zoom: glib::WeakRef<gtk::Scale>,
    scroll: gtk::ScrolledWindow,
    grid: gtk::GridView,
    rows: Rc<context_menu::FileMenu>,
    tiles: Rc<Tiles>,
}

impl Grid {
    pub fn new(directory: &Directory, hidden: &gtk::ToggleButton, jobs: &Jobs) -> Self {
        Self {
            directory: directory.clone(),
            hidden: hidden.clone(),
            jobs: jobs.clone(),
            active: OnceCell::new(),
            zoom: glib::WeakRef::new(),
        }
    }

    pub fn visible_widget(&self) -> Option<&gtk::Widget> {
        self.active
            .get()
            .filter(|active| active.scroll.is_visible())
            .map(|active| active.grid.upcast_ref())
    }

    pub fn visible_rows(&self) -> Option<&Rc<context_menu::FileMenu>> {
        self.active
            .get()
            .filter(|a| a.scroll.is_visible())
            .map(|a| &a.rows)
    }

    pub fn focused_position(&self) -> Option<u32> {
        let active = self.active.get()?;
        active.rows.focused_position(&active.grid)
    }

    pub fn remote_thumbnails(&self, enabled: bool) {
        if let Some(active) = self.active.get() {
            let tiles = &active.tiles;
            if tiles.remote.replace(enabled) != enabled {
                for tile in tiles.recycled.borrow().iter().filter_map(Weak::upgrade) {
                    tile.bind(tiles.thumbnails.get(), enabled);
                }
                tiles.dirty.set(true);
                active.grid.queue_draw();
            }
        }
    }

    pub fn apply(
        &self,
        list: &gtk::ListView,
        mode: Mode,
        thumbnails: bool,
        size: i32,
        focus: Option<u32>,
        take_focus: bool,
    ) {
        let Some(details) = list.parent().and_downcast::<gtk::ScrolledWindow>() else {
            return;
        };
        if let Some(scale) = self.zoom.upgrade() {
            super::slider_pixels(&scale, size);
        }
        if !mode.uses_grid() {
            if let Some(active) = self.active.get()
                && active.grid.model().is_some()
            {
                active.scroll.set_visible(false);
                active.grid.set_model(gtk::SelectionModel::NONE);
                active.tiles.listing.clear();
                details.set_visible(true);
                if take_focus && focus.is_none() {
                    list.grab_focus();
                }
            }
            return;
        }
        let Some(body) = details.parent().and_downcast::<gtk::Box>() else {
            return;
        };
        let active = self.active.get_or_init(|| {
            let grid = gtk::GridView::builder()
                .min_columns(1)
                .max_columns(MAX_COLUMNS)
                .build();
            crate::accessibility::set_label(grid.upcast_ref(), &super::tr("Files"));
            let tiles = Rc::new(Tiles::default());
            let weak = Rc::downgrade(&tiles);
            self.directory.connect_local("leaving", false, move |_| {
                if let Some(tiles) = weak.upgrade() {
                    tiles.listing.clear();
                }
                None
            });
            let factory = tiles.factory();
            let rows =
                context_menu::install(&grid, &factory, &self.directory, &self.hidden, &self.jobs);
            grid.set_factory(Some(&factory));
            grid.connect_activate(glib::clone!(
                #[weak]
                list,
                move |_, position| list.emit_by_name::<()>("activate", &[&position])
            ));
            let scroll = gtk::ScrolledWindow::builder()
                .child(&grid)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .overlay_scrolling(false)
                .build();
            tiles.watch_viewport(&grid, &scroll);
            body.insert_child_after(&scroll, Some(&details));
            let active = Rc::new(Active {
                zoom: self.zoom.clone(),
                scroll,
                grid,
                rows,
                tiles,
            });
            GRIDS.with_borrow_mut(|grids| {
                grids.retain(|grid| grid.strong_count() > 0);
                grids.push(Rc::downgrade(&active));
            });
            active
        });
        let strip = mode == Mode::Gallery;
        if strip != (active.grid.orientation() == gtk::Orientation::Horizontal) {
            // Drop the previous scroll anchor when changing axes. Attaching
            // the same model below preserves file selection and sort order.
            active.grid.set_model(gtk::SelectionModel::NONE);
            active.scroll.set_vexpand(!strip);
            if strip {
                active.grid.set_max_columns(1);
                active.grid.set_orientation(gtk::Orientation::Horizontal);
                active
                    .scroll
                    .set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Never);
            } else {
                active.grid.set_orientation(gtk::Orientation::Vertical);
                active
                    .scroll
                    .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
            }
        }
        let layout = if strip {
            IconLayout::default()
        } else {
            current_layout()
        };
        active.tiles.apply(size, strip || thumbnails, layout);
        if active.grid.model().is_none() {
            if !strip {
                update_columns(&active.grid, body.width(), size);
            }
            details.set_visible(false);
            active.grid.set_model(list.model().as_ref());
            active.scroll.set_visible(true);
        } else if !strip {
            update_columns(&active.grid, active.grid.width(), size);
        }
        if !take_focus {
            return;
        }
        // A pattern command can select a different row from the keyboard
        // cursor. Arrow keys should start on the image shown in Gallery.
        let previewed = if strip {
            let selected = self.directory.selection_model().selection();
            (selected.size() == 1).then(|| selected.minimum())
        } else {
            None
        };
        if let Some(pos) = previewed.or(focus) {
            // A cached preview can appear before the next frame clock tick.
            // Focus an already mapped tile now so the first arrow key starts
            // there. Unbound tiles still need the scroll and tick fallback.
            if strip
                && let Some(row) = active.rows.bound_row(pos)
                && row.is_mapped()
                && row.grab_focus()
            {
                return;
            }
            active.rows.focus_position(&active.grid, pos);
        } else {
            active.grid.grab_focus();
        }
    }
}

#[derive(Default)]
struct Tiles {
    listing: thumbnails::Listing,
    layout: Cell<IconLayout>,
    thumbnails: Cell<bool>,
    remote: Cell<bool>,
    dirty: Cell<bool>,
    size: Cell<i32>,
    recycled: RefCell<Vec<Weak<Tile>>>,
}

impl Tiles {
    fn apply(&self, size: i32, thumbnails: bool, layout: IconLayout) {
        self.layout.set(layout);
        self.size.set(size);
        self.dirty.set(true);
        let changed = self.thumbnails.replace(thumbnails) != thumbnails;
        // Keep warm entries across zoom and layout changes, but drop the
        // current generation as soon as local thumbnails are turned off.
        if changed && !thumbnails {
            self.listing.clear();
        }
        for tile in self.recycled.borrow().iter().filter_map(Weak::upgrade) {
            tile.resize(size, layout);
            if changed {
                tile.bind(thumbnails, self.remote.get());
            }
        }
    }

    // GTK maps many offscreen tiles. Wait for layout before starting any
    // reads and cancel work as soon as its icon leaves the viewport.
    fn watch_viewport(self: &Rc<Self>, grid: &gtk::GridView, scroll: &gtk::ScrolledWindow) {
        crate::places::library::badges::watch(self, |view| {
            for row in view.recycled.borrow().iter().filter_map(Weak::upgrade) {
                if let Some(item) = row.item.upgrade() {
                    crate::places::library::badges::bind(&row.name, &item);
                }
            }
        });
        for adjustment in [scroll.hadjustment(), scroll.vadjustment()] {
            let tiles = self.clone();
            adjustment.connect_value_changed(move |_| tiles.dirty.set(true));
            let tiles = self.clone();
            adjustment.connect_changed(move |_| tiles.dirty.set(true));
        }
        let handler = Rc::new(RefCell::new(None));
        grid.connect_realize(glib::clone!(
            #[weak(rename_to = tiles)]
            self,
            #[strong]
            handler,
            move |grid| {
                let Some(clock) = grid.frame_clock() else {
                    return;
                };
                let id = clock.connect_after_paint(glib::clone!(
                    #[weak]
                    grid,
                    #[weak]
                    tiles,
                    move |_| {
                        if !tiles.dirty.get() || !grid.is_mapped() {
                            return;
                        }
                        tiles.dirty.set(false);
                        crate::places::library::badges::schedule();
                        if grid.orientation() == gtk::Orientation::Vertical {
                            update_columns(&grid, grid.width(), tiles.size.get());
                        }
                        let mut deferred = false;
                        for tile in tiles.recycled.borrow().iter().filter_map(Weak::upgrade) {
                            deferred |= tile.update_visible(&grid, &tiles.listing);
                        }
                        if deferred {
                            thumbnails::when_available(&tiles, &grid);
                        }
                    }
                ));
                handler.replace(Some((clock, id)));
            }
        ));
        grid.connect_unrealize(move |_| {
            if let Some((clock, id)) = handler.take() {
                clock.disconnect(id);
            }
        });
    }

    fn factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let tiles = self.clone();
        factory.connect_setup(move |_, item| {
            let tile = Rc::new(Tile::new(item));
            tile.resize(tiles.size.get(), tiles.layout.get());
            let mut recycled = tiles.recycled.borrow_mut();
            if recycled.len() == recycled.capacity() {
                recycled.retain(|tile| tile.strong_count() > 0);
            }
            recycled.push(Rc::downgrade(&tile));
            tile.icon.connect_map(glib::clone!(
                #[weak]
                tile,
                #[strong]
                tiles,
                move |_| {
                    tiles.dirty.set(true);
                    tile.bind(tiles.thumbnails.get(), tiles.remote.get());
                }
            ));
            tile.icon.connect_unmap(glib::clone!(
                #[weak]
                tile,
                move |_| tile.clear()
            ));
            let tiles = tiles.clone();
            item.connect_item_notify(move |_| {
                tiles.dirty.set(true);
                tile.bind(tiles.thumbnails.get(), tiles.remote.get())
            });
        });
        factory
    }
}

enum Artwork {
    Launcher,
    Media(Option<crate::inspect::ThumbnailKind>),
}

struct Tile {
    container: gtk::Box,
    item: glib::WeakRef<gtk::ListItem>,
    icon: gtk::Image,
    name: gtk::Label,
    named: Cell<bool>,
    candidate: RefCell<Option<(gio::FileInfo, gio::File, Artwork)>>,
    request: RefCell<Option<thumbnails::Handle>>,
}

impl Tile {
    fn fallback(&self, mime: &str) {
        if let Some(paper) = crate::finder_icons::document(mime) {
            self.icon.remove_css_class("odyssey-folder-icon");
            if self.icon.paintable().as_ref() != Some(&paper) {
                self.icon.set_paintable(Some(&paper));
            }
        } else {
            super::bind_file_icon(&self.icon, mime);
        }
    }

    fn new(item: &gtk::ListItem) -> Self {
        let tile = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .margin_start(TILE_MARGIN)
            .margin_end(TILE_MARGIN)
            .build();
        let icon = gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .halign(gtk::Align::Center)
            .css_classes(["odyssey-file-icon"])
            .build();
        // Unbroken names must wrap inside a tile as well. Otherwise GTK
        // takes the longest token as the minimum width for every column.
        let attributes = gtk::pango::AttrList::new();
        attributes.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
        let name = gtk::Label::builder()
            .css_classes(["od-grid-name"])
            .attributes(&attributes)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .halign(gtk::Align::Center)
            .lines(2)
            .justify(gtk::Justification::Center)
            .yalign(0.)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .build();
        tile.append(&icon);
        tile.append(&name);
        item.set_child(Some(&tile));
        let heading = OnceCell::new();
        item.connect_item_notify(move |item| {
            let info = item.item().and_downcast::<gio::FileInfo>();
            super::group_heading(&heading, info.as_ref(), || {
                item.child().and_downcast::<gtk::Box>().expect("grid tile")
            });
        });
        Self {
            container: tile,
            item: item.downgrade(),
            icon,
            name,
            named: Cell::default(),
            request: RefCell::default(),
            candidate: RefCell::default(),
        }
    }

    fn resize(&self, size: i32, layout: IconLayout) {
        self.icon.set_pixel_size(size);
        self.container.set_width_request(layout.tile_width(size));
        self.container.set_margin_top(layout.vertical_margin());
        self.container.set_margin_bottom(layout.vertical_margin());
        self.name.set_lines(layout.lines);
        self.name.set_wrap(layout.lines > 1);
    }

    fn clear(&self) {
        self.cancel_preview();
        self.icon.clear();
    }

    fn cancel_preview(&self) {
        self.candidate.take();
        self.request.take();
        self.icon.remove_css_class("od-page-preview");
    }

    // Only queue saturation needs a retry. A cache hit or failed decode
    // stays resolved until the tile leaves the viewport or is rebound.
    fn update_visible(&self, grid: &gtk::GridView, listing: &thumbnails::Listing) -> bool {
        let visible = |widget: &gtk::Widget| {
            widget.compute_bounds(grid).is_some_and(|bounds| {
                bounds.width() > 0.
                    && bounds.height() > 0.
                    && bounds.x() < grid.width() as f32
                    && bounds.x() + bounds.width() > 0.
                    && bounds.y() < grid.height() as f32
                    && bounds.y() + bounds.height() > 0.
            })
        };
        // As in Details, install the relation once per displayed widget.
        // The label follows subsequent binds, even with thumbnails disabled.
        if !self.named.get()
            && visible(self.container.upcast_ref())
            && let Some(wrapper) = self.container.parent()
        {
            crate::accessibility::file_row(&wrapper, &self.name);
            self.named.set(true);
        }
        let candidate = self.candidate.borrow();
        let Some((info, file, kind)) = candidate.as_ref() else {
            return false;
        };
        if !visible(self.icon.upcast_ref()) {
            if self.request.take().is_some() {
                self.fallback(&super::filename_mime(&info.display_name()));
            }
        } else if self.request.borrow().is_none() {
            let request = match kind {
                Artwork::Launcher => {
                    thumbnails::Handle::Launcher(launcher::request(info, file, &self.icon))
                }
                Artwork::Media(kind) => {
                    let Some(handle) = thumbnails::request(listing, info, file, &self.icon, *kind)
                    else {
                        return true;
                    };
                    handle
                }
            };
            self.request.replace(Some(request));
        }
        false
    }

    fn bind(&self, thumbnails: bool, remote: bool) {
        self.cancel_preview();
        if let Some(item) = self.item.upgrade() {
            crate::places::library::badges::bind(&self.name, &item);
        }
        let Some(info) = self
            .item
            .upgrade()
            .and_then(|item| item.item())
            .and_downcast::<gio::FileInfo>()
        else {
            self.icon.clear();
            self.name.set_label("");
            self.name.set_tooltip_text(None);
            return;
        };
        let name = info.display_name();
        // Pango limits lines per paragraph. Keep unusual filenames in one
        // paragraph while retaining the original text in the tooltip.
        let separators = ['\r', '\n', '\u{2028}', '\u{2029}'];
        if self.name.tooltip_text().as_ref() != Some(&name) {
            let display = if name.contains(separators) {
                std::borrow::Cow::Owned(name.replace(separators, "↵"))
            } else {
                std::borrow::Cow::Borrowed(name.as_str())
            };
            self.name.set_label(&display);
            self.name.set_tooltip_text(Some(&name));
        }
        if !self.icon.is_mapped() {
            return;
        }
        if info.file_type() == gio::FileType::Directory {
            super::bind_folder_icon(&self.icon, &info);
            return;
        }
        let mime = super::filename_mime(&name);
        self.fallback(&mime);
        if name.ends_with(".desktop")
            && let Some(file) = info
                .attribute_object("standard::file")
                .and_downcast::<gio::File>()
            && launcher::candidate(&info, &file)
        {
            self.candidate
                .replace(Some((info, file, Artwork::Launcher)));
            return;
        }
        let kind = crate::inspect::ThumbnailKind::from_mime(&mime);
        let image = crate::inspect::image_mime(&mime);
        if (thumbnails || remote)
            && (kind.is_some() || image)
            && !info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
            && !crate::read_denied(&info)
            && info.file_type() == gio::FileType::Regular
            && let Some(file) = info
                .attribute_object("standard::file")
                .and_downcast::<gio::File>()
            && ((thumbnails
                && file.is_native()
                && (kind.is_some() || (image && crate::inspect::local_image_candidate(&info))))
                || (remote
                    && image
                    && crate::inspect::thumbnail_candidate(&info)
                    && crate::inspect::remote(&file)))
        {
            use crate::inspect::ThumbnailKind::{Pdf, Word};
            if matches!(kind, Some(Pdf | Word(_))) {
                self.icon.add_css_class("od-page-preview");
            }
            self.candidate
                .replace(Some((info, file, Artwork::Media(kind))));
        }
    }
}

// Runs on the GTK test thread with an actual file monitor and recycled tiles.
#[cfg(test)]
pub(super) fn verify_thumbnails() {
    use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
    use rustix::fs::inotify;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[track_caller]
    fn wait_for(ready: impl Fn() -> bool) {
        let limit = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < limit, "timed out waiting for thumbnails");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let folder = glib::mkdtemp(std::env::temp_dir().join("odyssey-grid-XXXXXX")).unwrap();
    let png = |size| {
        let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, size, size).unwrap();
        pixels.fill(0x00ff00ff);
        pixels.save_to_bufferv("png", &[]).unwrap()
    };
    let image = png(11);
    let first = folder.join("000.png");
    for n in 0..500 {
        fs::write(folder.join(format!("{n:03}.png")), &image).unwrap();
    }
    let long_name = "002 release notes\nfor a project with a very long filename.png";
    fs::rename(folder.join("002.png"), folder.join(long_name)).unwrap();
    let reads = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(&reads, &first, inotify::WatchFlags::ACCESS).unwrap();
    let directory = Directory::for_folder(&gio::File::for_path(&folder));
    let model = directory.selection_model();
    let list = gtk::ListView::new(Some(model.clone()), None::<gtk::SignalListItemFactory>);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&gtk::ScrolledWindow::builder().child(&list).build());
    let window = gtk::Window::builder()
        .default_width(500)
        .default_height(360)
        .child(&content)
        .build();
    let grid = Grid::new(&directory, &gtk::ToggleButton::new(), &Jobs::default());
    window.present();
    grid.apply(&list, Mode::Icons, false, 64, None, true);
    let active = grid.active.get().unwrap();
    let tile = |name: &str| {
        active
            .tiles
            .recycled
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|tile| tile.icon.is_mapped() && tile.name.text() == name)
    };
    let width = |name: &str| {
        tile(name)?
            .icon
            .paintable()
            .and_downcast::<gtk::gdk::Texture>()
            .map(|t| t.width())
    };
    wait_for(|| {
        active.grid.height() > 0
            && tile("000.png").is_some_and(|t| t.icon.height() > 0 && t.icon.gicon().is_some())
    });
    let caption = tile(&long_name.replace('\n', "↵")).unwrap().name.clone();
    assert_eq!(caption.layout().line_count(), 2);
    assert_eq!(caption.tooltip_text().as_deref(), Some(long_name));
    drop(caption);
    let mut events = [0; 128];
    assert_eq!(
        rustix::io::read(&reads, &mut events),
        Err(rustix::io::Errno::WOULDBLOCK)
    );
    // Clip the first icon but leave its label visible. GTK can map just
    // the intersecting rows, with no fully offscreen row to sample.
    let adjustment = active.scroll.vadjustment();
    let bounds = |t: &Tile| t.icon.compute_bounds(&active.grid).unwrap();
    let first_icon = bounds(&tile("000.png").unwrap());
    adjustment.set_value(f64::from(first_icon.y() + first_icon.height() + 1.));
    wait_for(|| {
        tile("000.png").is_some_and(|t| {
            let rect = bounds(&t);
            rect.y() + rect.height() <= 0.
        })
    });
    grid.apply(&list, Mode::Icons, true, 64, None, true);
    // Wait for a visible thumbnail to finish before testing the clipped one.
    wait_for(|| {
        active
            .tiles
            .recycled
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .any(|t| {
                t.icon
                    .paintable()
                    .is_some_and(|image| image.is::<gtk::gdk::Texture>())
            })
    });
    assert!(
        tile("000.png")
            .is_some_and(|t| t.candidate.borrow().is_some() && t.request.borrow().is_none())
    );
    assert_eq!(
        rustix::io::read(&reads, &mut events),
        Err(rustix::io::Errno::WOULDBLOCK)
    );
    adjustment.set_value(0.);
    wait_for(|| width("000.png") == Some(11));
    assert!(rustix::io::read(&reads, &mut events).unwrap() > 0);
    let old = match tile("001.png").unwrap().request.borrow().as_ref() {
        Some(thumbnails::Handle::Requested(cancel)) => cancel.clone(),
        _ => panic!("expected a native thumbnail request"),
    };
    fs::write(&first, png(17)).unwrap();
    wait_for(|| width("000.png") == Some(17));
    for step in [6, 2, 9, 4, 1, 10] {
        adjustment.set_value((adjustment.upper() - adjustment.page_size()) * f64::from(step) / 10.);
        glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(25)));
    }
    wait_for(|| old.is_cancelled() && width("499.png") == Some(11));
    grid.apply(&list, Mode::Icons, false, 64, None, true);
    wait_for(|| tile("499.png").is_some_and(|t| t.icon.gicon().is_some()));
    model.select_item(499, true);
    window.set_default_size(810, 360);
    let fitted = |size| active.grid.max_columns() == icon_columns(active.grid.width(), size);
    wait_for(|| active.grid.width() > 768 && fitted(64));
    let original = active.grid.max_columns();
    grid.apply(&list, Mode::Icons, false, 128, None, true);
    wait_for(|| fitted(128) && active.grid.max_columns() < original);
    grid.apply(&list, Mode::Icons, false, 64, None, true);
    wait_for(|| fitted(64) && active.grid.max_columns() == original);
    window.set_default_size(500, 360);
    wait_for(|| active.grid.width() <= 500 && fitted(64));
    assert!(model.is_selected(499));
    model.unselect_all();
    grid.apply(&list, Mode::Gallery, false, 64, None, true);
    wait_for(|| width("000.png") == Some(17));
    assert_eq!(active.grid.max_columns(), 1);
    grid.apply(&list, Mode::Gallery, false, 96, None, true);
    let horizontal = active.scroll.hadjustment();
    wait_for(|| !active.tiles.dirty.get() && horizontal.upper() > horizontal.page_size());
    horizontal.set_value(horizontal.upper() - horizontal.page_size());
    wait_for(|| width("499.png") == Some(11));
    window.close();
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn ico_suffix_is_a_thumbnail_candidate_without_mime_data() {
    for name in ["favicon.ico", "logo.ICO"] {
        assert!(crate::inspect::image_mime(&super::filename_mime(name)));
    }
}

#[test]
fn icon_pool_allows_every_column_that_can_fit() {
    assert_eq!(icon_columns(0, 96), MAX_COLUMNS);
    assert_eq!(icon_columns(1, 96), 1);
    assert_eq!(icon_columns(820, 72), 7);
    for size in [48, 64, 72, 96, 112, 144] {
        let width = current_layout().tile_width(size) + 2 * TILE_MARGIN;
        for count in 2..=MAX_COLUMNS {
            let boundary = width * count as i32;
            assert_eq!(icon_columns(boundary - 1, size), count - 1);
            assert_eq!(icon_columns(boundary, size), count);
            assert_eq!(icon_columns(boundary + 1, size), count);
        }
        assert_eq!(
            icon_columns(width * (MAX_COLUMNS as i32 + 1), size),
            MAX_COLUMNS
        );
    }
    assert_eq!(icon_columns(3840, 144), 21);
    assert_eq!(icon_columns(3840, 72), MAX_COLUMNS);
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn installed_launcher_icons_follow_changes_with_previews_off() {
    crate::tests::in_private_trash_session(
        "files::grid::installed_launcher_icons_follow_changes_with_previews_off",
        |_| {
            gtk::init().unwrap();
            let folder = glib::user_data_dir().join("applications");
            std::fs::create_dir_all(&folder).unwrap();
            let write = |icon: &str| {
                std::fs::write(
                    folder.join("test.desktop"),
                    format!("[Desktop Entry]\nType=Application\nName=Test\nIcon={icon}\n"),
                )
                .unwrap();
            };
            write("folder-symbolic");
            let directory = Directory::for_folder(&gio::File::for_path(&folder));
            let list = gtk::ListView::new(
                Some(directory.selection_model()),
                None::<gtk::SignalListItemFactory>,
            );
            let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
            content.append(&gtk::ScrolledWindow::builder().child(&list).build());
            let window = gtk::Window::builder()
                .default_width(500)
                .default_height(360)
                .child(&content)
                .build();
            let grid = Grid::new(&directory, &gtk::ToggleButton::new(), &Jobs::default());
            window.present();
            grid.apply(&list, Mode::Icons, false, 64, None, true);
            let active = grid.active.get().unwrap();
            let shows = |expected: &str| {
                active
                    .tiles
                    .recycled
                    .borrow()
                    .iter()
                    .filter_map(Weak::upgrade)
                    .any(|tile| {
                        tile.icon.is_mapped()
                            && tile.name.text() == "test.desktop"
                            && tile
                                .icon
                                .gicon()
                                .and_downcast::<gio::ThemedIcon>()
                                .is_some_and(|icon| {
                                    icon.names().iter().any(|name| name == expected)
                                })
                    })
            };
            crate::tests::wait_for(|| shows("folder-symbolic"));
            write("user-home-symbolic");
            crate::tests::wait_for(|| shows("user-home-symbolic"));
            window.close();
        },
    );
}
