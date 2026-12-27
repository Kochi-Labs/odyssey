//! Customization is shared by all windows. Pages register weak widget handles,
//! so closing a pane releases its controls even if the editor is open.
use super::{config, enqueue, read_setting, write_setting};
use crate::{
    i18n::{mark, tr},
    style::dialog as review,
};
use gtk::{gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const FILE: &str = "window-layout";
// Each index is a permanent bit in the v1 hidden mask. Skip retired
// destinations in the editor without renumbering later places.
const RETIRED: (&str, &str) = ("", "");
const PLACES: &[(&str, &str)] = &[
    ("recent", "Recents"),
    ("shared", "Shared"),
    ("applications", "Applications"),
    ("desktop", "Desktop"),
    ("documents", "Documents"),
    ("downloads", "Downloads"),
    ("movies", "Movies"),
    ("music", "Music"),
    ("pictures", "Pictures"),
    ("starred", "Starred"),
    RETIRED,
    ("home", "Home"),
    ("filesystem", "File System"),
    RETIRED,
    ("trash", "Trash"),
    ("connect", "Connect to Server"),
    ("tags", "Tags"),
    RETIRED, // Former Folder Tree button. The tree is now a menu action.
    ("storage", "Drive Storage"),
];
// Keep these IDs stable in the v1 file. The first four controls are supplied
// by the page because their commands and menus depend on its selection.
const TOOLS: &[(&str, &str, Option<&str>)] = &[
    (mark("View buttons"), "finder-icons", None),
    (mark("New Folder"), "finder-new-folder", None),
    (mark("Share"), "finder-share", None),
    (mark("Tags"), "finder-tags", None),
    (mark("Up"), "go-up-symbolic", Some("win.up")),
    (
        mark("Refresh"),
        "view-refresh-symbolic",
        Some("win.refresh"),
    ),
    (
        mark("Quick Look"),
        "view-reveal-symbolic",
        Some("win.preview"),
    ),
];
type Order = [u8; TOOLS.len()];
const DEFAULT_ORDER: Order = [0, 1, 2, 3, 4, 5, 6];
const HISTORY: usize = TOOLS.len();
const SEARCH: usize = HISTORY + 1;
const FIRST_PLACE: usize = SEARCH + 1;
const WIDTHS: [i32; 3] = [176, 204, 232];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Settings {
    hidden: u32,
    order: Order,
    width: usize,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            hidden: (1 << 4) | (1 << 5) | (1 << 6),
            order: DEFAULT_ORDER,
            width: 1,
        }
    }
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn customize_controls_apply_cancel_and_reset() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "files::view::preferences::customize::customize_controls_apply_cancel_and_reset",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.CustomizeTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let _tabs = crate::show_browser(
                &app,
                crate::Directory::for_folder(&gio::File::for_path(home)),
                &Default::default(),
            );
            let window = app.active_window().unwrap();
            let root = window.upcast_ref::<gtk::Widget>();
            wait_for(|| window.is_mapped());
            let open = |action: &str| {
                root.activate_action(action, None).unwrap();
                let editor = || {
                    gtk::Window::list_toplevels()
                        .into_iter()
                        .find_map(|w| w.downcast::<gtk::Dialog>().ok().filter(|d| d.is_mapped()))
                };
                wait_for(|| editor().is_some());
                editor().unwrap()
            };
            let toggle = |dialog: &gtk::Dialog, label: &str| {
                let check = find(dialog.upcast_ref(), &|c: &gtk::CheckButton| {
                    c.label().as_deref() == Some(label)
                })
                .unwrap();
                check.set_active(!check.is_active());
            };
            let apply = |dialog: gtk::Dialog| {
                dialog.response(gtk::ResponseType::Accept);
                wait_for(|| !dialog.is_visible());
            };
            let share = find(root, &|b: &gtk::MenuButton| {
                b.tooltip_text().as_deref() == Some("Share")
            })
            .unwrap();
            let refresh = find(root, &|b: &gtk::Button| {
                b.tooltip_text().as_deref() == Some("Refresh")
            })
            .unwrap();
            let dialog = open("win.customize-toolbar");
            toggle(&dialog, "Share");
            dialog.response(gtk::ResponseType::Cancel);
            assert!(share.is_mapped());
            // Keep a draft from another window while visibility and order change.
            let draft_body = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let draft = Editor::new(false, &draft_body);
            let search = find(draft_body.upcast_ref(), &|c: &gtk::CheckButton| {
                c.label().as_deref() == Some("Search")
            })
            .unwrap();
            search.set_active(false);
            let dialog = open("win.customize-toolbar");
            toggle(&dialog, "Share");
            toggle(&dialog, "Refresh");
            find(dialog.upcast_ref(), &|b: &gtk::Button| {
                b.tooltip_text().as_deref() == Some("Move New Folder left")
            })
            .unwrap()
            .emit_clicked();
            let moved = find(dialog.upcast_ref(), &|c: &gtk::CheckButton| {
                c.label().as_deref() == Some("New Folder")
            })
            .unwrap();
            assert_eq!(
                gtk::prelude::RootExt::focus(&dialog).as_ref(),
                Some(moved.upcast_ref())
            );
            apply(dialog);
            assert!(!share.get_visible() && refresh.get_visible());
            assert_eq!(
                draft.settings(),
                Settings {
                    hidden: CURRENT.get().hidden | (1 << SEARCH),
                    ..CURRENT.get()
                }
            );
            let modes = find(root, &|b: &gtk::Box| b.has_css_class("odyssey-view-switch")).unwrap();
            assert_eq!(
                modes
                    .prev_sibling()
                    .unwrap()
                    .downcast::<gtk::Button>()
                    .unwrap()
                    .action_name()
                    .as_deref(),
                Some("win.new-folder")
            );
            let sidebar = find(root, &|b: &gtk::Box| b.has_css_class("odyssey-sidebar")).unwrap();
            let sidebar_body = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let sidebar_draft = Editor::new(true, &sidebar_body);
            let dialog = open("win.customize-sidebar");
            for retired in ["iCloud Drive", "AirDrop", "Folder Tree"] {
                assert!(
                    find(dialog.upcast_ref(), &|c: &gtk::CheckButton| {
                        c.label().as_deref() == Some(retired)
                    })
                    .is_none()
                );
            }
            let storage = sidebar.last_child().unwrap();
            assert!(storage.get_visible());
            toggle(&dialog, "Drive Storage");
            toggle(&dialog, "Tags");
            find(dialog.upcast_ref(), &|_: &gtk::DropDown| true)
                .unwrap()
                .set_selected(2);
            apply(dialog);
            assert_eq!(sidebar.width_request(), 232);
            assert!(!storage.get_visible());
            assert!(
                !find(sidebar.upcast_ref(), &|l: &gtk::Label| l.text() == "Tags")
                    .unwrap()
                    .get_visible()
            );
            assert!(!share.get_visible());
            let saved = read_setting(&config().join(FILE)).unwrap();
            assert_eq!(Settings::parse(&saved), Some(CURRENT.get()));
            // Tags must retain bit 25 in v1 layouts despite the retired slots.
            assert!(!CURRENT.get().visible(25));
            assert_eq!(sidebar_draft.settings(), CURRENT.get());
            draft.reset();
            let reset_toolbar = draft.settings();
            assert_eq!(reset_toolbar.order, DEFAULT_ORDER);
            assert_eq!(reset_toolbar.width, 2);
            assert!(reset_toolbar.visible(2) && !reset_toolbar.visible(25));
            for action in ["win.customize-sidebar", "win.customize-toolbar"] {
                let dialog = open(action);
                dialog.response(gtk::ResponseType::Other(1));
                apply(dialog);
            }
            assert_eq!(CURRENT.get(), Settings::default());
            assert!(storage.get_visible());
            assert!(share.get_visible() && !refresh.get_visible());

            // On a short screen the responses stay outside the scrollable
            // section and tabbing can reach the last setting with large text.
            gtk::Settings::default()
                .unwrap()
                .set_gtk_font_name(Some("Sans 20"));
            for action in [
                "win.customize-toolbar",
                "win.customize-sidebar",
                "win.icon-layout",
            ] {
                let dialog = open(action);
                dialog.set_default_size(360, 240);
                let viewport = find(dialog.upcast_ref(), &|_: &gtk::Viewport| true).unwrap();
                assert!(viewport.is_scroll_to_focus());
                let apply = dialog
                    .widget_for_response(gtk::ResponseType::Accept)
                    .unwrap();
                assert!(!apply.is_ancestor(&viewport));
                let adjustment = viewport.vadjustment().unwrap();
                wait_for(|| {
                    dialog.is_sensitive()
                        && adjustment.page_size() > 0.
                        && adjustment.upper() > adjustment.page_size()
                });
                let last = if action == "win.icon-layout" {
                    find(viewport.upcast_ref(), &|d: &gtk::DropDown| {
                        d.selected() == 1
                            && d.model()
                                .unwrap()
                                .item(0)
                                .and_downcast::<gtk::StringObject>()
                                .unwrap()
                                .string()
                                == "1 line"
                    })
                    .unwrap()
                    .upcast::<gtk::Widget>()
                } else {
                    let label = if action == "win.customize-sidebar" {
                        "Drive Storage"
                    } else {
                        "Quick Look"
                    };
                    find(viewport.upcast_ref(), &|c: &gtk::CheckButton| {
                        c.label().as_deref() == Some(label)
                    })
                    .unwrap()
                    .upcast::<gtk::Widget>()
                };
                assert!(last.grab_focus());
                wait_for(|| adjustment.value() > 0.);
                assert!(apply.is_mapped());
                dialog.response(gtk::ResponseType::Cancel);
            }
            window.close();
        },
    );
}
impl Settings {
    fn visible(self, id: usize) -> bool {
        self.hidden & (1 << id) == 0
    }

    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split_whitespace();
        if parts.next()? != "v1" {
            return None;
        }
        let hidden = u32::from_str_radix(parts.next()?, 16).ok()?;
        let width = parts.next()?.parse().ok()?;
        let order: Order = parts.next()?.as_bytes().try_into().ok()?;
        let order = order.map(|c| c.wrapping_sub(b'0'));
        let mut sorted = order;
        sorted.sort_unstable();
        (sorted == DEFAULT_ORDER
            && width < WIDTHS.len()
            && hidden >> (FIRST_PLACE + PLACES.len()) == 0
            && parts.next().is_none())
        .then_some(Self {
            hidden,
            order,
            width,
        })
    }
    fn encode(self) -> String {
        let order: String = self
            .order
            .map(|n| char::from(b'0' + n))
            .into_iter()
            .collect();
        format!("v1 {:x} {} {}", self.hidden, self.width, order)
    }
}

