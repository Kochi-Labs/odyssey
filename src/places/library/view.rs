//! Starred rows may belong to unrelated folders. Resolve the URI stored on the
//! row, never a basename under the current directory or a stale row position.
use super::{StarRead, View, display_component, organize, stars};
use crate::files::{bind_file_icon, filename_mime, grid::thumbnails};
use gtk::{gdk, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
};

pub(super) fn sort(rows: &mut [glib::BoxedAnyObject], order: u32) {
    match order {
        1 | 2 => {
            rows.sort_by_cached_key(|row| {
                let item = row.borrow::<stars::Item>();
                glib::casefold(basename(&item.uri))
            });
            if order == 2 {
                rows.reverse();
            }
        }
        3 => rows.sort_by_key(|r| std::cmp::Reverse(r.borrow::<stars::Item>().annotation.rating)),
        _ => {}
    }
}

fn basename(uri: &str) -> String {
    display_component(
        uri.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default(),
    )
}

#[derive(Default)]
struct Rows {
    rows: RefCell<Vec<Weak<Row>>>,
    dirty: Cell<bool>,
}

struct Row {
    item: glib::WeakRef<gtk::ListItem>,
    icon: gtk::Image,
    label: gtk::Label,
    location: Option<gtk::Label>,
    request: RefCell<Option<thumbnails::Handle>>,
    generation: Cell<u64>,
    checked: Cell<bool>,
}

impl Row {
    fn record(&self) -> Option<stars::Item> {
        let object = self
            .item
            .upgrade()?
            .item()?
            .downcast::<glib::BoxedAnyObject>()
            .ok()?;
        Some(object.borrow::<stars::Item>().clone())
    }

    fn cancel(&self) {
        self.request.take();
        self.generation.set(self.generation.get().wrapping_add(1));
        self.checked.set(false);
    }

    fn bind(&self) {
        self.cancel();
        self.icon.clear();
        self.icon.remove_css_class("odyssey-folder-icon");
        let Some(entry) = self.record() else { return };
        let path = entry.label();
        let name = basename(&entry.uri);
        if let Some(location) = &self.location {
            self.label.set_label(&name);
            let path = super::label_for_uri(&entry.uri);
            let parent = path.trim_end_matches('/').rsplit('/').nth(1).unwrap_or("");
            location.set_label(if parent.is_empty() { "/" } else { parent });
        } else {
            self.label.set_label(&path);
        }
        super::badges::display(
            self.location.as_ref().unwrap_or(&self.label),
            &entry.annotation.tags,
        );
        self.label.set_tooltip_text(Some(&path));
        bind_file_icon(&self.icon, &filename_mime(&name));
    }
}

impl Rows {
    fn factory(self: &Rc<Self>, grid: bool) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let rows = self.clone();
        factory.connect_setup(move |_, item| {
            let container = gtk::Box::new(
                if grid {
                    gtk::Orientation::Vertical
                } else {
                    gtk::Orientation::Horizontal
                },
                8,
            );
            container.set_margin_top(5);
            container.set_margin_bottom(5);
            let icon = gtk::Image::builder()
                .pixel_size(if grid { 64 } else { 24 })
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build();
            let label = gtk::Label::builder()
                .xalign(if grid { 0.5 } else { 0.0 })
                .hexpand(!grid)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build();
            if grid {
                container.set_width_request(112);
                label.set_max_width_chars(14);
                label.set_wrap(true);
                label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                label.set_lines(2);
                label.set_justify(gtk::Justification::Center);
            }
            container.append(&icon);
            container.append(&label);
            // A fixed line for the parent and badges disambiguates duplicate
            // names across folders without shifting icons in tagged cells.
            let location = grid.then(|| {
                let details = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                details.set_halign(gtk::Align::Center);
                let parent = gtk::Label::builder()
                    .max_width_chars(12)
                    .ellipsize(gtk::pango::EllipsizeMode::Middle)
                    .css_classes(["dim-label", "caption"])
                    .build();
                details.append(&parent);
                container.append(&details);
                parent
            });
            item.set_child(Some(&container));
            let row = Rc::new(Row {
                item: item.downgrade(),
                icon,
                label,
                location,
                request: RefCell::default(),
                generation: Cell::default(),
                checked: Cell::default(),
            });
            rows.rows.borrow_mut().push(Rc::downgrade(&row));
            let dirty = rows.clone();
            item.connect_item_notify(move |_| {
                row.bind();
                dirty.dirty.set(true);
            });
        });
        factory
    }

    fn find(&self, widget: &gtk::Widget) -> Option<u32> {
        self.rows
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .find_map(|row| {
                let item = row.item.upgrade()?;
                let outer = item.child()?.parent()?;
                (item.position() != gtk::INVALID_LIST_POSITION
                    && (widget == &outer || widget.is_ancestor(&outer)))
                .then(|| item.position())
            })
    }
}

