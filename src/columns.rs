//! In column view each visible folder uses the same browser page as a tab.
//! Its file actions, filter and status always refer to its own selection.
use gtk::{gdk, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{Directory, history::FolderHistory, jobs::Jobs, tabs::Page};

const MAX_COLUMNS: usize = 3;
const COLUMN_WIDTH: i32 = 416;

struct Strip {
    bar: gtk::Stack,
    row: gtk::Box,
    scroll: gtk::ScrolledWindow,
    pages: Vec<Rc<Page>>,
}

impl Strip {
    fn new() -> Self {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 1);
        row.add_css_class("odyssey-columns");
        let scroll = gtk::ScrolledWindow::builder()
            .vexpand(true)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .child(&row)
            .build();
        scroll.hadjustment().connect_changed(|scroll| {
            if scroll.page_size() >= f64::from(COLUMN_WIDTH * 2 + 1) {
                // Finish allocating the strip before moving the viewport.
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    scroll,
                    move || scroll.set_value(scroll.upper() - scroll.page_size())
                ));
            }
        });
        Self {
            bar: gtk::Stack::new(),
            row,
            scroll,
            pages: Vec::new(),
        }
    }

    fn index(&self, page: &Page) -> Option<usize> {
        self.pages
            .iter()
            .position(|other| other.content == page.content)
    }

    fn append(&mut self, tab: &Rc<Tab>, page: Rc<Page>) {
        tab.bind_enter(&page);
        // Only the focused page supplies a toolbar. All other controls and
        // list factories continue to operate on their own page's directory.
        page.places.set_active(false);
        page.pane.remove(&page.toolbar);
        self.bar.add_child(&page.toolbar);
        page.content.set_width_request(COLUMN_WIDTH);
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
        self.bar.remove(&page.toolbar);
        self.row.remove(&page.content);
    }
}

pub(super) struct Tab {
    pub content: gtk::Box,
    pub title: gtk::Label,
    active: RefCell<Rc<Page>>,
    strip: RefCell<Option<Strip>>,
    toggle: gio::SimpleAction,
    wide: Cell<bool>,
    jobs: Jobs,
}

impl Tab {
    pub fn new(
        app: &gtk::Application,
        window: &gtk::ApplicationWindow,
        directory: Directory,
        jobs: &Jobs,
    ) -> Rc<Self> {
        let page = Rc::new(crate::browser_page(
            app,
            window,
            directory,
            jobs,
            FolderHistory::default(),
        ));
        let tab = Rc::new(Self {
            content: gtk::Box::new(gtk::Orientation::Vertical, 0),
            title: gtk::Label::builder()
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .xalign(0.)
                .width_chars(14)
                .max_width_chars(22)
                .build(),
            active: RefCell::new(page.clone()),
            strip: RefCell::default(),
            toggle: gio::SimpleAction::new_stateful("column-view", None, &false.to_variant()),
            wide: Cell::new(true),
            jobs: jobs.clone(),
        });
        tab.content.append(&page.content);
        tab.watch(&page);
        tab.update_title(&page);
        tab.toggle.connect_activate(glib::clone!(
            #[weak]
            tab,
            move |_, _| tab.toggle_view()
        ));
        tab
    }

    pub fn active(&self) -> Rc<Page> {
        self.active.borrow().clone()
    }

    pub fn layout(&self, wide: bool) {
        self.wide.set(wide);
        if self.strip.borrow().is_none() {
            self.active().places.set_active(wide);
        }
    }

    pub fn install_actions(&self, window: &gtk::ApplicationWindow) {
        window.add_action(&self.toggle);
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
            self.title.set_tooltip_text(Some(&folder.parse_name()));
        }
    }

    fn toggle_view(self: &Rc<Self>) {
        let page = self.active();
        let old = self.strip.take();
        if let Some(mut strip) = old {
            let index = strip.index(&page).unwrap();
            strip.remove(index);
            self.content.remove(&strip.bar);
            self.content.remove(&strip.scroll);
            page.pane.prepend(&page.toolbar);
            page.content.set_width_request(-1);
            page.content.remove_css_class("focused-column");
            page.places.set_active(self.wide.get());
            self.content.append(&page.content);
            self.toggle.set_state(&false.to_variant());
        } else {
            self.content.remove(&page.content);
            self.wide.set(page.places.is_active());
            page.content.add_css_class("focused-column");
            let mut strip = Strip::new();
            strip.append(self, page.clone());
            self.content.append(&strip.bar);
            self.content.append(&strip.scroll);
            self.strip.replace(Some(strip));
            self.toggle.set_state(&true.to_variant());
            self.refresh(&page);
        }
        page.file_widget().grab_focus();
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

    fn focus(&self, page: &Rc<Page>) {
        self.activate(page);
        if !self.content.is_mapped() {
            return;
        }
        page.file_widget().grab_focus();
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

        // Right-clicking blank space can open a folder menu without
        // moving keyboard focus. Route those actions to this column too.
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_SECONDARY);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[weak]
            page,
            move |_, _, _, _| tab.activate(&page)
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
                if tab.strip.borrow().is_none()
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
        let Some(strip) = state.as_mut() else { return };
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
        let Some(window) = self.content.root().and_downcast::<gtk::ApplicationWindow>() else {
            return;
        };
        let Some(app) = window.application() else {
            return;
        };
        let history = page.history.borrow().clone();
        let child = Rc::new(crate::browser_page(
            &app,
            &window,
            Directory::for_folder(&target),
            &self.jobs,
            history,
        ));
        self.watch(&child);
        if let Some(strip) = self.strip.borrow_mut().as_mut() {
            strip.append(self, child);
        }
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