thread_local! {
    static CURRENT: Cell<Settings> = Cell::default();
    static BINDINGS: RefCell<Vec<(glib::WeakRef<gtk::Widget>,Binding)>> = const {RefCell::new(Vec::new())};
}

#[derive(Clone)]
enum Binding {
    Visibility(usize),
    Width,
    Tools(Rc<Vec<glib::WeakRef<gtk::Widget>>>, Rc<Cell<bool>>),
}

impl Binding {
    fn apply(&self, widget: &gtk::Widget, settings: Settings) {
        match self {
            Self::Visibility(id) => widget.set_visible(settings.visible(*id)),
            Self::Width => widget.set_width_request(WIDTHS[settings.width]),
            Self::Tools(items, roomy) => {
                let parent = widget.downcast_ref::<gtk::Box>().unwrap();
                // Keep the first four chosen controls on smaller desktops.
                // Allow more when the segmented view switch is hidden.
                let mut slots = if roomy.get() || !settings.visible(0) {
                    TOOLS.len()
                } else {
                    4
                };
                let mut previous = None;
                for id in settings.order.map(usize::from) {
                    if let Some(item) = items[id].upgrade() {
                        let show = slots > 0 && settings.visible(id);
                        slots -= usize::from(show);
                        item.set_visible(show);
                        if item.prev_sibling() != previous {
                            parent.reorder_child_after(&item, previous.as_ref());
                        }
                        previous = Some(item);
                    }
                }
            }
        }
    }
    fn bind(self, widget: &impl IsA<gtk::Widget>) {
        let widget = widget.as_ref();
        self.apply(widget, CURRENT.get());
        BINDINGS.with_borrow_mut(|items| {
            if items.len() == items.capacity() {
                items.retain(|(w, _)| w.upgrade().is_some());
            }
            items.push((widget.downgrade(), self));
        });
    }
}

