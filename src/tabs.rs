//! Each notebook page owns its monitor, history, selection and scroll view.
//! Only the current page exports actions to the window's shortcut dispatcher.
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use crate::{Directory, columns::Tab, history::FolderHistory, jobs::Jobs};

const CLOSED_LIMIT: usize = 10;

pub(super) struct Page {
    pub search: Rc<crate::search::SearchBar>,
    pub library: crate::places::library::LibraryPane,
    pub hidden: gtk::ToggleButton,
    pub view: Rc<crate::files::View>,
    pub pane: gtk::Box,
    pub toolbar: gtk::Box,
    pub history: Rc<RefCell<FolderHistory>>,
    pub content: gtk::Box,
    pub title: gtk::Label,
    pub places: gtk::ToggleButton,
    pub list: gtk::ListView,
    pub rows: Rc<crate::context_menu::FileMenu>,
    pub directory: Directory,
    pub actions: gio::SimpleActionGroup,
}

impl Page {
    pub(super) fn stop(&self) {
        crate::network::unwatch(&self.directory);
        self.directory.stop();
    }

    pub fn focus_files(&self) {
        if let Some(list) = self
            .search
            .result_list()
            .or_else(|| self.library.focus_widget())
        {
            list.grab_focus();
        } else {
            self.file_widget().grab_focus();
        }
    }

    pub fn file_widget(&self) -> &gtk::Widget {
        self.view.file_widget(&self.list)
    }
}
impl Drop for Page {
    fn drop(&mut self) {
        // A controller or pending callback may briefly retain the view.
        // Stop work immediately even in that case.
        self.stop();
    }
}

#[derive(Default)]
struct Closed(VecDeque<gio::File>);

impl Closed {
    fn remember(&mut self, folder: gio::File) {
        if self.0.len() == CLOSED_LIMIT {
            self.0.pop_front();
        }
        self.0.push_back(folder);
    }
}

pub(super) struct Tabs {
    book: gtk::Notebook,
    jobs: Jobs,
    pages: RefCell<Vec<Rc<Tab>>>,
    closed: RefCell<Closed>,
    title: RefCell<Option<glib::Binding>>,
    wide: Cell<Option<bool>>,
}

pub(super) fn menu() -> gtk::MenuButton {
    let button = gtk::MenuButton::builder()
        .icon_name("tab-new-symbolic")
        .tooltip_text("Tabs")
        .build();
    crate::menu_on_open(button, || {
        let items = gio::Menu::new();
        for (title, action) in [
            ("Split View", "win.split-view"),
            ("Switch Pane", "win.switch-pane"),
            ("Column View", "win.column-view"),
            ("New Window", "win.new-window"),
            ("New Tab", "win.new-tab"),
            ("Reopen Closed Tab", "win.reopen-tab"),
            ("Previous Tab", "win.previous-tab"),
            ("Next Tab", "win.next-tab"),
            ("Close Tab", "win.close-tab"),
        ] {
            items.append(Some(title), Some(action));
        }
        items
    })
}

