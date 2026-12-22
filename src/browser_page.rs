//! Build one browser page for a tab, split pane or folder column.
mod actions;
mod navigation;

use gtk::{gio, glib, prelude::*};
use std::{cell::RefCell, rc::Rc};

use crate::{
    Directory, context_menu, convert, files, footer,
    history::{self, FolderHistory},
    jobs::Jobs,
    network, pattern, places,
    search::SearchBar,
    selection::FileSelection,
    tabs,
};
use navigation::Navigation;

// These handles stay on the stack during construction. Each signal chooses
// which objects to retain, and the finished page takes ownership of its widgets.
struct PageSetup<'a> {
    app: &'a gtk::Application,
    window: &'a gtk::ApplicationWindow,
    jobs: &'a Jobs,
    directory: Directory,
    actions: gio::SimpleActionGroup,
    history: Rc<RefCell<FolderHistory>>,
    selection: FileSelection,
    list: gtk::ListView,
    status: gtk::Label,
}

struct Controls {
    toolbar: gtk::Box,
    buttons: gtk::Box,
    file_controls: gtk::Box,
    hidden: gtk::ToggleButton,
    view: Rc<files::View>,
    search: Rc<SearchBar>,
    address: Rc<places::Location>,
    sidebar: gtk::Box,
    places: gtk::ToggleButton,
    navigation: Navigation,
    focus_filter: gio::SimpleAction,
}

struct Layout {
    content: gtk::Box,
    pane: gtk::Box,
    body: gtk::Box,
    files: gtk::Box,
    footer: gtk::Box,
    footer_line: gtk::Separator,
}

pub(super) fn browser_page(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    directory: Directory,
    jobs: &Jobs,
    history: FolderHistory,
) -> tabs::Page {
    let actions = gio::SimpleActionGroup::new();
    let history = Rc::new(RefCell::new(history));
    let selection = FileSelection::new(&directory);
    let list = gtk::ListView::new(Some(selection.clone()), None::<gtk::ListItemFactory>);
    list.add_css_class("odyssey-list");
    let status = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .margin_start(24)
        .margin_end(24)
        .margin_top(8)
        .margin_bottom(8)
        .css_classes(["odyssey-status"])
        .build();
    let page = PageSetup {
        app,
        window,
        jobs,
        directory,
        actions,
        history,
        selection,
        list,
        status,
    };
    page.install_activation();
    let controls = page.controls();
    let rows = page.install_rows(&controls);
    let layout = page.layout(&controls);
    page.install_shortcuts(&controls, &layout);
    let library = page.install_actions(&controls, &layout, &rows);
    tabs::Page {
        search: controls.search,
        library,
        hidden: controls.hidden,
        view: controls.view,
        pane: layout.pane,
        toolbar: controls.toolbar,
        history: page.history,
        content: layout.content,
        title: controls.navigation.title,
        places: controls.places,
        list: page.list,
        rows,
        directory: page.directory,
        actions: page.actions,
    }
}