pub(super) fn install(
    view: &Rc<View>,
    stack: &gtk::Stack,
    scroll: &gtk::ScrolledWindow,
    content: &gtk::Box,
    actions: &gio::SimpleActionGroup,
    controls: Rc<Controls>,
) {
    let list = controls.list.upgrade().unwrap();
    list.set_enable_rubberband(true);
    let open = controls.buttons[0].upgrade().unwrap();
    let list_rows = Rc::new(Rows::default());
    list.set_factory(Some(&list_rows.factory(false)));
    let grid_rows = Rc::new(Rows::default());
    let grid = gtk::GridView::new(Some(view.selection.clone()), Some(grid_rows.factory(true)));
    grid.set_enable_rubberband(true);
    crate::context_menu::install_background_click(grid.upcast_ref());
    grid.set_min_columns(1);
    grid.set_max_columns(32);
    grid.set_widget_name("odyssey-library-grid");
    grid.connect_activate(glib::clone!(
        #[weak]
        view,
        #[weak]
        open,
        move |_, position| {
            view.selection.select_item(position, true);
            open.emit_clicked();
        }
    ));
    let grid_scroll = gtk::ScrolledWindow::builder()
        .child(&grid)
        .vexpand(true)
        .build();
    stack.add_named(&grid_scroll, Some("icons"));
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let order = gtk::DropDown::from_strings(&["Location", "Name ↑", "Name ↓", "Rating ↓"]);
    order.set_tooltip_text(Some("Sort Starred"));
    order.connect_selected_notify(glib::clone!(
        #[weak]
        view,
        move |order| {
            view.order.set(order.selected());
            view.refilter()
        }
    ));
    toolbar.append(&order);
    let preview = gtk::CheckButton::with_label("Thumbnails");
    preview.set_active(
        actions
            .action_state("thumbnails")
            .and_then(|v| v.get::<bool>())
            .unwrap_or(true),
    );
    toolbar.append(&preview);
    let modes = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    modes.add_css_class("linked");
    let compact = gtk::ToggleButton::with_label("List");
    let icons = gtk::ToggleButton::with_label("Icons");
    icons.set_group(Some(&compact));
    compact.set_active(true);
    for (button, key, widget) in [
        (&compact, "list", list.upcast_ref::<gtk::Widget>()),
        (&icons, "icons", grid.upcast_ref()),
    ] {
        modes.append(button);
        button.connect_toggled(glib::clone!(
            #[weak]
            stack,
            #[weak]
            widget,
            #[weak]
            view,
            move |b| {
                if b.is_active() {
                    stack.set_visible_child_name(key);
                    let selection = view.selection.selection();
                    if !selection.is_empty() {
                        let _ = widget.activate_action(
                            "list.scroll-to-item",
                            Some(&selection.minimum().to_variant()),
                        );
                    }
                    widget.grab_focus();
                }
            }
        ));
    }
    toolbar.append(&modes);
    content.insert_child_after(&toolbar, stack.prev_sibling().as_ref());
    for (widget, rows, scroller) in [
        (list.upcast_ref::<gtk::Widget>(), list_rows, scroll),
        (grid.upcast_ref(), grid_rows, &grid_scroll),
    ] {
        controls.connect(widget, &rows);
        rows.watch(widget, scroller, &preview, view);
    }
}

pub(super) struct Controls {
    view: Weak<View>,
    parent: glib::WeakRef<gtk::ApplicationWindow>,
    directory: glib::WeakRef<crate::Directory>,
    jobs: crate::jobs::Jobs,
    list: glib::WeakRef<gtk::ListView>,
    buttons: [glib::WeakRef<gtk::Button>; 4],
}

impl Controls {
    pub(super) fn new(
        view: &Rc<View>,
        parent: &gtk::ApplicationWindow,
        directory: &crate::Directory,
        jobs: &crate::jobs::Jobs,
        list: &gtk::ListView,
        buttons: [&gtk::Button; 4],
    ) -> Rc<Self> {
        Rc::new(Self {
            view: Rc::downgrade(view),
            parent: parent.downgrade(),
            list: list.downgrade(),
            directory: directory.downgrade(),
            jobs: jobs.clone(),
            buttons: buttons.map(|b| b.downgrade()),
        })
    }

