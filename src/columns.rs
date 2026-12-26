//! Each folder in a split or column view uses the same browser page as a tab.
//! Its file actions, filter and status always refer to its own selection.
use gtk::{gdk, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{Directory, history::FolderHistory, jobs::Jobs, tabs::Page};

const MAX_COLUMNS: usize = 3;
const COLUMN_WIDTH: i32 = 416;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Columns,
    Split,
}

struct Strip {
    mode: Mode,
    bar: gtk::Stack,
    row: gtk::Box,
    scroll: gtk::ScrolledWindow,
    pages: Vec<Rc<Page>>,
}

impl Strip {
    fn new(mode: Mode) -> Self {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 1);
        row.add_css_class("odyssey-columns");
        if mode == Mode::Split {
            row.set_homogeneous(true);
            row.add_css_class("odyssey-split");
        }
        let scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&row)
            .build();
        scroll.hadjustment().connect_changed(move |scroll| {
            if mode == Mode::Columns && scroll.page_size() >= f64::from(COLUMN_WIDTH * 2 + 1) {
                // Finish allocating the strip before moving the viewport.
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    scroll,
                    move || scroll.set_value(scroll.upper() - scroll.page_size())
                ));
            }
        });
        Self {
            mode,
            bar: gtk::Stack::new(),
            row,
            scroll,
            pages: Vec::new(),
        }
    }

    fn layout(&self, wide: bool) {
        // Columns are a horizontally scrolling hierarchy. Split panes
        // are peers, so give both the full width on narrow displays.
        if self.mode == Mode::Split {
            self.row.set_orientation(if wide {
                gtk::Orientation::Horizontal
            } else {
                gtk::Orientation::Vertical
            });
        }
    }

    fn index(&self, page: &Page) -> Option<usize> {
        self.pages
            .iter()
            .position(|other| other.content == page.content)
    }

    fn append(&mut self, tab: &Rc<Tab>, page: Rc<Page>) {
        if self.mode == Mode::Columns {
            tab.bind_enter(&page);
            page.content.set_width_request(COLUMN_WIDTH);
        }
        // Only the focused page supplies a toolbar. All other controls and
        // list factories continue to operate on their own page's directory.
        page.places.set_active(false);
        page.view_switch.set_visible(tab.wide.get());
        if self.mode == Mode::Columns {
            page.view_switch.add_css_class("od-column-mode");
        }
        page.pane.remove(&page.toolbar);
        self.bar.add_child(&page.toolbar);
        self.row.append(&page.content);
        self.pages.push(page);
        if self.pages.len() > MAX_COLUMNS {
            self.remove(0);
        }
    }

    fn remove(&mut self, i: usize) {
        let page = self.pages.remove(i);
        page.list
            .insert_action_group("columns", None::<&gio::SimpleActionGroup>);
        page.view_switch.remove_css_class("od-column-mode");
        self.bar.remove(&page.toolbar);
        self.row.remove(&page.content);
    }
}

pub(super) struct Tab {
    pub content: gtk::Box,
    files: gtk::Box,
    #[cfg(feature = "terminal-panel")]
    pub(super) panel: crate::terminal::panel::Panel,
    pub title: gtk::Label,
    active: RefCell<Rc<Page>>,
    strip: RefCell<Option<Strip>>,
    columns: gio::SimpleAction,
    split: gio::SimpleAction,
    switch: gio::SimpleAction,
    open_other: gio::SimpleAction,
    wide: Cell<bool>,
    show_places: Cell<bool>,
    jobs: Jobs,
}