impl PageSetup<'_> {
    fn controls(&self) -> Controls {
        let list = &self.list;
        let toolbar = gtk::Box::builder()
            .spacing(3)
            .css_classes(["odyssey-toolbar"])
            .build();
        let controls = gtk::Box::builder()
            .spacing(3)
            .margin_start(10)
            .margin_end(10)
            .margin_top(6)
            .margin_bottom(6)
            .hexpand(true)
            .build();
        toolbar.append(&controls);
        let hidden: gtk::ToggleButton = tool_button("Show hidden", "view-reveal-symbolic");
        let view = files::View::new(&self.directory, &hidden, self.jobs);
        let search = SearchBar::new();
        let focus_files = glib::clone!(
            #[weak]
            toolbar,
            #[weak]
            search,
            #[weak]
            view,
            #[weak]
            list,
            move || {
                // A late visit may finish after F6 or a tab switch. Only
                // the active pane has its toolbar mapped in the window.
                if !toolbar.is_mapped() {
                    return;
                }
                if let Some(results) = search.result_list() {
                    results.grab_focus();
                } else {
                    view.file_widget(&list).grab_focus();
                }
            }
        );
        let address = places::Location::new(&self.directory, focus_files.clone());
        network::watch(&self.directory);
        let sidebar = places::sidebar(&address, self.jobs);
        let places: gtk::ToggleButton = tool_button("Places", "sidebar-show-symbolic");
        places.set_active(true);
        places
            .bind_property("active", &sidebar, "visible")
            .sync_create()
            .build();
        controls.append(&places);
        let divider = gtk::Separator::new(gtk::Orientation::Vertical);
        divider.set_margin_top(6);
        divider.set_margin_bottom(6);
        divider.set_margin_start(5);
        divider.set_margin_end(5);
        controls.append(&divider);
        let navigation = self.navigation(&controls);
        let file_controls = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        file_controls.set_hexpand(true);
        controls.append(&file_controls);
        file_controls.append(&search.entry);
        file_controls.append(&search.options);
        file_controls.append(&search.scope);
        let focus_filter = self.search_actions(&search, focus_files);
        self.visibility_actions(&hidden, &search);
        file_controls.append(&hidden);
        Controls {
            toolbar,
            buttons: controls,
            file_controls,
            hidden,
            view,
            search,
            address,
            sidebar,
            places,
            navigation,
            focus_filter,
        }
    }

    fn install_rows(&self, controls: &Controls) -> Rc<context_menu::FileMenu> {
        let list = &self.list;
        let factory = files::entry_rows(&controls.view);
        let rows =
            context_menu::install(list, &factory, &self.directory, &controls.hidden, self.jobs);
        history::install(
            &self.history,
            &self.directory,
            list,
            &rows,
            &controls.view,
            &controls.toolbar,
        );
        list.set_factory(Some(&factory));
        self.directory.connect_local(
            "sort-applied",
            false,
            glib::clone!(
                #[weak]
                list,
                #[upgrade_or]
                None,
                move |_| {
                    if list.model().is_some_and(|model| model.n_items() > 0) {
                        // Reset GTK's previous scroll anchor so the new largest,
                        // newest or first item is visible, preserving selection.
                        let _ =
                            list.activate_action("list.scroll-to-item", Some(&0u32.to_variant()));
                    }
                    None
                }
            ),
        );
        rows
    }

    fn layout(&self, controls: &Controls) -> Layout {
        let scroller = gtk::ScrolledWindow::builder()
            .child(&self.list)
            .overlay_scrolling(false)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let pane = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .css_classes(["odyssey-main"])
            .build();
        pane.append(&controls.toolbar);
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_start(24)
            .margin_end(24)
            .vexpand(true)
            .build();
        let heading = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .margin_top(20)
            .margin_bottom(18)
            .css_classes(["odyssey-folder-header"])
            .build();
        heading.append(&controls.navigation.title);
        controls.address.append_to(&heading);
        body.append(&heading);
        let files = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&files);
        files.append(&controls.view.headings);
        files.append(&scroller);
        convert::install(&files, &self.directory, self.jobs);
        pane.append(&body);
        let footer_line = gtk::Separator::new(gtk::Orientation::Horizontal);
        pane.append(&footer_line);
        let footer = self.footer();
        pane.append(&footer);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&controls.sidebar);
        content.append(&pane);
        Layout {
            content,
            pane,
            body,
            files,
            footer,
            footer_line,
        }
    }

    fn footer(&self) -> gtk::Box {
        let selected = gtk::Label::builder()
            .css_classes(["odyssey-status"])
            .margin_end(24)
            .visible(false)
            .build();
        let update_selected = glib::clone!(
            #[weak]
            selected,
            move |model: &FileSelection| {
                let count = model.selection().size();
                selected.set_visible(count > 0);
                if count > 0 {
                    selected.set_label(&format!("{count} selected"));
                }
            }
        );
        self.selection.connect_selection_changed({
            let update_selected = update_selected.clone();
            move |model, _, _| update_selected(model)
        });
        self.selection
            .connect_items_changed(move |model, _, _, _| update_selected(model));
        let footer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        self.status.set_hexpand(true);
        footer.append(&self.status);
        footer.append(&selected);
        footer::install(&footer, &self.directory, &self.selection);
        footer.append(&pattern::menu(
            self.app,
            self.window,
            &self.actions,
            &self.directory,
        ));
        footer
    }
}

pub(super) fn tool_button<T: IsA<gtk::Button> + IsA<glib::Object>>(
    label: &'static str,
    icon: &str,
) -> T {
    // GTK 4.0 supports accessibility properties in Builder markup; gtk4-rs exposes
    // the corresponding Rust setter with its GTK 4.10 feature. Labels are constants.
    let class = T::static_type().name();
    let builder = gtk::Builder::from_string(&format!(
        r#"<interface><object class="{class}" id="button"><accessibility>
        <property name="label">{label}</property></accessibility></object></interface>"#
    ));
    let button = builder.object::<T>("button").expect("toolbar button");
    let base: &gtk::Button = button.upcast_ref();
    base.set_icon_name(icon);
    base.set_tooltip_text(Some(label));
    base.add_css_class("odyssey-tool");
    button
}

// Each toolbar keeps its actions available to shortcuts. GTK only needs the
// menu item widgets once the user first opens the corresponding popup.
pub(super) fn menu_on_open(
    button: gtk::MenuButton,
    model: impl Fn() -> gio::Menu + 'static,
) -> gtk::MenuButton {
    button.set_create_popup_func(move |button| {
        if button.popover().is_none() {
            button.set_menu_model(Some(&model()));
        }
    });
    button
}
