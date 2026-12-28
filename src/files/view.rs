//! Display changes update only GTK's bounded set of recycled rows.
mod arrange;
mod plugins;
mod preferences;
mod zoom;
pub(crate) use preferences::{appearance, customize, folder_style, icon_layout, status_bar_action};

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use gtk::{gio, glib, prelude::*};

use super::grid::Grid;
use super::{
    Columns, GUTTER, column_headings,
    fields::{self, Widths},
    show_sort_order,
};
use crate::{
    Directory,
    context_menu::FileMenu,
    i18n::{mark, tr},
};

const ICON_SIZES: [i32; 7] = [12, 16, 20, 24, 32, 48, 64];
const MIN: i8 = -1;
const MAX: i8 = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Details,
    Compact,
    Icons,
    Gallery,
}

pub(crate) fn view_modes() -> impl Iterator<Item = (&'static str, &'static str)> {
    Mode::ALL.into_iter().map(Mode::definition)
}

impl Mode {
    const ALL: [Self; 4] = [Self::Details, Self::Compact, Self::Icons, Self::Gallery];

    // The stable v1 preference key is also the menu's action target.
    const fn definition(self) -> (&'static str, &'static str) {
        match self {
            Self::Details => ("details", mark("Details")),
            Self::Compact => ("compact", mark("Compact")),
            Self::Icons => ("icons", mark("Icons")),
            Self::Gallery => ("gallery", mark("Gallery")),
        }
    }

    const fn key(self) -> &'static str {
        self.definition().0
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == value)
    }

    fn menu() -> gio::Menu {
        let menu = gio::Menu::new();
        for mode in Self::ALL {
            let (key, label) = mode.definition();
            let item = gio::MenuItem::new(Some(&tr(label)), None);
            item.set_action_and_target_value(Some("win.view"), Some(&key.to_variant()));
            menu.append_item(&item);
        }
        menu
    }

    fn action() -> gio::SimpleAction {
        gio::SimpleAction::new_stateful(
            "view",
            Some(glib::VariantTy::STRING),
            &Self::default().key().to_variant(),
        )
    }

    fn connect(action: &gio::SimpleAction, apply: impl Fn(Self) + 'static) {
        action.connect_activate(move |_, value| {
            if let Some(mode) = value.and_then(|v| Self::parse(v.str()?)) {
                apply(mode);
            }
        });
    }

    pub fn uses_grid(self) -> bool {
        matches!(self, Self::Icons | Self::Gallery)
    }
}

pub(crate) fn gallery_active(action: &gio::SimpleAction) -> bool {
    action
        .state()
        .is_some_and(|s| s.str() == Some(Mode::Gallery.key()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    mode: Mode,
    thumbnails: bool,
    zoom: i8,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            thumbnails: true,
            zoom: 0,
        }
    }
}

impl Layout {
    pub fn compact(self) -> bool {
        self.mode == Mode::Compact
    }

    pub fn icon_size(self) -> i32 {
        let normal = if self.compact() { 1 } else { 2 };
        ICON_SIZES[(normal + self.zoom) as usize]
    }

    fn zoom_by(self, step: i8) -> Self {
        let zoom = if step == 0 {
            0
        } else {
            (self.zoom + step).clamp(MIN, MAX)
        };
        Self { zoom, ..self }
    }
}

pub(crate) struct View {
    pub headings: gtk::Box,
    grid: Grid,
    name: gtk::Label,
    layout: Cell<Layout>,
    zoom: gtk::Adjustment,
    revision: Cell<u64>,
    rows: RefCell<Vec<Weak<Columns>>>,
    pub(super) details_dirty: Rc<Cell<bool>>,
    reads: RefCell<Rc<super::DetailReads>>,
    pub menu: gio::Menu,
    directory: glib::WeakRef<Directory>,
    preferences: [Cell<Widths>; 2],
    visible: Cell<Widths>,
    viewport: Cell<i32>,
}

fn navigation_menu() -> gio::Menu {
    let navigation = gio::Menu::new();
    navigation.append(Some(&tr("Refresh Folder")), Some("win.refresh"));
    navigation.append(Some(&tr("Toggle Places")), Some("win.toggle-places"));
    navigation.append(Some(&tr("Folder Tree")), Some("win.folder-tree"));
    navigation.append(Some(&tr("Show Status Bar")), Some("app.show-status-bar"));
    #[cfg(feature = "trash-animation")]
    navigation.append(
        Some(&tr("Animate Move to Trash")),
        Some("app.animate-trash"),
    );
    navigation.append(Some(&tr("Appearance…")), Some("win.appearance"));
    navigation.append(
        Some(&tr("Customize This Folder…")),
        Some("win.customize-folder"),
    );
    navigation.append(
        Some(&tr("Customize Toolbar…")),
        Some("win.customize-toolbar"),
    );
    navigation.append(
        Some(&tr("Customize Sidebar…")),
        Some("win.customize-sidebar"),
    );
    navigation.append(Some(&tr("Plugins…")), Some("win.plugins"));
    let tools = gio::Menu::new();
    tools.append(
        Some(&tr("Desktop Integration…")),
        Some("win.desktop-integration"),
    );
    tools.append(Some(&tr("Find a Command…")), Some("win.commands"));
    tools.append(Some(&tr("Keyboard Shortcuts")), Some("win.shortcut-guide"));
    tools.append(Some(&tr("About Odyssey")), Some("win.support"));
    navigation.append_submenu(Some("Odyssey"), &tools);
    navigation
}