    fn connect(self: &Rc<Self>, widget: &gtk::Widget, rows: &Rc<Rows>) {
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_SECONDARY);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(glib::clone!(
            #[weak]
            widget,
            #[strong]
            rows,
            #[strong(rename_to=controls)]
            self,
            move |gesture, _, x, y| {
                let Some(view) = controls.view.upgrade() else {
                    return;
                };
                let Some(pos) = widget
                    .pick(x, y, gtk::PickFlags::DEFAULT)
                    .and_then(|w| rows.find(&w))
                else {
                    return;
                };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                if !view.selection.is_selected(pos) {
                    view.selection.select_item(pos, true);
                }
                controls.popup(
                    &widget,
                    &view,
                    gdk::Rectangle::new(x as i32, y as i32, 1, 1),
                );
            }
        ));
        widget.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            widget,
            #[strong]
            rows,
            #[strong(rename_to=controls)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, state| {
                if key != gdk::Key::Menu
                    && !(key == gdk::Key::F10 && state.contains(gdk::ModifierType::SHIFT_MASK))
                {
                    return glib::Propagation::Proceed;
                }
                if let Some(view) = controls.view.upgrade() {
                    let mut anchor =
                        gdk::Rectangle::new(widget.width() / 2, widget.height() / 2, 1, 1);
                    if let Some(focus) = widget.focus_child()
                        && let Some(pos) = rows.find(&focus)
                    {
                        if !view.selection.is_selected(pos) {
                            view.selection.select_item(pos, true);
                        }
                        if let Some(bounds) = focus.compute_bounds(&widget) {
                            anchor = gdk::Rectangle::new(
                                bounds.x() as i32,
                                bounds.y() as i32,
                                bounds.width() as i32,
                                bounds.height() as i32,
                            );
                        }
                    }
                    controls.popup(&widget, &view, anchor);
                }
                glib::Propagation::Stop
            }
        ));
        widget.add_controller(keys);
    }

    fn popup(self: &Rc<Self>, widget: &gtk::Widget, view: &Rc<View>, anchor: gdk::Rectangle) {
        let targets = Rc::new(view.selected_items());
        if targets.is_empty() {
            return;
        }
        let menu = gio::Menu::new();
        let actions = gio::SimpleActionGroup::new();
        let append = |key: &'static str, label: &str| {
            let action = gio::SimpleAction::new(key, None);
            let targets = targets.clone();
            let controls = self.clone();
            action.connect_activate(move |_, _| {
                let Some(view) = controls.view.upgrade() else {
                    return;
                };
                if view.star_read.get() == StarRead::Closed || view.selected_items() != *targets {
                    return;
                }
                match key {
                    "tags" => {
                        if let Some(parent) = controls.parent.upgrade() {
                            organize::edit_items(parent, view);
                        }
                    }
                    "properties" | "open-with" => controls.inspect(key, &targets[0]),
                    _ => {
                        let index = match key {
                            "open" => 0,
                            "show" => 1,
                            "copy" => 2,
                            _ => 3,
                        };
                        if let Some(button) = controls.buttons[index]
                            .upgrade()
                            .filter(|b| b.is_sensitive())
                        {
                            button.emit_clicked();
                        }
                    }
                }
            });
            actions.add_action(&action);
            menu.append(Some(label), Some(&format!("starred.{key}")));
        };
        if targets.len() == 1 {
            append("open", "Open");
            append("open-with", "Open With…");
            append("show", "Show in Folder");
            if super::copyable_location(&targets[0].uri).is_some() {
                append("copy", "Copy Location (URI)");
            }
            append("properties", "Properties");
        }
        append("tags", "Tags & Rating…");
        let count = targets.iter().filter(|item| item.starred).count();
        if count == 1 {
            append("unstar", "Unstar");
        } else if count > 1 {
            append("unstar", &format!("Unstar {count} Items"));
        }
        let popup = gtk::PopoverMenu::from_model(Some(&menu));
        popup.insert_action_group("starred", Some(&actions));
        crate::context_menu::present_context_menu(widget, &popup, anchor);
    }

    fn inspect(self: &Rc<Self>, action: &'static str, target: &stars::Item) {
        let item = target.clone();
        let controls = self.clone();
        glib::spawn_future_local(async move {
            let valid = gio::spawn_blocking(move || stars::validate(&item).map(|_| item)).await;
            let (Some(view), Some(list), Some(directory)) = (
                controls.view.upgrade(),
                controls.list.upgrade(),
                controls.directory.upgrade(),
            ) else {
                return;
            };
            if view.star_read.get() == StarRead::Closed {
                return;
            }
            let Ok(Ok(item)) = valid else {
                view.status
                    .set_label("This item changed or is unavailable.");
                return;
            };
            if view.selected_item().as_ref() != Some(&item) {
                return;
            }
            let file = gio::File::for_uri(&item.uri);
            if action == "properties" {
                crate::inspect::properties(&list, &directory, file, &controls.jobs);
            } else {
                crate::open_with::choose(list.upcast_ref(), file);
            }
        });
    }
}