impl Tab {
    pub fn new(
        app: &gtk::Application,
        window: &gtk::ApplicationWindow,
        directory: Directory,
        jobs: &Jobs,
        history: FolderHistory,
    ) -> Rc<Self> {
        let page = Rc::new(crate::browser_page(app, window, directory, jobs, history));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        #[cfg(feature = "terminal-panel")]
        let files = gtk::Box::new(gtk::Orientation::Vertical, 0);
        #[cfg(not(feature = "terminal-panel"))]
        let files = content.clone();
        let tab = Rc::new(Self {
            #[cfg(feature = "terminal-panel")]
            panel: crate::terminal::panel::Panel::new(&content, &files),
            content,
            files,
            title: gtk::Label::builder()
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .xalign(0.)
                .width_chars(14)
                .max_width_chars(22)
                .build(),
            active: RefCell::new(page.clone()),
            strip: RefCell::default(),
            columns: gio::SimpleAction::new_stateful("column-view", None, &false.to_variant()),
            split: gio::SimpleAction::new_stateful("split-view", None, &false.to_variant()),
            switch: gio::SimpleAction::new("switch-pane", None),
            open_other: gio::SimpleAction::new("open-folder-other-pane", None),
            wide: Cell::new(true),
            show_places: Cell::new(true),
            jobs: jobs.clone(),
        });
        tab.files.append(&page.content);
        tab.watch(&page);
        tab.update_title(&page);
        for (action, mode) in [(&tab.columns, Mode::Columns), (&tab.split, Mode::Split)] {
            action.connect_activate(glib::clone!(
                #[weak]
                tab,
                move |_, _| tab.toggle_view(mode)
            ));
        }
        tab.switch.set_enabled(false);
        tab.switch.connect_activate(glib::clone!(
            #[weak]
            tab,
            move |_, _| tab.switch_pane()
        ));
        tab.open_other.connect_activate(glib::clone!(
            #[weak]
            tab,
            move |_, _| tab.open_in_other_pane()
        ));
        tab
    }

    pub fn active(&self) -> Rc<Page> {
        self.active.borrow().clone()
    }

    pub fn stop(&self) {
        #[cfg(feature = "terminal-panel")]
        self.panel.stop();
        if let Some(strip) = self.strip.borrow().as_ref() {
            for page in &strip.pages {
                page.stop();
            }
        } else {
            self.active.borrow().stop();
        }
    }

    pub fn layout(&self, wide: bool) {
        self.wide.set(wide);
        if let Some(strip) = self.strip.borrow().as_ref() {
            strip.layout(wide);
            for page in &strip.pages {
                page.view_switch.set_visible(wide);
            }
        } else {
            let page = self.active();
            page.view_switch.set_visible(wide);
            page.places.set_active(wide && self.show_places.get());
        }
    }

    pub fn install_actions(&self, window: &gtk::ApplicationWindow) {
        window.add_action(&self.columns);
        window.add_action(&self.split);
        window.add_action(&self.switch);
        window.add_action(&self.open_other);
        let page = self.active();
        for name in page.actions.list_actions() {
            if let Some(action) = page.actions.lookup_action(&name) {
                window.add_action(&action);
            }
        }
    }

    fn update_title(&self, page: &Page) {
        self.title.set_label(&page.title.label());
        if let Some(folder) = page.directory.file() {
            let location = if folder.is_native() {
                folder.parse_name()
            } else {
                crate::places::library::label_for_uri(&folder.uri()).into()
            };
            self.title.set_tooltip_text(Some(&location));
        }
    }

    fn mode(&self) -> Option<Mode> {
        self.strip.borrow().as_ref().map(|strip| strip.mode)
    }

    fn toggle_view(self: &Rc<Self>, mode: Mode) {
        if self.mode() == Some(mode) {
            self.set_view(None, None);
        } else if mode == Mode::Columns {
            self.set_view(Some(Mode::Columns), None);
        } else if let Some(folder) = self.active().directory.file() {
            self.restore_split(&folder, FolderHistory::default());
        }
    }

    pub(super) fn restore_split(
        self: &Rc<Self>,
        folder: &gio::File,
        history: FolderHistory,
    ) -> Option<Rc<Page>> {
        let right = self.new_page(folder, history)?;
        self.set_view(Some(Mode::Split), Some(right.clone()));
        Some(right)
    }