pub(super) fn install(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    directory: Directory,
    jobs: &Jobs,
) -> Rc<Tabs> {
    let book = gtk::Notebook::builder()
        .show_border(false)
        .show_tabs(false)
        .scrollable(true)
        .build();
    window.set_child(Some(&book));
    let tabs = Rc::new(Tabs {
        book,
        pages: RefCell::default(),
        closed: RefCell::default(),
        jobs: jobs.clone(),
        title: RefCell::default(),
        wide: Cell::new(None),
    });
    // Some GTK versions retain window actions (and thus the tab controller)
    // after close. Release the monitors while the window is still valid.
    window.connect_close_request(glib::clone!(
        #[weak]
        tabs,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_| {
            for tab in tabs.pages.borrow().iter() {
                tab.stop();
            }
            glib::Propagation::Proceed
        }
    ));
    tabs.book.connect_switch_page(glib::clone!(
        #[weak]
        tabs,
        #[weak]
        window,
        move |_, child, _| {
            let pages = tabs.pages.borrow();
            let Some(page) = pages.iter().find(|p| p.content == *child) else {
                return;
            };
            // Otherwise GtkNotebook traverses the incoming list as if Tab
            // were pressed and can replace a restored multi-selection.
            gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
            if let Some(binding) = tabs.title.take() {
                binding.unbind();
            }
            tabs.title.replace(Some(
                page.title
                    .bind_property("label", &window, "title")
                    .sync_create()
                    .build(),
            ));
            page.install_actions(&window);
        }
    ));
    // A single surface listener serves all pages, including future ones.
    window.connect_realize(glib::clone!(
        #[weak]
        tabs,
        move |window| {
            if let Some(surface) = window.surface() {
                surface.connect_layout(glib::clone!(
                    #[weak]
                    tabs,
                    move |_, width, _| {
                        let wide = width >= 700;
                        if tabs.wide.replace(Some(wide)) != Some(wide) {
                            for page in tabs.pages.borrow().iter() {
                                page.layout(wide);
                            }
                        }
                    }
                ));
            }
        }
    ));
    app.set_accels_for_action("win.split-view", &["F3"]);
    app.set_accels_for_action("win.column-view", &["F4"]);
    app.set_accels_for_action("win.switch-pane", &["F6"]);
    for (name, shortcuts) in [
        ("new-window", &["<Control>n"][..]),
        ("open-folder-window", &["<Control><Shift>Return"]),
        ("new-tab", &["<Control>t"]),
        ("reopen-tab", &["<Control><Shift>t"]),
        ("open-folder-tab", &["<Control>Return"]),
        ("next-tab", &["<Control>Page_Down", "<Control>Tab"]),
        ("previous-tab", &["<Control>Page_Up", "<Control><Shift>Tab"]),
        ("close-tab", &["<Control>w"]),
    ] {
        let action = gio::SimpleAction::new(name, None);
        action.set_enabled(name != "reopen-tab");
        let tabs = tabs.clone();
        action.connect_activate(move |_, _| {
            let Some(index) = tabs.book.current_page() else {
                return;
            };
            match name {
                "close-tab" => tabs.close(index),
                "next-tab" => tabs.cycle(index, 1),
                "previous-tab" => tabs.cycle(index, -1),
                _ => {
                    let folder = match name {
                        "new-tab" | "new-window" => tabs.pages.borrow()[index as usize]
                            .active()
                            .directory
                            .file(),
                        "open-folder-tab" | "open-folder-window" => tabs.selected_folder(index),
                        _ => tabs.closed.borrow_mut().0.pop_back(),
                    };
                    if let Some(folder) = folder {
                        if matches!(name, "new-window" | "open-folder-window") {
                            if let Some(app) = tabs
                                .book
                                .root()
                                .and_downcast::<gtk::ApplicationWindow>()
                                .and_then(|window| window.application())
                            {
                                // Each window gets a new model and navigation history.
                                // The operation queue belongs to the application.
                                crate::show_browser(
                                    &app,
                                    Directory::for_folder(&folder),
                                    &tabs.jobs,
                                );
                            }
                            return;
                        }
                        // A removed location gets the ordinary read-error view,
                        // leaving Up, Places and the surviving tab usable.
                        tabs.add(Directory::for_folder(&folder));
                        tabs.update_reopen();
                    }
                }
            }
        });
        window.add_action(&action);
        app.set_accels_for_action(&format!("win.{name}"), shortcuts);
    }
    tabs.add(directory);
    tabs
}

impl Tabs {
    pub(super) fn initial_page(&self) -> Rc<Page> {
        self.pages.borrow()[0].active()
    }

    fn selected_folder(&self, index: u32) -> Option<gio::File> {
        let pages = self.pages.borrow();
        let page = pages[index as usize].active();
        let model = page.list.model()?;
        let selected = model.selection();
        if selected.size() != 1 || page.directory.is_trash() || page.search.scope.is_active() {
            return None;
        }
        let pos = selected.minimum();
        let info = model.item(pos)?.downcast::<gio::FileInfo>().ok()?;
        if info.file_type() != gio::FileType::Directory || !page.directory.may_open(pos) {
            return None;
        }
        page.directory.file_at(pos)
    }

    fn add(self: &Rc<Self>, directory: Directory) {
        let Some(window) = self.book.root().and_downcast::<gtk::ApplicationWindow>() else {
            return;
        };
        let Some(app) = window.application() else {
            return;
        };
        let page = Tab::new(&app, &window, directory, &self.jobs);
        if let Some(wide) = self.wide.get() {
            page.layout(wide);
        }
        let tab = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        tab.append(&page.title);
        let close: gtk::Button = crate::tool_button("Close Tab", "window-close-symbolic");
        let content = page.content.clone();
        close.connect_clicked(glib::clone!(
            #[weak(rename_to = tabs)]
            self,
            #[weak]
            content,
            move |_| {
                if let Some(index) = tabs.book.page_num(&content) {
                    tabs.close(index);
                }
            }
        ));
        tab.append(&close);
        self.pages.borrow_mut().push(page);
        let index = self.book.append_page(&content, Some(&tab));
        if index > 0 {
            self.book.set_show_tabs(true);
            self.switch(index);
        }
    }

    fn update_reopen(&self) {
        if let Some(action) = self
            .book
            .root()
            .and_downcast::<gtk::ApplicationWindow>()
            .and_then(|window| window.lookup_action("reopen-tab"))
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(!self.closed.borrow().0.is_empty());
        }
    }

    fn switch(&self, index: u32) {
        self.book.set_current_page(Some(index));
        self.pages.borrow()[index as usize].active().focus_files();
    }

    fn cycle(&self, index: u32, step: i32) {
        let next = (index as i32 + step).rem_euclid(self.book.n_pages() as i32);
        self.switch(next as u32);
    }

    fn close(&self, index: u32) {
        let count = self.book.n_pages();
        if count == 1 {
            if let Some(window) = self.book.root().and_downcast::<gtk::Window>() {
                window.close();
            }
            return;
        }
        if let Some(folder) = self.pages.borrow()[index as usize]
            .active()
            .directory
            .file()
        {
            self.closed.borrow_mut().remember(folder);
            self.update_reopen();
        }
        if self.book.current_page() == Some(index) {
            // Prefer the right neighbor. Closing the last tab selects the left.
            self.switch(if index + 1 < count {
                index + 1
            } else {
                index - 1
            });
        }
        self.book.remove_page(Some(index));
        self.pages.borrow_mut().remove(index as usize).stop();
        self.book.set_show_tabs(count > 2);
    }
}