impl View {
    pub(crate) fn jobs(&self) -> &crate::jobs::Jobs {
        &self.grid.jobs
    }

    pub fn file_rows<'a>(&'a self, rows: &'a Rc<FileMenu>) -> &'a Rc<FileMenu> {
        self.grid.visible_rows().unwrap_or(rows)
    }

    pub fn file_widget<'a>(&'a self, list: &'a gtk::ListView) -> &'a gtk::Widget {
        self.grid
            .visible_widget()
            .unwrap_or_else(|| list.upcast_ref())
    }

    // Folder scans can finish before the queued layout and grouping reads.
    // Let both preferences start applying before revealing a requested file.
    pub async fn wait_for_preferences() {
        let (done, ready) = futures_channel::oneshot::channel();
        preferences::enqueue(async move {
            let _ = done.send(());
        });
        let _ = ready.await;
    }

    pub fn new(
        directory: &Directory,
        hidden: &gtk::ToggleButton,
        jobs: &crate::jobs::Jobs,
    ) -> Rc<Self> {
        let (headings, name) = column_headings(directory);
        let menu = gio::Menu::new();
        menu.append_section(None, &Mode::menu());
        menu.append(Some(&tr("Icon Layout…")), Some("win.icon-layout"));
        menu.append(Some(&tr("File Thumbnails")), Some("win.thumbnails"));
        menu.append(
            Some(&tr("Clear Thumbnail Cache…")),
            Some("win.clear-thumbnail-cache"),
        );
        menu.append(
            Some(&tr("Remote Thumbnails (1 MiB each)")),
            Some("win.remote-thumbnails"),
        );
        let view = Rc::new(Self {
            headings,
            grid: Grid::new(directory, hidden, jobs),
            name,
            layout: Cell::default(),
            zoom: gtk::Adjustment::new(0., MIN.into(), MAX.into(), 1., 1., 0.),
            revision: Cell::default(),
            rows: RefCell::default(),
            details_dirty: Rc::default(),
            reads: RefCell::default(),
            menu,
            directory: directory.downgrade(),
            preferences: [
                Cell::new(Widths::defaults(false)),
                Cell::new(Widths::defaults(true)),
            ],
            visible: Cell::new(Widths::NONE),
            viewport: Cell::new(0),
        });
        directory.watch_folder(glib::clone!(
            #[weak]
            view,
            move |_| view.apply(view.layout.get())
        ));
        view
    }

    pub(super) fn track(&self, columns: &Rc<Columns>) {
        columns.apply_layout(self.layout.get(), self.visible.get());
        let mut rows = self.rows.borrow_mut();
        if rows.len() == rows.capacity() {
            rows.retain(|weak| weak.strong_count() > 0);
        }
        rows.push(Rc::downgrade(columns));
    }

    #[cfg(test)]
    pub(crate) fn show_type_column(&self) {
        let mut widths = self.preferences[0].get();
        widths.0[fields::Field::Type as usize] = fields::Field::Type.default_width();
        self.set_widths(false, widths);
    }

    pub(super) fn set_widths(&self, trash: bool, next: Widths) {
        self.preferences[trash as usize].set(next);
        self.apply(self.layout.get());
    }

    fn apply(&self, layout: Layout) {
        let Some(directory) = self.directory.upgrade() else {
            return;
        };
        let widths = if layout.mode != Mode::Details {
            Widths::NONE
        } else {
            // Measure once per layout change, never during scrolling or binding.
            let digit = self.headings.create_pango_layout(Some("0")).pixel_size().0;
            self.preferences[directory.is_trash() as usize]
                .get()
                .fit_for_text(self.viewport.get(), layout.icon_size(), digit)
        };
        let previous_widths = self.visible.replace(widths);
        let previous = self.layout.replace(layout);
        self.zoom.set_value(layout.zoom.into());
        self.headings.set_visible(layout.mode == Mode::Details);
        self.name.set_margin_start(layout.icon_size() + GUTTER);
        let headings =
            std::iter::successors(self.headings.first_child(), |child| child.next_sibling());
        for (heading, width) in headings.skip(1).zip(widths.0) {
            heading.set_visible(width != 0);
            heading.set_width_request(width);
        }
        show_sort_order(&self.headings, directory.sort_order());
        // A folder change can update the sort indicator without changing
        // row geometry. Newly created rows get their layout in track().
        if previous_widths == widths
            && previous.compact() == layout.compact()
            && previous.icon_size() == layout.icon_size()
        {
            return;
        }
        for row in self.rows.borrow().iter().filter_map(Weak::upgrade) {
            row.apply_layout(layout, widths);
        }
    }