    fn set_view(self: &Rc<Self>, mode: Option<Mode>, second: Option<Rc<Page>>) {
        let page = self.active();
        // Switching layouts always keeps the active page and its history.
        if let Some(mut strip) = self.strip.take() {
            strip.remove(strip.index(&page).unwrap());
            self.files.remove(&strip.bar);
            self.files.remove(&strip.scroll);
            page.pane.prepend(&page.toolbar);
            page.content.set_width_request(-1);
        } else {
            self.files.remove(&page.content);
        }
        if let Some(mode) = mode {
            page.content.add_css_class("focused-column");
            let mut strip = Strip::new(mode);
            strip.layout(self.wide.get());
            strip.append(self, page.clone());
            if let Some(second) = second {
                strip.append(self, second);
            }
            self.files.append(&strip.bar);
            self.files.append(&strip.scroll);
            self.strip.replace(Some(strip));
            self.refresh(&page);
        } else {
            page.content.remove_css_class("focused-column");
            page.places
                .set_active(self.wide.get() && self.show_places.get());
            self.files.append(&page.content);
        }
        self.columns
            .set_state(&(mode == Some(Mode::Columns)).to_variant());
        let split = mode == Some(Mode::Split);
        self.split.set_state(&split.to_variant());
        self.switch.set_enabled(split);
        page.focus_files();
    }

    // Resolve a pointer press against its own pane, even when a different
    // pane or column currently owns the selection and keyboard shortcuts.
    pub(super) fn folder_at(&self, widget: &gtk::Widget) -> Option<gio::File> {
        let find = |page: &Rc<Page>| {
            if !widget.is_ancestor(page.file_widget()) {
                return None;
            }
            let (pos, _) = page.view.file_rows(&page.rows).row_at(widget)?;
            crate::tabs::folder_at(page, pos)
        };
        match self.strip.borrow().as_ref() {
            Some(strip) => strip.pages.iter().find_map(find),
            None => find(&self.active()),
        }
    }

    pub(super) fn split_pages(&self) -> Option<[Rc<Page>; 2]> {
        let state = self.strip.borrow();
        let strip = state.as_ref().filter(|strip| strip.mode == Mode::Split)?;
        let [left, right] = strip.pages.as_slice() else {
            return None;
        };
        Some([left.clone(), right.clone()])
    }

    fn other_pane(&self) -> Option<Rc<Page>> {
        let [left, right] = self.split_pages()?;
        Some(if Rc::ptr_eq(&left, &self.active()) {
            right
        } else {
            left
        })
    }

    fn switch_pane(&self) {
        if let Some(other) = self.other_pane() {
            self.focus(&other);
        }
    }

    fn open_in_other_pane(self: &Rc<Self>) {
        // An action retained by a menu must never navigate a background tab.
        if !self.content.is_mapped() {
            return;
        }
        let Some(folder) = crate::tabs::selected_folder(&self.active()) else {
            return;
        };
        if let Some(other) = self.other_pane() {
            self.focus(&other);
            other.directory.open(&folder);
        } else if let Some(other) = self.restore_split(&folder, FolderHistory::default()) {
            self.focus(&other);
        }
    }

    fn activate(&self, page: &Rc<Page>) {
        if Rc::ptr_eq(&self.active(), page) {
            return;
        }
        self.active
            .replace(page.clone())
            .content
            .remove_css_class("focused-column");
        page.content.add_css_class("focused-column");
        self.update_title(page);
        if let Some(strip) = self.strip.borrow().as_ref() {
            strip.bar.set_visible_child(&page.toolbar);
        }
        if self.content.is_mapped()
            && let Some(window) = self.content.root().and_downcast::<gtk::ApplicationWindow>()
        {
            self.install_actions(&window);
        }
    }

