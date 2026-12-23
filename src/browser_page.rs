//! Build one browser page for a tab, split pane or folder column.
mod actions;
mod chrome;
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
    view_switch: gtk::Box,
    hidden: gtk::ToggleButton,
    view: Rc<files::View>,
    search: Rc<SearchBar>,
    address: Rc<places::Location>,
    sidebar: gtk::Box,
    mounts: places::MountWatch,
    places: gtk::ToggleButton,
    navigation: Navigation,
    focus_filter: gio::SimpleAction,
}

struct Layout {
    content: gtk::Box,
    pane: gtk::Box,
    body: gtk::Box,
    files: gtk::Box,
    result_count: gtk::Box,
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
        .wrap_mode(gtk::pango::WrapMode::WordChar)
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
        view_switch: controls.view_switch,
        history: page.history,
        content: layout.content,
        title: controls.navigation.title,
        places: controls.places,
        mounts: Some(controls.mounts).into(),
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
            .margin_start(12)
            .margin_end(8)
            .margin_top(9)
            .margin_bottom(9)
            .hexpand(true)
            .build();
        toolbar.append(&chrome::handle(&controls));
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
        let (sidebar, mounts) = places::sidebar(&address, self.jobs, &self.actions);
        crate::customize::sidebar(&sidebar);
        crate::customize::toolbar_menu(&toolbar);
        let places: gtk::ToggleButton = tool_button("Places", "finder-sidebar");
        places.set_active(true);
        places
            .bind_property("active", &sidebar, "visible")
            .sync_create()
            .build();
        chrome::install_controls(self.window, &sidebar, &places, &controls);
        let navigation = self.navigation(&controls);
        controls.append(&navigation.title);
        let file_controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        controls.append(&file_controls);
        let focus_filter = self.search_actions(&search, focus_files);
        self.visibility_actions(&hidden, &search);
        let modes = gtk::Box::builder()
            .css_classes(["odyssey-view-switch"])
            .margin_start(6)
            .margin_end(4)
            .build();
        for (key, name, icon) in [
            ("icons", "Icons", "finder-icons"),
            ("details", "Details", "finder-list"),
            ("columns", "Column View (F4)", "finder-columns"),
            ("gallery", "Gallery", "finder-gallery"),
        ] {
            let button: gtk::ToggleButton = tool_button(name, icon);
            if key == "columns" {
                button.add_css_class("od-columns-button");
                button.set_action_name(Some("win.column-view"));
            } else {
                button.set_action_target_value(Some(&key.to_variant()));
                button.set_action_name(Some("win.view"));
            }
            modes.append(&button);
        }
        // Responsive and archive visibility are separate from the user's choices.
        let view_switch = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        view_switch.append(&modes);
        file_controls.append(&view_switch);
        Controls {
            view_switch,
            toolbar,
            buttons: controls,
            file_controls,
            hidden,
            view,
            search,
            address,
            sidebar,
            mounts,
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
            .margin_start(12)
            .margin_end(12)
            .vexpand(true)
            .build();
        let heading = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .hexpand(true)
            .css_classes(["odyssey-folder-header"])
            .build();
        controls.address.append_to(&heading);
        body.set_margin_top(6);

        // The query belongs to the pane even when its toolbar moves into
        // the shared split-view stack.
        let search = &controls.search;
        let filters = gtk::Box::builder()
            .spacing(6)
            .margin_start(8)
            .margin_end(8)
            .margin_bottom(10)
            .build();
        filters.append(&search.entry);
        filters.append(&search.options);
        filters.append(&search.scope);
        search
            .toggle
            .bind_property("active", &filters, "visible")
            .sync_create()
            .build();
        body.append(&filters);
        let files = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(&files);
        files.append(&controls.view.headings);
        files.append(&scroller);
        convert::install(&files, &self.directory, self.jobs);
        pane.append(&body);
        let footer_line = gtk::Separator::new(gtk::Orientation::Horizontal);
        pane.append(&footer_line);
        let path_bar = gtk::Box::builder()
            .css_classes(["od-path-bar"])
            .spacing(2)
            .build();
        let up: gtk::Button = tool_button("Up", "go-up-symbolic");
        up.set_action_name(Some("win.up"));
        path_bar.append(&up);
        path_bar.append(&heading);
        path_bar.append(&controls.hidden);
        pane.append(&path_bar);
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        files
            .bind_property("visible", &tools, "visible")
            .sync_create()
            .build();
        path_bar.append(&tools);
        self.status
            .connect_label_notify(|label| label.set_visible(!label.label().is_empty()));
        self.status.set_visible(!self.status.label().is_empty());
        files.append(&self.status);

        // The folder summary and the search count are mutually exclusive.
        // Keep the summary directly in the footer's accessibility tree.
        let footer = gtk::CenterBox::new();
        footer.add_css_class("odyssey-footer");
        files::status_bar_action(self.app)
            .bind_property("state", &footer, "visible")
            .transform_to(|_, value: glib::Variant| value.get::<bool>())
            .sync_create()
            .build();
        let summary = footer::install(&tools, &self.directory, &self.selection, &controls.sidebar);
        let zoom = controls.view.zoom_controls();
        summary.set_hexpand(false);
        footer.set_center_widget(Some(&summary));
        footer.set_end_widget(Some(&zoom));
        for widget in [summary.upcast_ref::<gtk::Widget>(), zoom.upcast_ref()] {
            files
                .bind_property("visible", widget, "visible")
                .sync_create()
                .build();
        }
        tools.append(&pattern::menu(
            self.app,
            self.window,
            &self.actions,
            &self.directory,
        ));
        let result_count = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        footer.set_start_widget(Some(&result_count));
        pane.append(&footer);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&controls.sidebar);
        content.append(&pane);
        Layout {
            content,
            pane,
            body,
            files,
            result_count,
        }
    }
}

fn named_button<T: IsA<gtk::Widget> + Default>(label: &str) -> T {
    let button = T::default();
    crate::accessibility::set_label(button.upcast_ref(), label);
    button
}

pub(super) fn tool_button<T: IsA<gtk::Button> + IsA<gtk::Widget> + Default>(
    label: &str,
    icon: &str,
) -> T {
    tool_button_sized(label, icon, 19)
}

pub(super) fn tool_button_sized<T: IsA<gtk::Button> + IsA<gtk::Widget> + Default>(
    label: &str,
    icon: &str,
    pixels: i32,
) -> T {
    let button = named_button::<T>(label);
    let base: &gtk::Button = button.upcast_ref();
    if icon.starts_with("finder-") {
        base.set_child(Some(&crate::finder_icons::image(icon, pixels)));
    } else {
        base.set_icon_name(icon);
    }
    base.set_tooltip_text(Some(label));
    base.add_css_class("odyssey-tool");
    button
}

pub(super) fn icon_menu(label: &str, icon: &str, fallback: &str) -> gtk::MenuButton {
    let button = named_button::<gtk::MenuButton>(label);
    button.set_tooltip_text(Some(label));
    // GtkMenuButton gained custom children in GTK 4.6.
    if button.has_property("child") {
        button.set_property("child", crate::finder_icons::image(icon, 19));
    } else {
        button.set_icon_name(fallback);
    }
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
            let popup = gtk::PopoverMenu::from_model_full(&model(), gtk::PopoverMenuFlags::NESTED);
            popup.set_has_arrow(false);
            button.set_popover(Some(&popup));
        }
    });
    button
}