    pub fn install(
        self: &Rc<Self>,
        app: &gtk::Application,
        actions: &impl IsA<gio::ActionMap>,
        controls: &gtk::Box,
        body: &gtk::Box,
        list: &gtk::ListView,
        rows: &Rc<FileMenu>,
    ) {
        crate::accessibility::set_label(list.upcast_ref(), &tr("Files"));
        let clear = gio::SimpleAction::new("clear-thumbnail-cache", None);
        clear.connect_activate(glib::clone!(#[weak] list,move |_,_|{
            let Some(parent)=list.root().and_downcast::<gtk::Window>() else{return};
            glib::spawn_future_local(async move {
                let dialog=gtk::MessageDialog::builder().transient_for(&parent).modal(true).destroy_with_parent(true)
                    .text("Clear Odyssey’s saved thumbnails?").secondary_text("Only Odyssey’s disk cache will be removed. Original files are unchanged.").build();
                dialog.add_button(&tr("Cancel"),gtk::ResponseType::Cancel);
                dialog.add_button(&tr("Clear"),gtk::ResponseType::Accept);
                let response=dialog.run_future().await;dialog.close();
                if response==gtk::ResponseType::Accept && let Err(e)=crate::inspect::clear_thumbnail_cache().await{
                    crate::places::library::tag_ui::alert(&parent,&format!("Could not clear thumbnails: {e}"));
                }
            });
        }));
        actions.add_action(&clear);
        let mode = Mode::action();
        if let Some(directory) = self.directory.upgrade() {
            crate::inspect::install(body, list, &directory, &mode, actions, self.jobs());
            plugins::install(actions, body, &directory);
            folder_style::install(actions, body, &directory);
        }
        let thumbnails = gio::SimpleAction::new_stateful(
            "thumbnails",
            None,
            &self.layout.get().thumbnails.to_variant(),
        );
        thumbnails.set_enabled(false);
        let remote =
            gio::SimpleAction::new_stateful("remote-thumbnails", None, &false.to_variant());
        remote.set_enabled(false);
        remote.connect_activate(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |action, _| {
                let enabled = !action
                    .state()
                    .and_then(|v| v.get::<bool>())
                    .unwrap_or(false);
                action.set_state(&enabled.to_variant());
                view.grid.remote_thumbnails(enabled);
            }
        ));
        if let Some(directory) = self.directory.upgrade() {
            directory.connect_file_notify(glib::clone!(
                #[weak(rename_to = view)]
                self,
                #[weak]
                remote,
                move |_| {
                    remote.set_state(&false.to_variant());
                    view.grid.remote_thumbnails(false);
                }
            ));
        }
        actions.add_action(&remote);
        let zoom = gio::Menu::new();
        let smaller = gio::SimpleAction::new("zoom-out", None);
        let larger = gio::SimpleAction::new("zoom-in", None);
        let reset = gio::SimpleAction::new("zoom-reset", None);
        let controls_enabled = glib::clone!(
            #[weak]
            body,
            #[weak]
            smaller,
            #[weak]
            larger,
            #[weak]
            thumbnails,
            #[weak]
            remote,
            #[weak(rename_to = view)]
            self,
            move |layout: Layout| {
                let visible = body.get_visible();
                smaller.set_enabled(visible && layout.zoom > MIN);
                larger.set_enabled(visible && layout.zoom < MAX);
                remote.set_enabled(
                    visible
                        && layout.mode.uses_grid()
                        && view
                            .directory
                            .upgrade()
                            .is_some_and(|dir| crate::network::remote(&dir)),
                );
                thumbnails.set_enabled(
                    visible
                        && layout.mode == Mode::Icons
                        && view.directory.upgrade().is_some_and(|dir| dir.is_local()),
                );
            }
        );
        let change = glib::clone!(
            #[strong]
            controls_enabled,
            #[weak(rename_to = view)]
            self,
            #[weak]
            list,
            #[weak]
            rows,
            #[weak]
            mode,
            move |layout: Layout, restoring: bool| {
                // A late restore must not pull focus from the filter or another pane.
                let widget = view.file_widget(&list);
                let from_grid = view.layout.get().mode.uses_grid();
                let take_focus = !restoring
                    || list
                        .root()
                        .and_then(|root| root.focus())
                        .is_some_and(|focus| focus == *widget || focus.is_ancestor(widget));
                let focused = view
                    .grid
                    .focused_position()
                    .or_else(|| rows.focused_position(&list))
                    .or_else(|| {
                        let selected = list.model()?.selection();
                        (!selected.is_empty()).then(|| selected.minimum())
                    });
                view.revision.set(view.revision.get() + 1);
                view.apply(layout);
                controls_enabled(layout);
                view.grid.apply(
                    &list,
                    layout.mode,
                    layout.thumbnails,
                    layout.display_size(),
                    focused,
                    take_focus,
                );
                mode.set_state(&layout.mode.key().to_variant());
                if !layout.mode.uses_grid()
                    && let Some(pos) = focused
                {
                    // Restore the grid cursor immediately when possible.
                    // Focusing the list itself reuses its old cursor, which
                    // can differ from both the grid cursor and selection.
                    if from_grid
                        && take_focus
                        && !rows
                            .bound_row(pos)
                            .is_some_and(|row| row.is_mapped() && row.grab_focus())
                    {
                        rows.focus_position(&list, pos);
                    } else {
                        keep_visible(&list, pos);
                    }
                }
            }
        );
        self.connect_zoom(change.clone());
        let restore = change.clone();
        let change = move |layout| change(layout, false);
        Mode::connect(
            &mode,
            glib::clone!(
                #[strong]
                change,
                #[strong(rename_to = view)]
                self,
                move |mode| change(Layout {
                    mode,
                    ..view.layout.get()
                })
            ),
        );
        actions.add_action(&mode);
        thumbnails.connect_activate(glib::clone!(
            #[strong]
            change,
            #[strong(rename_to=view)]
            self,
            move |action, _| {
                let mut layout = view.layout.get();
                layout.thumbnails = !layout.thumbnails;
                change(layout);
                action.set_state(&layout.thumbnails.to_variant());
            }
        ));
        actions.add_action(&thumbnails);
        for (action, label, step, shortcuts) in [
            (
                &larger,
                tr("Zoom In"),
                1,
                &["<Control>plus", "<Control>equal", "<Control>KP_Add"][..],
            ),
            (
                &smaller,
                tr("Zoom Out"),
                -1,
                &["<Control>minus", "<Control>KP_Subtract"][..],
            ),
            (
                &reset,
                tr("Reset Zoom"),
                0,
                &["<Control>0", "<Control>KP_0"][..],
            ),
        ] {
            action.connect_activate(glib::clone!(
                #[strong]
                change,
                #[strong(rename_to = view)]
                self,
                move |_, _| change(view.layout.get().zoom_by(step))
            ));
            actions.add_action(action);
            let name = format!("win.{}", action.name());
            zoom.append(Some(&label), Some(&name));
            app.set_accels_for_action(&name, shortcuts);
        }
        self.menu.append_submenu(Some(&tr("Zoom")), &zoom);
        preferences::install(self, app, actions, body, move |layout| {
            restore(layout, true)
        });
        let columns = gio::SimpleAction::new("columns", None);
        columns.connect_activate(glib::clone!(
            #[strong(rename_to = view)]
            self,
            #[weak]
            list,
            move |_, _| {
                let Some(parent) = list.root().and_downcast::<gtk::Window>() else {
                    return;
                };
                let Some(directory) = view.directory.upgrade() else {
                    return;
                };
                let trash = directory.is_trash();
                fields::choose(
                    &view,
                    &parent,
                    trash,
                    view.preferences[trash as usize].get(),
                );
            }
        ));
        actions.add_action(&columns);
        self.menu
            .append(Some(&tr("Details Columns…")), Some("win.columns"));
        let button = crate::icon_menu(&tr("View"), "finder-group", "view-sort-ascending-symbolic");
        // The app-wide status toggle also belongs in count-only views.
        // Keep folder-specific actions out of their menu.
        let menu = self.menu.clone();
        // Both signal closures must reuse the same section after first open.
        let section = Rc::new(std::cell::OnceCell::new());
        let active_menu = move |body: &gtk::Box| {
            let navigation = section.get_or_init(|| {
                let navigation = navigation_menu();
                menu.append_section(None, &navigation);
                navigation
            });
            if body.get_visible() {
                menu.clone()
            } else {
                navigation.clone()
            }
        };
        let button = crate::menu_on_open(
            button,
            glib::clone!(
                #[weak]
                body,
                #[strong]
                active_menu,
                #[upgrade_or_default]
                move || active_menu(&body)
            ),
        );
        body.connect_visible_notify(glib::clone!(
            #[weak]
            button,
            move |body| {
                if let Some(menu) = button.popover().and_downcast::<gtk::PopoverMenu>() {
                    menu.set_menu_model(Some(&active_menu(body)));
                }
            }
        ));
        controls.append(&button);
        let update = glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[weak]
            mode,
            #[weak]
            reset,
            #[weak]
            columns,
            move |body: &gtk::Box| {
                let visible = body.get_visible();
                mode.set_enabled(visible);
                reset.set_enabled(visible);
                columns.set_enabled(visible);
                controls_enabled(view.layout.get());
            }
        );
        update(body);
        if let Some(directory) = self.directory.upgrade() {
            directory.connect_file_notify(glib::clone!(
                #[weak]
                body,
                #[strong]
                update,
                move |_| update(&body)
            ));
        }
        if let Some(directory) = self.directory.upgrade() {
            directory.connect_status_notify(glib::clone!(
                #[weak(rename_to = view)]
                self,
                #[weak]
                remote,
                #[weak]
                body,
                move |dir| {
                    if dir.is_local() {
                        return;
                    }
                    let available = crate::network::remote(dir);
                    if !available && remote.state().is_some_and(|s| s == true.to_variant()) {
                        remote.set_state(&false.to_variant());
                        view.grid.remote_thumbnails(false);
                    }
                    remote.set_enabled(
                        available && body.get_visible() && view.layout.get().mode.uses_grid(),
                    );
                }
            ));
        }
        body.connect_visible_notify(update);

        for property in ["gtk-font-name", "gtk-xft-dpi"] {
            list.settings().connect_closure(
                &format!("notify::{property}"),
                false,
                glib::closure_local!(
                    #[watch]
                    list,
                    #[weak(rename_to = view)]
                    self,
                    move |_: gtk::Settings, _: glib::ParamSpec| {
                        if list.width() > 0 {
                            glib::idle_add_local_once(move || view.apply(view.layout.get()));
                        }
                    }
                ),
            );
        }
        // Use the actual viewport width, excluding the vertical scrollbar.
        // Defer width changes until GTK finishes allocating its children.
        list.hadjustment()
            .expect("file scroller")
            .connect_changed(glib::clone!(
                #[weak]
                list,
                #[weak(rename_to = view)]
                self,
                move |_| {
                    glib::idle_add_local_once(move || {
                        let width = list.width();
                        if width > 0 && view.viewport.replace(width) != width {
                            let outer = view.headings.parent().map_or(width, |box_| box_.width());
                            view.headings.set_margin_end(16 + (outer - width).max(0));
                            view.apply(view.layout.get());
                        }
                    });
                }
            ));

        let adjustment = list.vadjustment().expect("file scroller");
        self.watch_details(list, &adjustment);

        // Avoid reacting to ordinary scrolling and to row height estimates.
        let size = Cell::new(0.);
        adjustment.connect_changed(glib::clone!(
            #[weak]
            list,
            #[strong]
            rows,
            move |adjustment| {
                if size.replace(adjustment.page_size()) != adjustment.page_size()
                    && list.is_mapped()
                    && let Some(pos) = rows.focused_position(&list)
                {
                    keep_visible(&list, pos);
                }
            }
        ));
    }

    fn watch_details(self: &Rc<Self>, list: &gtk::ListView, adjustment: &gtk::Adjustment) {
        crate::places::library::badges::watch(self, |view| {
            for row in view.rows.borrow().iter().filter_map(Weak::upgrade) {
                if let Some(item) = row.item.upgrade() {
                    crate::places::library::badges::bind(&row.name, &item);
                }
            }
        });
        // GTK maps a buffer of rows far beyond the viewport. Wait for the
        // final allocation and coalesce all binds and scrolls in this frame.
        let dirty = self.details_dirty.clone();
        adjustment.connect_value_changed(move |_| dirty.set(true));
        let dirty = self.details_dirty.clone();
        adjustment.connect_changed(move |_| dirty.set(true));
        // A blocked mount must not take a slot from the next folder.
        if let Some(directory) = self.directory.upgrade() {
            directory.connect_file_notify(glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |_| *view.reads.borrow_mut() = Rc::default()
            ));
        }
        let handler = Rc::new(RefCell::new(None));
        list.connect_realize(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[strong]
            handler,
            move |list| {
                let Some(clock) = list.frame_clock() else {
                    return;
                };
                let motion = ScrollMotion::default();
                let id = clock.connect_after_paint(glib::clone!(
                    #[weak]
                    list,
                    #[weak]
                    view,
                    move |clock| {
                        if list.is_mapped() && view.details_dirty.replace(false) {
                            // During consecutive large jumps the page will be gone by
                            // the time an asynchronous detail read can be painted.
                            // Keep names and icons current, then revisit the viewport
                            // on the very next frame, even if scrolling has stopped.
                            let y = list.vadjustment().expect("file scroller").value();
                            let rapid_scroll =
                                motion.rapid(y, list.height(), clock.frame_counter())
                                    && view.directory.upgrade().is_some_and(|d| d.is_local());
                            if rapid_scroll {
                                view.details_dirty.set(true);
                                clock.request_phase(gtk::gdk::FrameClockPhase::UPDATE);
                            }
                            if !rapid_scroll {
                                crate::places::library::badges::schedule();
                            }
                            let reads = view.reads.borrow().clone();
                            for row in view.rows.borrow().iter().filter_map(Weak::upgrade) {
                                row.query.load(&list, &row, &reads, rapid_scroll, y > 0.);
                            }
                        }
                    }
                ));
                handler.replace(Some((clock, id)));
            }
        ));
        list.connect_unrealize(move |_| {
            if let Some((clock, id)) = handler.take() {
                clock.disconnect(id);
            }
        });
    }
}