impl Rows {
    // GTK maps a buffer of rows above and below the viewport. Check the actual
    // allocation before resolving any source path and drop offscreen requests.
    fn watch(
        self: &Rc<Self>,
        widget: &gtk::Widget,
        scroll: &gtk::ScrolledWindow,
        preview: &gtk::CheckButton,
        view: &Rc<View>,
    ) {
        for adjustment in [scroll.hadjustment(), scroll.vadjustment()] {
            let rows = self.clone();
            adjustment.connect_value_changed(move |_| rows.dirty.set(true));
            let rows = self.clone();
            adjustment.connect_changed(move |_| rows.dirty.set(true));
        }
        let rows = self.clone();
        preview.connect_toggled(glib::clone!(
            #[weak]
            widget,
            move |_| {
                rows.clear();
                widget.queue_draw();
            }
        ));
        let rows = self.clone();
        widget.connect_unmap(move |_| rows.clear());
        let clock_handler = Rc::new(RefCell::new(None));
        widget.connect_map(glib::clone!(
            #[strong]
            clock_handler,
            #[strong(rename_to=rows)]
            self,
            #[weak]
            preview,
            #[weak]
            view,
            move |widget| {
                let Some(clock) = widget.frame_clock() else {
                    return;
                };
                rows.dirty.set(true);
                let handle = clock.connect_after_paint(glib::clone!(
                    #[weak]
                    widget,
                    #[weak]
                    rows,
                    #[weak]
                    preview,
                    #[weak]
                    view,
                    move |_| {
                        if !rows.dirty.replace(false) || view.star_read.get() == StarRead::Closed {
                            return;
                        }
                        let visible = rows
                            .rows
                            .borrow()
                            .iter()
                            .filter_map(Weak::upgrade)
                            .collect::<Vec<_>>();
                        rows.rows.borrow_mut().retain(|r| r.strong_count() > 0);
                        let mut pending = Vec::new();
                        for row in visible {
                            if row.visible(&widget) {
                                if !row.checked.replace(true) {
                                    pending.push(row);
                                }
                            } else if row.checked.get() {
                                row.fallback();
                            }
                        }
                        resolve(pending, preview.is_active(), &widget);
                    }
                ));
                clock_handler.replace(Some((clock, handle)));
            }
        ));
        widget.connect_unmap(move |_| {
            if let Some((clock, handler)) = clock_handler.take() {
                clock.disconnect(handler);
            }
        });
    }

    fn clear(&self) {
        for row in self.rows.borrow().iter().filter_map(Weak::upgrade) {
            if row.checked.get() {
                row.fallback();
            }
        }
        self.dirty.set(true);
    }
}

impl Row {
    fn visible(&self, widget: &gtk::Widget) -> bool {
        self.icon.is_mapped()
            && self.icon.compute_bounds(widget).is_some_and(|b| {
                b.height() > 0.
                    && b.width() > 0.
                    && b.x() < widget.width() as f32
                    && b.y() < widget.height() as f32
                    && b.x() + b.width() > 0.
                    && b.y() + b.height() > 0.
            })
    }

    fn fallback(&self) {
        self.cancel();
        if let Some(item) = self.record() {
            self.icon.clear();
            self.icon.remove_css_class("odyssey-folder-icon");
            bind_file_icon(&self.icon, &filename_mime(&basename(&item.uri)));
        }
    }
}