fn publish(settings: Settings) {
    if CURRENT.replace(settings) == settings {
        return;
    }
    let bindings = BINDINGS.with_borrow_mut(|items| {
        items.retain(|(w, _)| w.upgrade().is_some());
        items.clone()
    });
    for (widget, binding) in bindings {
        if let Some(widget) = widget.upgrade() {
            binding.apply(&widget, settings);
        }
    }
}

pub(crate) fn sidebar_item(widget: &impl IsA<gtk::Widget>, key: &'static str) {
    let id = PLACES
        .iter()
        .position(|(k, _)| *k == key)
        .expect("known sidebar item");
    Binding::Visibility(FIRST_PLACE + id).bind(widget);
}
pub(crate) fn navigation(widget: &gtk::Box) {
    Binding::Visibility(HISTORY).bind(widget);
}
pub(crate) fn search(widget: &gtk::Box) {
    Binding::Visibility(SEARCH).bind(widget);
}
pub(crate) fn sidebar(widget: &gtk::Box) {
    Binding::Width.bind(widget);
    context(widget, true);
}
pub(crate) fn toolbar_menu(widget: &gtk::Box) {
    context(widget, false);
}

pub(crate) fn toolbar(group: &gtk::Box, window: &gtk::ApplicationWindow) {
    for &(label, icon, action) in TOOLS {
        if let Some(action) = action {
            let button: gtk::Button = crate::tool_button(&tr(label), icon);
            button.set_action_name(Some(action));
            group.append(&button);
        }
    }
    let items: Vec<_> = std::iter::successors(group.first_child(), |w| w.next_sibling())
        .map(|w| w.downgrade())
        .collect();
    assert_eq!(items.len(), TOOLS.len());
    let roomy = |w: &gtk::ApplicationWindow| w.is_maximized() || w.default_width() >= 944;
    let wide = Rc::new(Cell::new(roomy(window)));
    let binding = Binding::Tools(Rc::new(items), wide.clone());
    for signal in ["notify::default-width", "notify::maximized"] {
        window.connect_closure(
            signal,
            false,
            glib::closure_local!(
                #[watch]
                group,
                #[strong]
                wide,
                #[strong]
                binding,
                move |window: gtk::ApplicationWindow, _: glib::ParamSpec| {
                    let next = roomy(&window);
                    if wide.replace(next) != next {
                        binding.apply(group.upcast_ref(), CURRENT.get());
                    }
                }
            ),
        );
    }
    binding.bind(group);
}

