//! Each notebook page owns its monitor, history, selection and scroll view.
//! Only the current page exports actions to the window's shortcut dispatcher.
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use crate::{Directory, columns::Tab, history::FolderHistory, jobs::Jobs};

mod compare;
mod synchronize;

const CLOSED_LIMIT: usize = 10;
const WIDE_WIDTH: i32 = 820;

pub(super) struct Page {
    pub search: Rc<crate::search::SearchBar>,
    pub library: crate::places::library::LibraryPane,
    pub hidden: gtk::ToggleButton,
    pub view: Rc<crate::files::View>,
    pub pane: gtk::Box,
    pub toolbar: gtk::Box,
    pub view_switch: gtk::Box,
    pub history: Rc<RefCell<FolderHistory>>,
    pub content: gtk::Box,
    pub title: gtk::Label,
    pub places: gtk::ToggleButton,
    pub mounts: Cell<Option<crate::places::MountWatch>>,
    pub list: gtk::ListView,
    pub rows: Rc<crate::context_menu::FileMenu>,
    pub directory: Directory,
    pub actions: gio::SimpleActionGroup,
}

impl Page {
    pub(super) fn stop(&self) {
        self.mounts.take();
        crate::network::unwatch(&self.directory);
        self.directory.stop();
    }

    pub fn focus_files(&self) {
        if let Some(list) = self
            .search
            .result_list()
            .map(|list| list.upcast())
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

mod closed;
mod switcher;
use closed::Closed;

pub(super) fn selected_folder(page: &Page) -> Option<gio::File> {
    let selected = page.list.model()?.selection();
    if selected.size() != 1 {
        return None;
    }
    folder_at(page, selected.minimum())
}

pub(super) fn folder_at(page: &Page, pos: u32) -> Option<gio::File> {
    if page.directory.is_trash() || page.directory.is_library() || page.search.is_recursive() {
        return None;
    }
    let info = page
        .list
        .model()?
        .item(pos)?
        .downcast::<gio::FileInfo>()
        .ok()?;
    if info.file_type() != gio::FileType::Directory || !page.directory.may_open(pos) {
        return None;
    }
    page.directory.file_at(pos)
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
    let button = crate::icon_menu("More Actions", "finder-more", "view-more-symbolic");
    crate::menu_on_open(button, || {
        let items = gio::Menu::new();
        let create = gio::Menu::new();
        create.append(Some("New Folder…"), Some("win.new-folder"));
        create.append(Some("New Tab"), Some("win.new-tab"));
        create.append(Some("New Window"), Some("win.new-window"));
        items.append_section(None, &create);

        let files = gio::Menu::new();
        for (title, action) in [
            ("Get Info", "win.properties"),
            ("Quick Look", "win.preview"),
            ("Rename…", "win.rename"),
            ("Compress…", "win.compress"),
            ("Copy Path", "win.copy-location"),
            ("Move to Trash", "win.move-to-trash"),
        ] {
            files.append(Some(title), Some(action));
        }
        items.append_section(None, &files);

        let panes = gio::Menu::new();
        for (title, action) in [
            ("Split View", "win.split-view"),
            ("Switch Pane", "win.switch-pane"),
            (crate::i18n::mark("Compare Folders…"), "win.compare-folders"),
            (
                crate::i18n::mark("Synchronize Folders…"),
                "win.sync-folders",
            ),
            ("Open Folder in Other Pane", "win.open-folder-other-pane"),
            ("Column View", "win.column-view"),
        ] {
            panes.append(Some(&crate::i18n::tr(title)), Some(action));
        }
        #[cfg(feature = "terminal-panel")]
        panes.append(
            Some(&crate::i18n::tr("Terminal Panel")),
            Some("win.terminal-panel"),
        );
        let tabs = gio::Menu::new();
        for (title, action) in [
            ("Search Open Tabs…", "win.search-tabs"),
            ("Previous Tab", "win.previous-tab"),
            ("Next Tab", "win.next-tab"),
            ("Move Tab Left", "win.move-tab-left"),
            ("Move Tab Right", "win.move-tab-right"),
            ("Reopen Closed Tab", "win.reopen-tab"),
            ("Close Tab", "win.close-tab"),
        ] {
            tabs.append(Some(title), Some(action));
        }
        let navigation = gio::Menu::new();
        navigation.append_submenu(Some("Panes"), &panes);
        navigation.append_submenu(Some("Tabs"), &tabs);
        items.append_section(None, &navigation);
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
        .css_classes(["odyssey-tabs"])
        .show_border(false)
        .show_tabs(false)
        .scrollable(true)
        .build();
    // GTK asks for the current minimum *before* a drag can reach the
    // compact breakpoint. Keep the wide sidebar and tool groups from
    // imposing their combined minimum on the window manager. A scrollbar
    // remains available if enlarged text still exceeds the compact width.
    let viewport = gtk::ScrolledWindow::builder()
        .min_content_width(440)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&book)
        .build();
    #[cfg(not(feature = "trash-animation"))]
    window.set_child(Some(&viewport));
    #[cfg(feature = "trash-animation")]
    {
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&viewport));
        window.set_child(Some(&overlay));
    }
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
        move |_window| {
            #[cfg(feature = "terminal-panel")]
            if crate::terminal::panel::guard(
                _window.upcast_ref(),
                &tabs.pages.borrow(),
                glib::clone!(
                    #[weak(rename_to = window)]
                    _window,
                    move || window.close()
                ),
            ) {
                return glib::Propagation::Stop;
            }
            for tab in tabs.pages.borrow().iter() {
                tab.stop();
            }
            glib::Propagation::Proceed
        }
    ));
    #[cfg(feature = "terminal-panel")]
    {
        let keys = gtk::EventControllerKey::new();
        keys.set_name(Some("odyssey-terminal"));
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            tabs,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |keys, key, _, modifiers| {
                let Some(index) = tabs.book.current_page() else {
                    return glib::Propagation::Proceed;
                };
                let tab = tabs.pages.borrow()[index as usize].clone();
                crate::terminal::panel::Panel::key(&tab, keys, key, modifiers)
            }
        ));
        window.add_controller(keys);
    }
    // One controller per window, independent of list length and tab count.
    let middle = gtk::GestureClick::new();
    middle.set_button(gtk::gdk::BUTTON_MIDDLE);
    middle.set_propagation_phase(gtk::PropagationPhase::Capture);
    middle.connect_pressed(glib::clone!(
        #[weak]
        tabs,
        move |gesture, _, x, y| {
            if let Some(target) = tabs.book.pick(x, y, gtk::PickFlags::DEFAULT)
                && tabs.middle_click(&target)
            {
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        }
    ));
    tabs.book.add_controller(middle);
    // GtkNotebook owns the visual order, including mouse drags. Keep
    // shortcut dispatch and close operations in that same order.
    tabs.book.connect_page_reordered(glib::clone!(
        #[weak]
        tabs,
        move |_, child, index| {
            let mut pages = tabs.pages.borrow_mut();
            if let Some(old) = pages.iter().position(|tab| tab.content == *child) {
                let tab = pages.remove(old);
                pages.insert(index as usize, tab);
            }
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
    // A requested size is clamped to the current minimum before surface
    // layout. Collapse the controls early for restored and programmatic sizes.
    window.connect_default_width_notify(glib::clone!(
        #[weak]
        tabs,
        move |window| tabs.layout(window.default_width())
    ));
    // Tiling and maximizing can preserve a different default width.
    // Use the allocated viewport in that case. Defer reparenting the
    // window buttons until GTK has finished allocating the notebook.
    viewport.hadjustment().connect_changed(glib::clone!(
        #[weak]
        tabs,
        move |area| {
            let width = area.page_size() as i32;
            if width > 0 && tabs.wide.get() != Some(width >= WIDE_WIDTH) {
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    tabs,
                    #[weak]
                    area,
                    move || tabs.layout(area.page_size() as i32)
                ));
            }
        }
    ));
    app.set_accels_for_action("win.split-view", &["F3"]);
    app.set_accels_for_action("win.column-view", &["F4"]);
    app.set_accels_for_action("win.switch-pane", &["F6"]);
    app.set_accels_for_action("win.open-folder-other-pane", &["<Control><Alt>Return"]);
    let jump = gio::SimpleAction::new("jump-to-tab", Some(&i32::static_variant_type()));
    jump.connect_activate(glib::clone!(
        #[weak]
        tabs,
        move |_, param| {
            let count = tabs.book.n_pages();
            let Some(number @ 1..=9) = param.and_then(|p| p.get::<i32>()) else {
                return;
            };
            let index = if number == 9 {
                count.saturating_sub(1)
            } else {
                number as u32 - 1
            };
            if index < count {
                tabs.switch(index);
            }
        }
    ));
    window.add_action(&jump);
    for number in 1..=9 {
        app.set_accels_for_action(
            &format!("win.jump-to-tab({number})"),
            &[&format!("<Alt>{number}")],
        );
    }
    for (name, shortcuts) in [
        ("new-window", &["<Control>n"][..]),
        ("open-folder-window", &["<Control><Shift>Return"]),
        ("new-tab", &["<Control>t"]),
        ("reopen-tab", &["<Control><Shift>t"]),
        ("open-folder-tab", &["<Control>Return"]),
        ("open-background-tab", &[]),
        #[cfg(feature = "terminal-panel")]
        ("terminal-panel", &[]),
        ("next-tab", &["<Control>Page_Down", "<Control>Tab"]),
        ("previous-tab", &["<Control>Page_Up", "<Control><Shift>Tab"]),
        ("move-tab-left", &["<Control><Shift>Page_Up"]),
        ("move-tab-right", &["<Control><Shift>Page_Down"]),
        ("search-tabs", &["<Control><Shift>a"]),
        ("compare-folders", &[]),
        ("sync-folders", &[]),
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
                #[cfg(feature = "terminal-panel")]
                "terminal-panel" => {
                    let tab = tabs.pages.borrow()[index as usize].clone();
                    crate::terminal::panel::Panel::toggle(&tab);
                }
                "close-tab" => tabs.close(index),
                "next-tab" => tabs.cycle(index, 1),
                "previous-tab" => tabs.cycle(index, -1),
                "move-tab-left" => tabs.move_tab(index, -1),
                "move-tab-right" => tabs.move_tab(index, 1),
                "sync-folders" => {
                    let tab = tabs.pages.borrow()[index as usize].clone();
                    synchronize::show(&tab);
                }
                "compare-folders" => {
                    let tab = tabs.pages.borrow()[index as usize].clone();
                    compare::show(&tab, &tabs.jobs);
                }
                "search-tabs" => {
                    if let Some(window) = tabs.book.root().and_downcast::<gtk::ApplicationWindow>()
                    {
                        switcher::show(&tabs, &window);
                    }
                }
                "reopen-tab" => tabs.reopen(),
                _ => {
                    let page = tabs.pages.borrow()[index as usize].active();
                    let folder = match name {
                        "new-tab" | "new-window" => page.directory.file(),
                        "open-folder-tab" | "open-folder-window" | "open-background-tab" => {
                            selected_folder(&page)
                        }
                        _ => None,
                    };
                    let Some(folder) = folder else { return };
                    if matches!(name, "new-window" | "open-folder-window") {
                        if let Some(app) = tabs
                            .book
                            .root()
                            .and_downcast::<gtk::ApplicationWindow>()
                            .and_then(|window| window.application())
                        {
                            crate::show_browser(&app, Directory::for_folder(&folder), &tabs.jobs);
                        }
                    } else if name == "open-background-tab" {
                        tabs.background(&folder);
                    } else {
                        tabs.add(Directory::for_folder(&folder));
                    }
                }
            }
        });
        window.add_action(&action);
        app.set_accels_for_action(&format!("win.{name}"), shortcuts);
    }
    tabs.add(directory);
    // Start keyboard navigation in the files, before GTK defaults to Close.
    // Set focus once without moving the cursor or selecting the first item.
    if let Some(tab) = tabs.pages.borrow().first() {
        gtk::prelude::GtkWindowExt::set_focus(window, Some(tab.active().file_widget()));
    }
    tabs
}