// A native URI can still point inside a network mount or trigger autofs.
// Read the kernel's mount table once per viewport batch before touching any
// candidate. Exclude even local mounts nested beneath a blocked mount.
pub(super) fn excluded_mounts(table: &str) -> Option<Vec<PathBuf>> {
    let mut blocked = Vec::new();
    let mut root = false;
    for line in table.lines() {
        let (fields, source) = line.split_once(" - ")?;
        let mount = fields.split(' ').nth(4)?;
        root |= mount == "/";
        if !matches!(
            source.split(' ').next()?,
            "ext2"
                | "ext3"
                | "ext4"
                | "btrfs"
                | "xfs"
                | "tmpfs"
                | "vfat"
                | "exfat"
                | "ntfs3"
                | "f2fs"
                | "zfs"
                | "overlay"
        ) {
            blocked.push(PathBuf::from(
                mount
                    .replace(r"\040", " ")
                    .replace(r"\011", "\t")
                    .replace(r"\012", "\n")
                    .replace(r"\134", "\\"),
            ));
        }
    }
    root.then_some(blocked)
}

fn metadata(
    record: stars::Item,
    path: PathBuf,
    blocked: &[PathBuf],
) -> Option<(PathBuf, std::fs::Metadata)> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    if blocked.iter().any(|prefix| path.starts_with(prefix)) {
        return None;
    }
    let fd = openat2(
        CWD,
        &path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .ok()?;
    stars::validate(&record).ok()?;
    Some((path, std::fs::File::from(fd).metadata().ok()?))
}

fn resolve(rows: Vec<Rc<Row>>, preview: bool, widget: &gtk::Widget) {
    let mut targets = Vec::new();
    let mut records = Vec::new();
    for row in rows {
        if let Some(record) = row.record()
            && let Some(path) = crate::file_manager::local_uri(&record.uri)
        {
            targets.push((Rc::downgrade(&row), row.generation.get()));
            records.push((record, path));
        }
    }
    if records.is_empty() {
        return;
    }
    let widget = widget.downgrade();
    glib::spawn_future_local(async move {
        let result = gio::spawn_blocking(move || {
            let table = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
            let blocked = excluded_mounts(&table)?;
            Some(
                records
                    .into_iter()
                    .map(|(record, path)| metadata(record, path, &blocked))
                    .collect::<Vec<_>>(),
            )
        })
        .await;
        let Ok(Some(results)) = result else { return };
        let mut pending = Vec::new();
        for ((row, generation), entry) in targets.into_iter().zip(results) {
            let (Some((path, meta)), Some(current), Some(view)) =
                (entry, row.upgrade(), widget.upgrade())
            else {
                continue;
            };
            if current.generation.get() != generation || !current.visible(&view) {
                continue;
            }
            if meta.is_dir() {
                crate::folder_style::bind(&current.icon, Some(gio::File::for_path(path)));
            } else if preview && meta.is_file() {
                let mime = filename_mime(&path.file_name().unwrap_or_default().to_string_lossy());
                let kind = crate::inspect::ThumbnailKind::from_mime(&mime);
                let info = gio::FileInfo::new();
                info.set_size(meta.len() as i64);
                info.set_file_type(gio::FileType::Regular);
                if kind.is_some()
                    || (crate::inspect::image_mime(&mime)
                        && crate::inspect::local_image_candidate(&info))
                {
                    pending.push((row, generation, info, gio::File::for_path(path), kind));
                }
            }
        }
        // Only queue saturation returns None. Keep one backoff per batch,
        // with no further filesystem work and no strong widget references.
        let mut delay = 100;
        while !pending.is_empty() {
            pending.retain(|(row, generation, info, file, kind)| {
                let (Some(current), Some(view)) = (row.upgrade(), widget.upgrade()) else {
                    return false;
                };
                if current.generation.get() != *generation || !current.visible(&view) {
                    return false;
                }
                let Some(handle) = thumbnails::transient(info, file, &current.icon, *kind) else {
                    return true;
                };
                current.request.replace(Some(handle));
                false
            });
            if !pending.is_empty() {
                glib::timeout_future(std::time::Duration::from_millis(delay)).await;
                delay = (delay * 2).min(1000);
            }
        }
    });
}

#[test]
fn native_share_mounts_are_excluded_before_metadata_queries() {
    let mounts = "1 0 0:1 / / rw - ext4 /dev/root rw\n2 1 0:2 / /home rw - btrfs /dev/root rw\n3 2 0:3 / /home/team\\040files rw - cifs //server/files rw\n4 2 0:4 / /home/auto rw - autofs automount rw";
    let blocked = excluded_mounts(mounts).unwrap();
    let excluded = |s: &str| {
        blocked
            .iter()
            .any(|prefix| std::path::Path::new(s).starts_with(prefix))
    };
    assert!(excluded("/home/team files/photo.png"));
    assert!(excluded("/home/auto/a"));
    assert!(!excluded("/home/auto-local/b"));
    assert!(excluded_mounts("").is_none());
}