// Keep a direct route back to the editor even after hiding all optional items.
fn context(widget: &gtk::Box, sidebar: bool) {
    let click = gtk::GestureClick::new();
    click.set_button(gtk::gdk::BUTTON_SECONDARY);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    click.connect_pressed(move |gesture, _, x, y| {
        let Some(parent) = gesture.widget() else {
            return;
        };
        gesture.set_state(gtk::EventSequenceState::Claimed);
        let menu = gio::Menu::new();
        if sidebar {
            menu.append(
                Some(&crate::i18n::tr("Folder Tree")),
                Some("win.folder-tree"),
            );
            menu.append(
                Some(&tr("Customize Sidebar…")),
                Some("win.customize-sidebar"),
            );
            menu.append(Some(&tr("Hide Sidebar")), Some("win.toggle-places"));
        } else {
            menu.append(
                Some(&tr("Customize Toolbar…")),
                Some("win.customize-toolbar"),
            );
            menu.append(
                Some(&tr("Customize Sidebar…")),
                Some("win.customize-sidebar"),
            );
            menu.append(Some(&tr("Icon Layout…")), Some("win.icon-layout"));
        }
        let popup = gtk::PopoverMenu::from_model(Some(&menu));
        popup.set_has_arrow(false);
        popup.set_parent(&parent);
        popup.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popup.connect_closed(|popover| popover.unparent());
        popup.popup();
    });
    widget.add_controller(click);
}