impl Tabs {
    fn layout(&self, width: i32) {
        let wide = width >= WIDE_WIDTH;
        if width > 0 && self.wide.replace(Some(wide)) != Some(wide) {
            for page in self.pages.borrow().iter() {
                page.layout(wide);
            }
        }
    }

    pub(super) fn initial_page(&self) -> Rc<Page> {
        self.pages.borrow()[0].active()
    }

    fn middle_click(self: &Rc<Self>, target: &gtk::Widget) -> bool {
        let Some(current) = self.book.current_page() else {
            return false;
        };
        let tab = self.pages.borrow()[current as usize].clone();
        if let Some(folder) = tab.folder_at(target) {
            self.background(&folder);
            return true;
        }
        let index = self.pages.borrow().iter().position(|tab| {
            self.book
                .tab_label(&tab.content)
                .is_some_and(|label| target == &label || target.is_ancestor(&label))
        });
        if let Some(index) = index {
            self.close(index as u32);
            return true;
        }
        false
    }

    fn background(self: &Rc<Self>, folder: &gio::File) {
        self.insert(
            Directory::for_folder(folder),
            FolderHistory::default(),
            self.book.n_pages(),
            false,
        );
    }

    fn add(self: &Rc<Self>, directory: Directory) {
        self.insert(
            directory,
            FolderHistory::default(),
            self.book.n_pages(),
            true,
        );
    }