#[derive(Default)]
struct ScrollMotion {
    offset: Cell<f64>,
    last_jump: Cell<Option<i64>>,
}

impl ScrollMotion {
    fn rapid(&self, y: f64, height: i32, frame: i64) -> bool {
        let distance = (y - self.offset.replace(y)).abs();
        let jump = height > 0 && distance >= f64::from(height) / 2.;
        let previous = self.last_jump.replace(jump.then_some(frame));
        jump && previous == Some(frame - 1)
    }
}

fn keep_visible(list: &gtk::ListView, pos: u32) {
    // The next allocation updates both the viewport and estimated row heights.
    let initial = Cell::new(true);
    list.add_tick_callback(move |list, _| {
        if initial.replace(false) {
            return glib::ControlFlow::Continue;
        }
        if list.model().is_some_and(|model| pos < model.n_items()) {
            let _ = list.activate_action("list.scroll-to-item", Some(&pos.to_variant()));
        }
        glib::ControlFlow::Break
    });
}

// Called on the GTK thread with the 100,000-row selection fixture.
#[cfg(test)]
pub(crate) fn verify_display(app: &gtk::Application, directory: &Directory) {
    use std::time::{Duration, Instant};
    #[track_caller]
    fn wait_for(ready: impl Fn() -> bool) {
        let limit = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < limit, "timed out waiting for view layout");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    crate::style::install();
    let model = directory.selection_model();
    let selected = model.selection();
    let list = gtk::ListView::new(Some(model.clone()), None::<gtk::SignalListItemFactory>);
    let view = View::new(
        directory,
        &gtk::ToggleButton::new(),
        &crate::jobs::Jobs::default(),
    );
    let factory = super::entry_rows(&view);
    let rows = crate::context_menu::install(
        &list,
        &factory,
        directory,
        &gtk::ToggleButton::new(),
        &crate::jobs::Jobs::default(),
    );
    list.set_factory(Some(&factory));
    list.add_css_class("odyssey-list");
    let scroll = gtk::ScrolledWindow::builder()
        .overlay_scrolling(false)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&list)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&controls);
    content.append(&view.headings);
    content.append(&scroll);
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .default_width(560)
        .default_height(380)
        .child(&content)
        .build();
    view.install(app, &window, &controls, &content, &list, &rows);
    let css = gtk::CssProvider::new();
    css.load_from_data(".large-test-name .odyssey-file-name { font-size: 24px; }");
    list.add_css_class("large-test-name");
    let display = gtk::prelude::WidgetExt::display(&window);
    gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_USER);
    window.present();
    let adjustment = scroll.vadjustment();
    wait_for(|| adjustment.page_size() > 0. && adjustment.upper() > 100_000.);
    // GTK may map hundreds of rows beyond the viewport. These synthetic
    // files do not exist, so count requests independently of successful reads.
    let requests = || {
        view.rows
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .map(|row| row.query.requests.get())
            .sum::<usize>()
    };
    wait_for(|| requests() > 0);
    let first_page = requests();
    let visible_limit = (adjustment.page_size() / 12.).ceil() as usize + 2;
    assert!(
        first_page <= visible_limit,
        "{first_page} detail requests for a {}px viewport",
        adjustment.page_size()
    );
    let first = view
        .rows
        .borrow()
        .iter()
        .filter_map(Weak::upgrade)
        .find(|row| row.item.upgrade().is_some_and(|item| item.position() == 0))
        .expect("first visible row");
    let icon_rows = view
        .rows
        .borrow()
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|row| row.icon.get().is_some())
        .count();
    // Default Details has a 20 px icon and two 7 px margins. Larger fonts
    // can only reduce the number of rows that fit in the first page.
    const DETAIL_HEIGHT: u32 = 20 + 2 * 7;
    let initial = (crate::INITIAL_WINDOW_HEIGHT as u32).div_ceil(DETAIL_HEIGHT) as usize;
    let viewport = (adjustment.page_size() / f64::from(DETAIL_HEIGHT)).ceil() as usize;
    assert!(
        icon_rows <= initial.max(viewport + 2),
        "{icon_rows} icons allocated before scrolling"
    );
    // The test folder is ungrouped. Only rows prepared for an icon need
    // a horizontal container. Buffered names still expose the actual file.
    for row in view.rows.borrow().iter().filter_map(Weak::upgrade) {
        assert_eq!(row.row.get().is_some(), row.icon.get().is_some());
        if row.icon.get().is_none() {
            assert!(
                row.name.tooltip_text().is_none(),
                "eager tooltip in overscan"
            );
        }
        if row.row.get().is_none()
            && let Some(item) = row.item.upgrade()
        {
            assert_eq!(item.child().as_ref(), Some(row.name.upcast_ref()));
            if let Some(info) = item.item().and_downcast::<gio::FileInfo>() {
                assert_eq!(row.name.text(), info.display_name());
            }
        }
    }
    let detail_rows = view
        .rows
        .borrow()
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|row| row.fields.iter().any(|cell| cell.get().is_some()))
        .count();
    assert!(
        detail_rows <= visible_limit,
        "{detail_rows} rows allocated detail labels for a {}px viewport",
        adjustment.page_size()
    );
    wait_for(|| first.query.request.borrow().is_none());
    assert_eq!(
        first.name.tooltip_text().as_deref(),
        Some(first.name.text().as_str())
    );
    let size = first.fields[super::Field::Size as usize]
        .get()
        .expect("visible size column");
    assert_eq!(size.text(), "—");
    assert_eq!(size.tooltip_text().as_deref(), Some("Size unavailable"));
    wait_for(|| size.width() > 0);
    assert_eq!(first.name.margin_end(), 0);
    assert_eq!(first.name.margin_start(), 0);
    assert_eq!(first.icon.get().unwrap().width(), 20);
    // Compare against a row still in GTK's overscan buffer, if present.
    // Loading Size and Modified must leave the same space for Name.
    if let Some(buffered) = view
        .rows
        .borrow()
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|row| row.content().is_mapped() && !row.has_fields() && row.name.width() > 0)
        .min_by_key(|row| row.icon.get().is_some())
    {
        let [size, modified, ..] = first.widths.get().0;
        let inset = if buffered.row.get().is_none() {
            super::ROW_INSET
        } else {
            0
        };
        assert_eq!(
            buffered.name.margin_end(),
            inset + size + modified + 2 * super::GUTTER
        );
        assert_eq!(buffered.name.width(), first.name.width());
        assert_eq!(buffered.content().height(), first.content().height());
        if buffered.icon.get().is_none() {
            assert_eq!(buffered.name.margin_start(), inset + 20 + super::GUTTER);
        }
    }
    adjustment.set_value(1.);
    wait_for(|| !view.details_dirty.get());
    assert_eq!(first.query.requests.get(), 1, "retry on a one-pixel scroll");
    drop(first);
    let last = || {
        view.rows
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|row| row.content().is_mapped() && row.name.text().starts_with("file-99999"))
    };
    let visible = || {
        last().is_some_and(|row| {
            row.content().compute_bounds(&list).is_some_and(|bounds| {
                bounds.y() >= 0. && bounds.y() + bounds.height() <= list.height() as f32
            })
        })
    };
    // Cross a transient page first. A stationary final page must still get
    // its details without waiting for another adjustment change.
    let clock = window.frame_clock().unwrap();
    let start = clock.frame_counter();
    adjustment.set_value(adjustment.upper() / 2.);
    wait_for(|| clock.frame_counter() > start);
    adjustment.set_value(adjustment.upper() - adjustment.page_size());
    wait_for(visible);
    wait_for(|| last().is_some_and(|row| row.query.requests.get() > 0));
    {
        let columns = last().unwrap();
        assert!(columns.icon.get().is_some());
        assert_eq!(
            columns.name.tooltip_text().as_deref(),
            Some(columns.name.text().as_str())
        );
        assert_eq!(columns.name.margin_start(), 0);
        assert_eq!(
            columns.item.upgrade().unwrap().child().as_ref(),
            Some(columns.row.get().unwrap().upcast_ref())
        );
    }
    rows.focus_position(&list, 99_999);
    wait_for(|| rows.focused_position(&list) == Some(99_999));
    assert!(last().unwrap().name.layout().is_ellipsized());
    assert!(
        app.actions_for_accel("<Control>0")
            .iter()
            .any(|a| a == "win.zoom-reset")
    );
    let icon_width = || last().and_then(|row| row.icon.get().map(|icon| icon.width()));
    list.activate_action("win.view", Some(&"compact".to_variant()))
        .unwrap();
    wait_for(|| visible() && !view.headings.is_visible() && icon_width() == Some(16));
    assert!(
        !last().unwrap().fields[super::Field::Size as usize]
            .get()
            .unwrap()
            .is_visible()
    );
    let width = list.width();
    window.set_default_size(310, 180);
    wait_for(|| list.width() < width && visible());
    assert!(last().unwrap().name.height() >= 24);
    for _ in 0..4 {
        list.activate_action("win.zoom-in", None).unwrap();
    }
    wait_for(|| visible() && icon_width() == Some(48));
    list.activate_action("win.zoom-reset", None).unwrap();
    wait_for(|| visible() && icon_width() == Some(16));
    list.activate_action("win.view", Some(&"details".to_variant()))
        .unwrap();
    wait_for(|| visible() && view.headings.is_visible() && icon_width() == Some(20));
    assert_eq!(rows.focused_position(&list), Some(99_999));
    list.activate_action("win.view", Some(&"icons".to_variant()))
        .unwrap();
    wait_for(|| view.grid.focused_position() == Some(99_999));
    let grid_rows = view.grid.visible_rows().unwrap().clone();
    assert!(grid_rows.tracked_rows() > 0);
    assert!(!view.headings.is_visible());
    assert!(selected.equals(&model.selection()));
    list.activate_action("win.view", Some(&"details".to_variant()))
        .unwrap();
    wait_for(visible);
    assert_eq!(grid_rows.tracked_rows(), 0);
    assert!(selected.equals(&model.selection()));
    assert_eq!(model.n_items(), 100_000);

    // Provide room for both metadata fields after exercising compact widths.
    window.set_default_size(560, 380);
    wait_for(|| list.width() > 530 && visible());
    // The same action as View → Details Columns. Traverse from the first
    // checkbox to the width control and switch from Size to Type.
    list.activate_action("win.columns", None).unwrap();
    let chooser = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
            .find(|d| d.title().as_deref() == Some("Details Columns") && d.is_mapped())
    };
    wait_for(|| chooser().is_some());
    let dialog = chooser().unwrap();
    let children = std::iter::successors(dialog.content_area().first_child(), |c| c.next_sibling())
        .filter_map(|c| c.downcast::<gtk::Box>().ok())
        .collect::<Vec<_>>();
    assert_eq!(children.len(), 3);
    let size = children[0]
        .first_child()
        .and_downcast::<gtk::CheckButton>()
        .unwrap();
    assert!(size.grab_focus() && size.activate());
    let kind = children[2]
        .first_child()
        .and_downcast::<gtk::CheckButton>()
        .unwrap();
    assert!(kind.grab_focus() && kind.activate());
    let width = children[2]
        .last_child()
        .and_downcast::<gtk::SpinButton>()
        .unwrap();
    assert!(width.grab_focus());
    // Wayland registers the first focused text input asynchronously. Let the
    // compositor process that request before the test closes the editor.
    display.sync();
    width.set_value(100.);
    dialog.response(gtk::ResponseType::Accept);
    assert_eq!(view.preferences[0].get().0, [0, 128, 100, 0, 0]);
    let type_header = view
        .headings
        .first_child()
        .unwrap()
        .next_sibling()
        .unwrap()
        .next_sibling()
        .unwrap()
        .next_sibling()
        .unwrap();
    wait_for(|| {
        let Some(row) = last() else { return false };
        let Some(label) = row.fields[super::Field::Type as usize].get() else {
            return false;
        };
        let Some(a) = type_header.compute_bounds(&content) else {
            return false;
        };
        let Some(b) = label.compute_bounds(&content) else {
            return false;
        };
        a.width() > 0. && a.width() == b.width() && (a.x() - b.x()).abs() < 1.
    });
    super::show_sort_order(
        &view.headings,
        super::SortOrder::default().activate(super::SortKey::Size),
    );
    assert!(view.name.text().contains("Size ↓"));
    gtk::style_context_remove_provider_for_display(&display, &css);
    window.close();
    super::grid::verify_thumbnails();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a private GTK display and D-Bus"]
    fn file_rows_follow_keyboard_focus_and_selection() {
        use crate::tests::{find, in_private_trash_session, wait_for};
        in_private_trash_session(
            "files::view::tests::file_rows_follow_keyboard_focus_and_selection",
            |home| {
                gtk::init().unwrap();
                let app = gtk::Application::builder()
                    .application_id("io.github.kochi_labs.Odyssey.FileRowTest")
                    .flags(gio::ApplicationFlags::NON_UNIQUE)
                    .build();
                app.register(gio::Cancellable::NONE).unwrap();
                for name in ["a.txt", "b.txt", "c.txt"] {
                    std::fs::write(home.join(name), []).unwrap();
                }
                let directory = Directory::for_folder(&gio::File::for_path(home));
                let model = directory.selection_model();
                let tabs = crate::show_browser(&app, directory.clone(), &Default::default());
                let page = tabs.initial_page();
                glib::MainContext::default().block_on(View::wait_for_preferences());
                wait_for(|| model.n_items() == 3 && page.list.is_mapped());
                let rows = || page.view.file_rows(&page.rows);
                let switch = |mode: &str| {
                    page.actions
                        .activate_action("view", Some(&mode.to_variant()));
                };
                let check = |pos, expected: &str, selected| {
                    wait_for(|| {
                        rows()
                            .bound_row(pos)
                            .is_some_and(|row| row.is_mapped() && row.width() > 0)
                    });
                    let row = rows().bound_row(pos).unwrap();
                    let label = find(&row, &|l: &gtk::Label| l.text() == expected).unwrap();
                    assert_eq!(
                        model.is_selected(pos),
                        selected,
                        "model selection for {expected}"
                    );
                    assert_eq!(
                        row.state_flags().contains(gtk::StateFlags::SELECTED),
                        selected,
                        "visible selection for {expected}"
                    );
                    crate::accessibility::assert_file_row(&row, &label, selected);
                };
                check(0, "a.txt", false);
                model.select_item(0, true);
                check(0, "a.txt", true);
                assert!(rows().bound_row(0).unwrap().grab_focus());
                switch("icons");
                wait_for(|| rows().focused_position(page.file_widget()) == Some(0));
                check(0, "a.txt", true);
                // Move only the cursor, as with Ctrl+Arrow. Returning to
                // Details should restore the cursor without selecting it.
                assert!(rows().bound_row(1).unwrap().grab_focus());
                check(1, "b.txt", false);
                switch("details");
                wait_for(|| rows().focused_position(page.file_widget()) == Some(1));
                check(1, "b.txt", false);
                check(0, "a.txt", true);
                model.select_item(1, true);
                check(1, "b.txt", true);
                check(0, "a.txt", false);
                directory.set_filter_text("b.txt");
                wait_for(|| model.n_items() == 1);
                check(0, "b.txt", true);
                switch("icons");
                check(0, "b.txt", true);
                directory.set_filter_text("");
                wait_for(|| model.n_items() == 3);
                check(0, "a.txt", false);
                check(1, "b.txt", true);
                app.active_window().unwrap().close();
            },
        );
    }

    #[test]
    fn view_menu_targets_select_the_expected_modes() {
        let menu = Mode::menu();
        let action = Mode::action();
        assert_eq!(action.name(), "view");
        assert_eq!(action.state(), Some("details".to_variant()));
        Mode::connect(
            &action,
            glib::clone!(
                #[weak]
                action,
                move |mode| action.set_state(&mode.key().to_variant())
            ),
        );

        let expected = [
            (Mode::Details, "details", "Details"),
            (Mode::Compact, "compact", "Compact"),
            (Mode::Icons, "icons", "Icons"),
            (Mode::Gallery, "gallery", "Gallery"),
        ];
        assert_eq!(menu.n_items() as usize, expected.len());
        for (i, (mode, key, label)) in expected.into_iter().enumerate() {
            assert!(Mode::ALL[..i].iter().all(|other| other.key() != mode.key()));
            let attr = |name: &str| menu.item_attribute_value(i as i32, name, None).unwrap();
            let target = attr(gio::MENU_ATTRIBUTE_TARGET);
            assert_eq!(attr(gio::MENU_ATTRIBUTE_LABEL), label.to_variant());
            assert_eq!(attr(gio::MENU_ATTRIBUTE_ACTION), "win.view".to_variant());
            assert_eq!(target, key.to_variant());
            assert_eq!(action.parameter_type().as_deref(), Some(target.type_()));
            assert_eq!(Mode::parse(key), Some(mode));
            assert_eq!(mode.key(), key);
            action.activate(Some(&target));
            assert_eq!(action.state(), Some(target));
            assert_eq!(gallery_active(&action), mode == Mode::Gallery);
        }
        for invalid in ["", "Icons", "unknown", "gallery "] {
            assert_eq!(Mode::parse(invalid), None);
            action.activate(Some(&invalid.to_variant()));
            assert!(gallery_active(&action));
        }
    }

    #[test]
    fn only_consecutive_large_jumps_defer_details() {
        let motion = ScrollMotion::default();
        assert!(!motion.rapid(500., 500, 1));
        assert!(motion.rapid(1000., 500, 2));
        assert!(motion.rapid(750., 500, 3));
        assert!(!motion.rapid(750., 500, 4));
        assert!(!motion.rapid(250., 500, 5));
        assert!(!motion.rapid(750., 500, 7));
        assert!(!motion.rapid(749., 500, 8));
        assert!(!motion.rapid(749., 0, 9));
        assert!(!motion.rapid(749., 0, 10));
    }

    #[test]
    fn zoom_is_bounded_and_reset_tracks_density() {
        for mode in Mode::ALL {
            let initial = Layout {
                mode,
                ..Layout::default()
            };
            let large = (0..10).fold(initial, |s, _| s.zoom_by(1));
            let small = (0..10).fold(initial, |s, _| s.zoom_by(-1));
            assert_eq!(large.zoom, MAX);
            assert_eq!(small.zoom, MIN);
            assert!(small.icon_size() < initial.icon_size());
            assert!(large.icon_size() > initial.icon_size());
            assert_eq!(large.zoom_by(0), initial);
            assert_eq!(small.zoom_by(0), initial);
        }
    }
}

#[cfg(test)]
mod gallery_tests;