pub(crate) fn install(window: &gtk::ApplicationWindow) {
    thread_local! {static STARTED: Cell<bool> = const {Cell::new(false)};}
    if !STARTED.replace(true) {
        enqueue(async {
            if let Ok(Some(settings)) = gio::spawn_blocking(|| {
                read_setting(&config().join(FILE))
                    .as_deref()
                    .and_then(Settings::parse)
            })
            .await
            {
                publish(settings);
            }
        });
    }
    for (name, sidebar) in [("customize-toolbar", false), ("customize-sidebar", true)] {
        let action = gio::SimpleAction::new(name, None);
        action.connect_activate(glib::clone!(
            #[weak]
            window,
            move |_, _| {
                let window = window.downgrade();
                enqueue(async move {
                    if let Some(window) = window.upgrade() {
                        editor(&window, sidebar);
                    }
                });
            }
        ));
        window.add_action(&action);
    }
}

struct Editor {
    checks: Vec<(usize, gtk::CheckButton)>,
    width: Option<gtk::DropDown>,
    rows: Vec<(gtk::Box, gtk::Button, gtk::Button)>,
    list: gtk::Box,
    order: Cell<Order>,
    // None after an explicit Reset, which applies to this whole editor.
    opened: Cell<Option<Settings>>,
}
impl Editor {
    fn new(sidebar: bool, content: &gtk::Box) -> Rc<Self> {
        let mut checks = Vec::new();
        let mut rows = Vec::new();
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mut width = None;
        let check = |id, title: &str, checks: &mut Vec<_>| {
            let button = gtk::CheckButton::with_label(title);
            review::wrap_check(&button);
            button.set_hexpand(true);
            checks.push((id, button.clone()));
            button
        };
        if sidebar {
            let sizes = gtk::DropDown::from_strings(&[&tr("Narrow"), &tr("Standard"), &tr("Wide")]);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            let title = gtk::Label::with_mnemonic(&tr("Sidebar _width"));
            title.set_wrap(true);
            title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            title.set_mnemonic_widget(Some(&sizes));
            title.set_xalign(0.);
            title.set_hexpand(true);
            row.append(&title);
            row.append(&sizes);
            content.append(&row);
            width = Some(sizes);
            let grid = gtk::Grid::builder()
                .column_spacing(18)
                .row_spacing(6)
                .column_homogeneous(true)
                .build();
            for (i, &place) in PLACES.iter().enumerate() {
                if place == RETIRED {
                    continue;
                }
                let (_, name) = place;
                let slot = checks.len() as i32;
                let button = check(i + FIRST_PLACE, &crate::i18n::tr(name), &mut checks);
                grid.attach(&button, slot / 8, slot % 8, 1, 1);
            }
            content.append(&grid);
        } else {
            let fixed = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            fixed.append(&check(HISTORY, &tr("Back and Forward"), &mut checks));
            fixed.append(&check(SEARCH, &tr("Search"), &mut checks));
            content.append(&fixed);
            content.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let hint = gtk::Label::new(Some(&tr(
                "Arrange buttons from left to right with Alt+↑ and Alt+↓.",
            )));
            hint.set_wrap(true);
            hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            hint.add_css_class("dim-label");
            hint.set_xalign(0.);
            content.append(&hint);
            for (id, &(title, icon, _)) in TOOLS.iter().enumerate() {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                row.append(&crate::finder_icons::image(icon, 18));
                let title = tr(title);
                row.append(&check(id, &title, &mut checks));
                let arrow = |message: &str, symbol: &str| {
                    let button = gtk::Button::from_icon_name(symbol);
                    button.add_css_class("flat");
                    let label = tr(message).replace("{title}", &title);
                    button.set_tooltip_text(Some(&label));
                    crate::accessibility::set_label(button.upcast_ref(), &label);
                    row.append(&button);
                    button
                };
                let up = arrow(mark("Move {title} left"), "go-up-symbolic");
                let down = arrow(mark("Move {title} right"), "go-down-symbolic");
                list.append(&row);
                rows.push((row, up, down));
            }
            content.append(&list);
        }
        let editor = Rc::new(Self {
            checks,
            width,
            rows,
            list,
            order: Cell::new(DEFAULT_ORDER),
            opened: Cell::new(Some(CURRENT.get())),
        });
        for (id, (_, up, down)) in editor.rows.iter().enumerate() {
            let keys = gtk::EventControllerKey::new();
            keys.connect_key_pressed(glib::clone!(
                #[weak]
                editor,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, key, _, mods| {
                    use gtk::gdk::{Key, ModifierType};
                    if mods & gtk::accelerator_get_default_mod_mask() != ModifierType::ALT_MASK {
                        return glib::Propagation::Proceed;
                    }
                    let step = match key {
                        Key::Up => -1,
                        Key::Down => 1,
                        _ => return glib::Propagation::Proceed,
                    };
                    editor.move_button(id, step);
                    glib::Propagation::Stop
                }
            ));
            editor.rows[id].0.add_controller(keys);
            for (button, step) in [(up, -1), (down, 1)] {
                button.connect_clicked(glib::clone!(
                    #[weak]
                    editor,
                    move |_| {
                        editor.move_button(id, step);
                    }
                ));
            }
        }
        editor.populate(CURRENT.get());
        editor
    }