    pub(super) fn focus(&self, page: &Rc<Page>) {
        // A pane can disappear while a switcher is open. Never install its
        // actions on a tab to which it no longer belongs.
        if !Rc::ptr_eq(&self.active(), page)
            && self
                .strip
                .borrow()
                .as_ref()
                .is_none_or(|s| s.index(page).is_none())
        {
            return;
        }
        self.activate(page);
        if !self.content.is_mapped() {
            return;
        }
        page.focus_files();
        if let Some(strip) = self.strip.borrow().as_ref()
            && let Some(bounds) = page.content.compute_bounds(&strip.row)
        {
            strip
                .scroll
                .hadjustment()
                .clamp_page(bounds.x() as f64, (bounds.x() + bounds.width()) as f64);
        }
    }

    fn watch(self: &Rc<Self>, page: &Rc<Page>) {
        // Choosing a file layout leaves the column strip on its focused folder.
        // Split panes retain independent layouts.
        if let Some(view) = page
            .actions
            .lookup_action("view")
            .and_downcast::<gio::SimpleAction>()
        {
            view.connect_activate(glib::clone!(
                #[weak(rename_to = tab)]
                self,
                #[weak]
                page,
                move |_, _| {
                    if tab.mode() == Some(Mode::Columns) && Rc::ptr_eq(&tab.active(), &page) {
                        tab.set_view(None, None);
                    }
                }
            ));
        }
        // A click or F9 changes the preference. Automatic hides on resize
        // and split-view entry only change the toggle's active state.
        page.places.connect_clicked(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |button| tab.show_places.set(button.is_active())
        ));
        page.directory.connect_file_notify(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[weak]
            page,
            move |_| {
                if Rc::ptr_eq(&page, &tab.active()) {
                    tab.update_title(&page);
                    tab.navigate(&page);
                }
            }
        ));

        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[weak]
            page,
            move |_| tab.activate(&page)
        ));
        page.content.add_controller(focus);

        // A click on the heading or blank space may not move keyboard
        // focus. Keep shortcuts and context menus on the same pane.
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[weak]
            page,
            move |click, _, _, _| {
                if tab.mode() == Some(Mode::Split) && !Rc::ptr_eq(&page, &tab.active()) {
                    tab.focus(&page);
                } else if click.current_button() == gdk::BUTTON_SECONDARY {
                    tab.activate(&page);
                }
            }
        ));
        page.content.add_controller(click);

        let selection = page.directory.selection_model();
        let refresh = glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[weak]
            page,
            move || tab.refresh(&page)
        );
        selection.connect_selection_changed({
            let refresh = refresh.clone();
            move |_, _, _| refresh()
        });
        selection.connect_items_changed(move |_, _, _, _| refresh());

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[weak]
            page,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, mods| {
                if tab.mode() != Some(Mode::Columns)
                    || crate::files::is_filmstrip(page.file_widget())
                    || !(mods & gtk::accelerator_get_default_mod_mask()).is_empty()
                {
                    return glib::Propagation::Proceed;
                }
                let focus = page.list.root().and_then(|root| root.focus());
                if !focus.is_some_and(|widget| {
                    widget == *page.file_widget() || widget.is_ancestor(page.file_widget())
                }) {
                    return glib::Propagation::Proceed;
                }
                match key {
                    gdk::Key::Left => tab.left(&page),
                    gdk::Key::Right => tab.right(&page),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        page.pane.add_controller(keys);
    }

    fn bind_enter(self: &Rc<Self>, page: &Rc<Page>) {
        let enter = gio::SimpleAction::new("enter", Some(glib::VariantTy::UINT32));
        enter.connect_activate(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[weak]
            page,
            move |_, pos| {
                if let Some(pos) = pos.and_then(|v| v.get::<u32>()) {
                    page.directory.selection_model().select_item(pos, true);
                    tab.right(&page);
                }
            }
        ));
        let group = gio::SimpleActionGroup::new();
        group.add_action(&enter);
        page.list.insert_action_group("columns", Some(&group));
    }

    fn left(&self, page: &Rc<Page>) {
        let parent = {
            let strip = self.strip.borrow();
            let Some(strip) = strip.as_ref() else { return };
            strip
                .index(page)
                .and_then(|i| i.checked_sub(1))
                .map(|i| strip.pages[i].clone())
        };
        if let Some(parent) = parent {
            self.focus(&parent);
        } else if let Some(folder) = page.directory.file().and_then(|folder| folder.parent()) {
            page.directory.open(&folder);
        }
    }

    fn right(self: &Rc<Self>, page: &Rc<Page>) {
        self.refresh(page);
        let child = {
            let strip = self.strip.borrow();
            let Some(strip) = strip.as_ref() else { return };
            strip
                .index(page)
                .and_then(|i| strip.pages.get(i + 1))
                .cloned()
        };
        if let Some(child) = child {
            self.focus(&child);
        } else {
            // Directory symlinks require an explicit activation. They are
            // opened normally and never trigger an automatic recursive walk.
            let selected = page.directory.selection_model().selection();
            if selected.size() == 1 && !page.directory.is_trash() {
                let pos = selected.minimum();
                if let Some(info) = page.directory.item(pos).and_downcast::<gio::FileInfo>()
                    && info.file_type() == gio::FileType::Directory
                    && page.directory.may_open(pos)
                    && let Some(folder) = page.directory.file_at(pos)
                {
                    page.directory.open(&folder);
                }
            }
        }
    }

    // Back, Up, Places and typed paths use the page's ordinary history.
    // Retain the new page and its Forward history, removing any duplicate
    // ancestor. A jump outside the visible chain starts a new one.
    fn navigate(&self, page: &Rc<Page>) {
        let mut state = self.strip.borrow_mut();
        let Some(strip) = state.as_mut().filter(|strip| strip.mode == Mode::Columns) else {
            return;
        };
        let Some(current) = strip.index(page) else {
            return;
        };
        let parent = page.directory.file().and_then(|target| {
            strip.pages[..current].iter().position(|ancestor| {
                ancestor
                    .directory
                    .file()
                    .is_some_and(|folder| target.equal(&folder))
            })
        });
        while strip.pages.len() > current + 1 {
            strip.remove(current + 1);
        }
        let start = parent.unwrap_or(0);
        for _ in start..current {
            strip.remove(start);
        }
    }

    fn refresh(self: &Rc<Self>, page: &Rc<Page>) {
        let Some(index) = self
            .strip
            .borrow()
            .as_ref()
            .filter(|strip| strip.mode == Mode::Columns)
            .and_then(|strip| strip.index(page))
        else {
            return;
        };
        let selection = page.directory.selection_model().selection();
        let target = if selection.size() == 1 && !page.directory.is_trash() {
            page.directory.child_folder(selection.minimum())
        } else {
            None
        };
        let removed_active = {
            let mut state = self.strip.borrow_mut();
            let Some(strip) = state.as_mut() else { return };
            if let Some(next) = strip.pages.get(index + 1)
                && next
                    .directory
                    .file()
                    .zip(target.as_ref())
                    .is_some_and(|(shown, file)| shown.equal(file))
            {
                return;
            }
            while strip.pages.len() > index + 1 {
                strip.remove(index + 1);
            }
            strip.index(&self.active()).is_none()
        };
        if removed_active {
            self.focus(page);
        }
        let Some(target) = target else { return };
        // A background monitor update must never push the focused column
        // out of the bounded strip.
        if !Rc::ptr_eq(&self.active(), page) {
            return;
        }
        let history = page.history.borrow().clone();
        if let Some(child) = self.new_page(&target, history)
            && let Some(strip) = self.strip.borrow_mut().as_mut()
        {
            strip.append(self, child);
        }
    }

    fn new_page(self: &Rc<Self>, folder: &gio::File, history: FolderHistory) -> Option<Rc<Page>> {
        let window = self
            .content
            .root()
            .and_downcast::<gtk::ApplicationWindow>()?;
        let app = window.application()?;
        let child = Rc::new(crate::browser_page(
            &app,
            &window,
            Directory::for_folder(folder),
            &self.jobs,
            history,
        ));
        self.watch(&child);
        Some(child)
    }
}

