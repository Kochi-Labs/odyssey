//! Icons and the single-row Gallery filmstrip reuse the same grid and tiles
//! over the same selection and directory that the details list uses.
mod thumbnails;

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::{Rc, Weak},
};

use gtk::{gio, glib, prelude::*};

use super::view::Mode;
use crate::{Directory, context_menu, jobs::Jobs};

const MIN_TILE_WIDTH: i32 = 96;
const MAX_COLUMNS: u32 = 16;

// GTK sizes its offscreen tile pool from max_columns. Round up in steps
// so small resizes don't repeatedly rebuild the pool. Before allocation
// allow the full layout.
fn icon_columns(width: i32) -> u32 {
    if width <= 0 {
        return MAX_COLUMNS;
    }
    (width as u32)
        .div_ceil(MIN_TILE_WIDTH as u32)
        .next_power_of_two()
        .min(MAX_COLUMNS)
}

pub(super) struct Grid {
    directory: Directory,
    hidden: gtk::ToggleButton,
    jobs: Jobs,
    active: OnceCell<Active>,
}

struct Active {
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
        if !mode.uses_grid() {
            if let Some(active) = self.active.get()
                && active.grid.model().is_some()
            {
                active.scroll.set_visible(false);
                active.grid.set_model(gtk::SelectionModel::NONE);
                details.set_visible(true);
                if take_focus {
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
            let tiles = Rc::new(Tiles::default());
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
            Active {
                scroll,
                grid,
                rows,
                tiles,
            }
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
        active.tiles.apply(size, strip || thumbnails);
        if active.grid.model().is_none() {
            if !strip {
                active.grid.set_max_columns(icon_columns(body.width()));
            }
            details.set_visible(false);
            active.grid.set_model(list.model().as_ref());
            active.scroll.set_visible(true);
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
    thumbnails: Cell<bool>,
    remote: Cell<bool>,
    dirty: Cell<bool>,
    size: Cell<i32>,
    recycled: RefCell<Vec<Weak<Tile>>>,
}

impl Tiles {
    fn apply(&self, size: i32, thumbnails: bool) {
        self.size.set(size);
        self.dirty.set(true);
        let changed = self.thumbnails.replace(thumbnails) != thumbnails;
        for tile in self.recycled.borrow().iter().filter_map(Weak::upgrade) {
            tile.resize(size);
            if changed {
                tile.bind(thumbnails, self.remote.get());
            }
        }
    }

    // GTK maps many offscreen tiles. Wait for layout before starting any
    // reads and cancel work as soon as its icon leaves the viewport.
    fn watch_viewport(self: &Rc<Self>, grid: &gtk::GridView, scroll: &gtk::ScrolledWindow) {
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
                        if grid.orientation() == gtk::Orientation::Vertical {
                            let columns = icon_columns(grid.width());
                            if columns != grid.max_columns() {
                                grid.set_max_columns(columns);
                            }
                        }
                        if tiles.thumbnails.get() || tiles.remote.get() {
                            let mut deferred = false;
                            for tile in tiles.recycled.borrow().iter().filter_map(Weak::upgrade) {
                                deferred |= tile.update_thumbnail(&grid);
                            }
                            if deferred {
                                thumbnails::when_available(&tiles, &grid);
                            }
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
            tile.resize(tiles.size.get());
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

struct Tile {
    item: glib::WeakRef<gtk::ListItem>,
    icon: gtk::Image,
    name: gtk::Label,
    candidate: RefCell<Option<(gio::FileInfo, gio::File)>>,
    request: RefCell<Option<thumbnails::Handle>>,
}

impl Tile {
    fn new(item: &gtk::ListItem) -> Self {
        let tile = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(6)
            .margin_end(6)
            .build();
        let icon = gtk::Image::builder()
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        let name = gtk::Label::builder()
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(1)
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
            item: item.downgrade(),
            icon,
            name,
            request: RefCell::default(),
            candidate: RefCell::default(),
        }
    }

    fn resize(&self, size: i32) {
        self.icon.set_pixel_size(size);
        self.name.set_width_request(size.max(MIN_TILE_WIDTH));
    }

    fn clear(&self) {
        self.candidate.take();
        self.request.take();
        self.icon.clear();
    }

    // Only queue saturation needs a retry. A cache hit or failed decode
    // stays resolved until the tile leaves the viewport or is rebound.
    fn update_thumbnail(&self, grid: &gtk::GridView) -> bool {
        let candidate = self.candidate.borrow();
        let Some((info, file)) = candidate.as_ref() else {
            return false;
        };
        let visible = self.icon.compute_bounds(grid).is_some_and(|bounds| {
            bounds.width() > 0.
                && bounds.height() > 0.
                && bounds.x() < grid.width() as f32
                && bounds.x() + bounds.width() > 0.
                && bounds.y() < grid.height() as f32
                && bounds.y() + bounds.height() > 0.
        });
        if !visible {
            if self.request.take().is_some() {
                let (mime, _) = gio::content_type_guess(Some(info.display_name().as_str()), None);
                self.icon.set_from_gicon(&gio::content_type_get_icon(&mime));
            }
        } else if self.request.borrow().is_none() {
            let Some(request) = thumbnails::request(info, file, &self.icon) else {
                return true;
            };
            self.request.replace(Some(request));
        }
        false
    }

    fn bind(&self, thumbnails: bool, remote: bool) {
        self.clear();
        let Some(info) = self
            .item
            .upgrade()
            .and_then(|item| item.item())
            .and_downcast::<gio::FileInfo>()
        else {
            self.name.set_label("");
            return;
        };
        let name = info.display_name();
        self.name.set_label(&name);
        self.name.set_tooltip_text(Some(&name));
        if !self.icon.is_mapped() {
            return;
        }
        if info.file_type() == gio::FileType::Directory {
            self.icon.set_icon_name(Some("folder"));
            return;
        }
        let (mime, _) = gio::content_type_guess(Some(name.as_str()), None);
        self.icon.set_from_gicon(&gio::content_type_get_icon(&mime));
        if (thumbnails || remote)
            && !info.boolean(gio::FILE_ATTRIBUTE_STANDARD_IS_SYMLINK)
            && !crate::read_denied(&info)
            && info.file_type() == gio::FileType::Regular
            && let Some(file) = info
                .attribute_object("standard::file")
                .and_downcast::<gio::File>()
            && ((thumbnails
                && file.is_native()
                && (crate::inspect::image_mime(&mime) || crate::inspect::desktop_thumbnail(&mime)))
                || (remote
                    && crate::inspect::image_mime(&mime)
                    && crate::inspect::thumbnail_candidate(&info)
                    && crate::inspect::remote(&file)))
        {
            self.candidate.replace(Some((info, file)));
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
    wait_for(|| active.grid.width() > 768 && active.grid.max_columns() == 16);
    window.set_default_size(500, 360);
    wait_for(|| active.grid.width() <= 768 && active.grid.max_columns() == 8);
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
fn icon_pool_allows_every_column_that_can_fit() {
    for (width, expected) in [
        (0, 16),
        (1, 1),
        (96, 1),
        (97, 2),
        (713, 8),
        (768, 8),
        (769, 16),
        (3840, 16),
    ] {
        assert_eq!(icon_columns(width), expected, "width {width}");
    }
}