    fn move_button(&self, id: usize, step: isize) {
        let mut order = self.order.get();
        let i = order.iter().position(|v| usize::from(*v) == id).unwrap();
        if let Some(j) = i.checked_add_signed(step).filter(|j| *j < order.len()) {
            order.swap(i, j);
            self.arrange(order);
            // Keep focus on this option even when the arrow becomes disabled.
            if let Some((_, check)) = self.checks.iter().find(|(index, _)| *index == id) {
                check.grab_focus();
            }
        }
    }

    fn arrange(&self, order: Order) {
        self.order.set(order);
        let mut previous = None;
        for (index, id) in order.into_iter().enumerate() {
            let (row, up, down) = &self.rows[usize::from(id)];
            self.list.reorder_child_after(row, previous);
            previous = Some(row);
            up.set_sensitive(index != 0);
            down.set_sensitive(index + 1 < order.len());
        }
    }

    fn populate(&self, settings: Settings) {
        for (id, check) in &self.checks {
            check.set_active(settings.visible(*id));
        }
        if let Some(width) = &self.width {
            width.set_selected(settings.width as u32);
        } else {
            self.arrange(settings.order);
        }
    }

    fn reset(&self) {
        self.opened.set(None);
        self.populate(Settings::default());
    }

    fn settings(&self) -> Settings {
        // Called in the serialized save queue. Another window may have
        // committed changes since this dialog opened. Preserve untouched
        // fields and the other editor's settings, including retired slots.
        let mut settings = CURRENT.get();
        let opened = self.opened.get();
        for (id, check) in &self.checks {
            if opened.is_some_and(|old| old.visible(*id) == check.is_active()) {
                continue;
            }
            if check.is_active() {
                settings.hidden &= !(1 << id);
            } else {
                settings.hidden |= 1 << id;
            }
        }
        if let Some(width) = &self.width {
            let selected = width.selected() as usize;
            if opened.is_none_or(|old| old.width != selected) {
                settings.width = selected;
            }
        } else if opened.is_none_or(|old| old.order != self.order.get()) {
            settings.order = self.order.get();
        }
        settings
    }
}