    fn insert(
        self: &Rc<Self>,
        directory: Directory,
        history: FolderHistory,
        position: u32,
        activate: bool,
    ) -> Option<Rc<Tab>> {
        let window = self.book.root().and_downcast::<gtk::ApplicationWindow>()?;
        let app = window.application()?;
        let page = Tab::new(&app, &window, directory, &self.jobs, history);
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
        let position = position.min(self.book.n_pages());
        self.pages
            .borrow_mut()
            .insert(position as usize, page.clone());
        let index = self.book.insert_page(&content, Some(&tab), Some(position));
        self.book.set_tab_reorderable(&content, true);
        if self.book.n_pages() > 1 {
            self.book.set_show_tabs(true);
            if activate {
                self.switch(index);
            }
        }
        Some(page)
    }

    fn move_tab(&self, index: u32, step: i32) {
        if let Some(target) = index.checked_add_signed(step)
            && target < self.book.n_pages()
            && let Some(child) = self.book.nth_page(Some(index))
        {
            self.book.reorder_child(&child, Some(target));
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
            action.set_enabled(self.closed.borrow().len() != 0);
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

    fn close(self: &Rc<Self>, index: u32) {
        let count = self.book.n_pages();
        if count == 1 {
            if let Some(window) = self.book.root().and_downcast::<gtk::Window>() {
                window.close();
            }
            return;
        }
        #[cfg(feature = "terminal-panel")]
        if let Some(window) = self.book.root().and_downcast::<gtk::Window>() {
            let tab = self.pages.borrow()[index as usize].clone();
            if crate::terminal::panel::guard(
                &window,
                std::slice::from_ref(&tab),
                glib::clone!(
                    #[weak(rename_to = tabs)]
                    self,
                    #[weak]
                    tab,
                    move || {
                        if let Some(index) = tabs.book.page_num(&tab.content) {
                            tabs.close(index);
                        }
                    }
                ),
            ) {
                return;
            }
        }
        self.closed
            .borrow_mut()
            .remember(index, &self.pages.borrow()[index as usize]);
        self.update_reopen();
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
    let page = tabs.pages.borrow()[0].active();
    assert!(gtk::prelude::RootExt::focus(&window).is_some_and(|focus| {
        focus == *page.file_widget() || focus.is_ancestor(page.file_widget())
    }));
    assert!(first.selection_model().selection().is_empty());
    drop(page);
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

    // A mouse reorder and keyboard moves must update the same tab order.
    // Switching never replaces the models, their selections or histories.
    let content = tabs.pages.borrow()[1].content.clone();
    tabs.book.reorder_child(&content, Some(0));
    assert_eq!(tabs.book.current_page(), Some(0));
    assert_eq!(active(), second);
    activate("win.move-tab-right");
    assert_eq!(active(), second);
    assert_eq!(tabs.book.current_page(), Some(1));
    activate("win.move-tab-right");
    assert_eq!(tabs.book.current_page(), Some(1));
    activate("win.move-tab-left");
    assert_eq!(tabs.book.current_page(), Some(0));
    activate("win.move-tab-right");
    let jump = |number: i32| {
        gtk::prelude::WidgetExt::activate_action(
            &window,
            "win.jump-to-tab",
            Some(&number.to_variant()),
        )
        .unwrap()
    };
    jump(1);
    assert_eq!(active(), first);
    jump(8);
    assert_eq!(active(), first);
    jump(9);
    assert_eq!(active(), second);
    assert!(second.selection_model().is_selected(249));
    assert!(window.is_action_enabled("forward"));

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
    assert_eq!(tabs.closed.borrow().len(), CLOSED_LIMIT);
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
mod navigation_tests;
#[cfg(test)]
mod split_tests;