#[cfg(test)]
pub(super) fn verify(tab: &Rc<Tab>, window: &gtk::ApplicationWindow) {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        time::{Duration, Instant},
    };

    #[track_caller]
    fn wait_for(ready: impl Fn() -> bool) {
        let limit = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < limit, "timed out waiting for columns");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    let root = glib::mkdtemp(std::env::temp_dir().join("odyssey-columns-XXXXXX")).unwrap();
    fs::create_dir_all(root.join("a/b/c/d")).unwrap();
    fs::create_dir(root.join("other")).unwrap();
    fs::create_dir(root.join("private")).unwrap();
    fs::set_permissions(root.join("private"), fs::Permissions::from_mode(0o000)).unwrap();
    symlink(&root, root.join("link")).unwrap();

    let activate = |name| gtk::prelude::WidgetExt::activate_action(window, name, None).unwrap();
    let count = || tab.strip.borrow().as_ref().unwrap().pages.len();
    let child = || {
        tab.strip
            .borrow()
            .as_ref()
            .unwrap()
            .pages
            .last()
            .unwrap()
            .clone()
    };
    let select = |name: &str| {
        let page = tab.active();
        let pos = (0..page.directory.n_items())
            .find(|&i| {
                page.directory.file_at(i).unwrap().basename().as_deref()
                    == Some(std::path::Path::new(name))
            })
            .unwrap();
        page.directory.selection_model().select_item(pos, true);
    };

    tab.active().directory.open(&gio::File::for_path(&root));
    wait_for(|| tab.active().directory.n_items() == 4);
    activate("win.column-view");
    select("a");
    assert_eq!(count(), 2);
    let weak = child().directory.downgrade();
    let (scan, monitor) = child().directory.pending_read();
    select("other");
    assert!(scan.is_cancelled() && monitor.is_cancelled());
    wait_for(|| weak.upgrade().is_none());
    assert_eq!(count(), 2);
    select("link");
    assert_eq!(count(), 1);
    tab.right(&tab.active());
    wait_for(|| tab.active().directory.n_items() == 4);
    assert_eq!(
        tab.active().directory.file().unwrap().path(),
        Some(root.join("link"))
    );
    activate("win.back");
    wait_for(|| tab.active().directory.n_items() == 4);
    if fs::read_dir(root.join("private")).is_err() {
        select("private");
        wait_for(|| child().directory.has_error());
    }
    fs::set_permissions(root.join("private"), fs::Permissions::from_mode(0o700)).unwrap();
    select("other");
    tab.right(&tab.active());
    assert_eq!(
        window.lookup_action("move-to-trash"),
        tab.active().actions.lookup_action("move-to-trash")
    );
    fs::remove_dir(root.join("other")).unwrap();
    wait_for(|| count() == 1);
    assert_eq!(
        tab.active().directory.file().unwrap().path(),
        Some(root.clone())
    );

    select("a");
    tab.right(&tab.active());
    tab.left(&tab.active());
    assert_eq!(
        tab.active().directory.file().unwrap().path(),
        Some(root.clone())
    );
    tab.right(&tab.active());
    wait_for(|| tab.active().directory.n_items() == 1);
    activate("win.back");
    wait_for(|| tab.active().directory.n_items() == 3);
    assert_eq!(count(), 1);

    for name in ["a", "b", "c", "d"] {
        select(name);
        assert!(count() <= MAX_COLUMNS);
        tab.right(&tab.active());
        if name != "d" {
            wait_for(|| tab.active().directory.n_items() == 1);
        }
    }
    let ancestor = tab.strip.borrow().as_ref().unwrap().pages[0]
        .directory
        .downgrade();
    activate("win.column-view");
    wait_for(|| ancestor.upgrade().is_none());
    assert_eq!(
        tab.active().directory.file().unwrap().path(),
        Some(root.join("a/b/c/d"))
    );
    fs::remove_dir_all(&root).unwrap();
}