fn editor(window: &gtk::ApplicationWindow, sidebar: bool) {
    let title = if sidebar {
        tr("Customize Sidebar")
    } else {
        tr("Customize Toolbar")
    };
    let (dialog, content) = super::layout_dialog(window, &title);
    let form = Editor::new(sidebar, &content);
    let message = gtk::Label::builder()
        .label(tr("Could not save changes. Please try again."))
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .visible(false)
        .css_classes(["error"])
        .build();
    content.append(&message);
    dialog.connect_response(move |dialog, response| match response {
        gtk::ResponseType::Other(1) => form.reset(),
        gtk::ResponseType::Accept if dialog.is_sensitive() => {
            dialog.set_sensitive(false);
            let hold = dialog
                .transient_for()
                .and_then(|w| w.application())
                .map(|app| app.hold());
            let dialog = dialog.downgrade();
            let message = message.downgrade();
            let form = form.clone();
            enqueue(async move {
                let _hold = hold;
                let next = form.settings();
                let result = gio::spawn_blocking(move || {
                    write_setting(&config().join(FILE), &next.encode())
                })
                .await;
                if matches!(result, Ok(Ok(()))) {
                    publish(next);
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.destroy();
                    }
                } else if let (Some(dialog), Some(message)) = (dialog.upgrade(), message.upgrade())
                {
                    message.set_visible(true);
                    dialog.set_sensitive(true);
                }
            });
        }
        _ => dialog.destroy(),
    });
    dialog.present();
}

#[test]
fn translated_layout_labels_and_move_actions_use_the_loaded_catalog() {
    for (language, title, moved) in [
        (
            "de",
            "Werkzeugleiste anpassen",
            "„Neuer Ordner“ nach links verschieben",
        ),
        (
            "es",
            "Personalizar barra de herramientas",
            "Mover «Nueva carpeta» a la izquierda",
        ),
        (
            "fr",
            "Personnaliser la barre d’outils",
            "Déplacer « Nouveau dossier » vers la gauche",
        ),
        ("ml", "ടൂൾബാർ ഇഷ്ടാനുസൃതമാക്കുക", "«പുതിയ ഫോൾഡർ» ഇടത്തേക്ക് നീക്കുക"),
    ] {
        crate::i18n::tests::with_catalog(language, || {
            assert_eq!(tr("Customize Toolbar"), title);
            assert_eq!(
                tr("Move {title} left").replace("{title}", &tr(TOOLS[1].0)),
                moved
            );
            for label in [
                "Sidebar _width",
                "Icon _size",
                "_Grid spacing",
                "Filename _lines",
            ] {
                let translated = tr(label);
                assert_ne!(translated, label);
                assert_eq!(translated.matches('_').count(), 1);
            }
        });
    }
}

#[test]
fn saved_layout_requires_every_tool_exactly_once() {
    let settings = Settings {
        hidden: 1 << SEARCH | 1 << FIRST_PLACE,
        width: 2,
        order: [5, 0, 3, 1, 2, 6, 4],
    };
    assert_eq!(Settings::parse(&settings.encode()), Some(settings));
    for bad in [
        "v1 0 0 1123456",
        "v1 0 0 0123457",
        "v1 0 3 0123456",
        "v1 0 0 12345",
        "v2 0 0 0123456",
        "v1 ffffffff 0 0123456",
    ] {
        assert!(Settings::parse(bad).is_none());
    }
}