#[cfg(test)]
pub(super) fn verify_tabs(
    app: &gtk::Application,
    jobs: &Jobs,
    root: &std::path::Path,
    child: &std::path::Path,
) {
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[track_caller]
    fn wait_for(ready: impl Fn() -> bool) {
        let limit = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < limit, "timed out waiting for tab");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    let root = gio::File::for_path(root);
    let child = gio::File::for_path(child);
    let first = Directory::for_folder(&root);
    let tabs = crate::show_browser(app, first.clone(), jobs);
    let window = app
        .active_window()
        .and_downcast::<gtk::ApplicationWindow>()
        .unwrap();
    let activate = |name| gtk::prelude::WidgetExt::activate_action(&window, name, None).unwrap();
    let active = || {
        tabs.pages.borrow()[tabs.book.current_page().unwrap() as usize]
            .active()
            .directory
            .clone()
    };
    wait_for(|| first.n_items() == 2);
    assert!(first.selection_model().select_item(0, true));
    activate("win.open-folder-tab");
    let second = active();
    assert!(second.file().unwrap().equal(&child));
    second.open(&root);
    activate("win.back");
    wait_for(|| second.n_items() == 250);
    let view = tabs.pages.borrow()[1].active().list.clone();
    let scroll = view.vadjustment().unwrap();
    wait_for(|| scroll.page_size() > 0. && scroll.upper() > scroll.page_size());
    second.selection_model().select_item(249, true);
    scroll.set_value(scroll.upper() - scroll.page_size());
    wait_for(|| scroll.value() > 0.);
    glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(75)));
    activate("win.previous-tab");
    assert_eq!(active(), first);
    assert!(first.selection_model().is_selected(0));
    assert!(!window.is_action_enabled("back"));
    first.set_filter_text("folder");

    activate("win.next-tab");
    wait_for(|| view.is_mapped());
    glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(75)));
    assert_eq!(active(), second);
    assert!(window.is_action_enabled("forward"));
    assert!(second.selection_model().is_selected(249));
    assert!(
        scroll.value() > scroll.upper() / 2.,
        "scroll reset to {}",
        scroll.value()
    );
    assert_eq!(window.title().as_deref(), Some("folder with spaces"));

    // Switching tabs must route the window shortcut to the active page's button.
    activate("win.show-hidden");
    assert!(second.shows_hidden() && !first.shows_hidden());
    activate("win.previous-tab");
    activate("win.show-hidden");
    assert!(first.shows_hidden() && second.shows_hidden());
    activate("win.show-hidden");
    activate("win.next-tab");
    activate("win.show-hidden");
    assert!(!first.shows_hidden() && !second.shows_hidden());

    // Close before the worker's completion is dispatched, even on a fast disk.
    for _ in 0..=CLOSED_LIMIT {
        activate("win.new-tab");
        let weak = active().downgrade();
        let (scan, monitor) = active().pending_read();
        activate("win.close-tab");
        assert!(scan.is_cancelled());
        assert!(monitor.is_cancelled());
        wait_for(|| weak.upgrade().is_none());
        assert_eq!(active(), second);
    }
    assert_eq!(tabs.closed.borrow().0.len(), CLOSED_LIMIT);
    assert!(
        app.actions_for_accel("<Control><Shift>t")
            .iter()
            .any(|action| action == "win.reopen-tab")
    );
    activate("win.reopen-tab");
    assert!(active().file().unwrap().equal(&child));
    let removed = glib::mkdtemp(std::env::temp_dir().join("odyssey-closed-XXXXXX")).unwrap();
    active().open(&gio::File::for_path(&removed));
    activate("win.close-tab");
    fs::remove_dir(removed).unwrap();
    activate("win.reopen-tab");
    wait_for(|| active().has_error());
    activate("win.close-tab");
    assert_eq!(active(), second);
    assert!(second.selection_model().is_selected(249));
    activate("win.close-tab");
    assert_eq!(active(), first);
    assert!(
        gtk::prelude::RootExt::focus(&window)
            .is_some_and(|focus| focus == tabs.pages.borrow()[0].active().list
                || focus.is_ancestor(&tabs.pages.borrow()[0].active().list))
    );
    assert_eq!(first.n_items(), 1);
    assert!(first.selection_model().is_selected(0));
    crate::columns::verify(&tabs.pages.borrow()[0], &window);
    window.close();
    split_tests::verify(app);
}

#[cfg(test)]
mod split_tests;
