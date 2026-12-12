//! Display changes update only GTK's bounded set of recycled rows.
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use gtk::{gio, glib, prelude::*};

use super::{Columns, GUTTER, column_headings};
use crate::{Directory, context_menu::FileMenu};

const ICON_SIZES: [i32; 7] = [12, 16, 20, 24, 32, 48, 64];
const MIN: i8 = -1;
const MAX: i8 = 4;

#[derive(Clone, Copy, Default)]
pub(super) struct Layout {
    pub compact: bool,
    zoom: i8,
}

impl Layout {
    pub fn icon_size(self) -> i32 {
        let normal = if self.compact { 1 } else { 2 };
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
    name: gtk::Label,
    layout: Cell<Layout>,
    rows: RefCell<Vec<Weak<Columns>>>,
    pub menu: gio::Menu,
}

impl View {
    pub fn new(directory: &Directory) -> Rc<Self> {
        let (headings, name) = column_headings(directory);
        let menu = gio::Menu::new();
        let modes = gio::Menu::new();
        modes.append(Some("Details"), Some("win.view::details"));
        modes.append(Some("Compact"), Some("win.view::compact"));
        menu.append_section(None, &modes);
        let view = Rc::new(Self {
            headings,
            name,
            layout: Cell::default(),
            rows: RefCell::default(),
            menu,
        });
        view.apply(Layout::default());
        view
    }

    pub(super) fn track(&self, columns: &Rc<Columns>) {
        columns.apply_layout(self.layout.get());
        let mut rows = self.rows.borrow_mut();
        if rows.len() == rows.capacity() {
            rows.retain(|weak| weak.strong_count() > 0);
        }
        rows.push(Rc::downgrade(columns));
    }

    fn apply(&self, layout: Layout) {
        self.layout.set(layout);
        self.headings.set_visible(!layout.compact);
        self.name.set_margin_start(layout.icon_size() + GUTTER);
        for row in self.rows.borrow().iter().filter_map(Weak::upgrade) {
            row.apply_layout(layout);
        }
    }

    pub fn install(
        self: &Rc<Self>,
        app: &gtk::Application,
        actions: &impl IsA<gio::ActionMap>,
        controls: &gtk::Box,
        list: &gtk::ListView,
        rows: &Rc<FileMenu>,
    ) {
        let mode = gio::SimpleAction::new_stateful(
            "view",
            Some(glib::VariantTy::STRING),
            &"details".to_variant(),
        );
        let zoom = gio::Menu::new();
        let smaller = gio::SimpleAction::new("zoom-out", None);
        let larger = gio::SimpleAction::new("zoom-in", None);
        let reset = gio::SimpleAction::new("zoom-reset", None);
        let change = glib::clone!(
            #[strong(rename_to = view)]
            self,
            #[weak]
            list,
            #[strong]
            rows,
            #[weak]
            smaller,
            #[weak]
            larger,
            move |layout: Layout| {
                let focused = rows.focused_position(&list).or_else(|| {
                    let selected = list.model()?.selection();
                    (!selected.is_empty()).then(|| selected.minimum())
                });
                view.apply(layout);
                smaller.set_enabled(layout.zoom > MIN);
                larger.set_enabled(layout.zoom < MAX);
                if let Some(pos) = focused {
                    keep_visible(&list, pos);
                }
            }
        );
        mode.connect_activate(glib::clone!(
            #[strong]
            change,
            #[strong(rename_to = view)]
            self,
            move |action, value| {
                let Some(value) = value else { return };
                let compact = match value.str() {
                    Some("compact") => true,
                    Some("details") => false,
                    _ => return,
                };
                change(Layout {
                    compact,
                    ..view.layout.get()
                });
                action.set_state(value);
            }
        ));
        actions.add_action(&mode);
        for (action, label, step, shortcuts) in [
            (
                &larger,
                "Zoom In",
                1,
                &["<Control>plus", "<Control>equal", "<Control>KP_Add"][..],
            ),
            (
                &smaller,
                "Zoom Out",
                -1,
                &["<Control>minus", "<Control>KP_Subtract"][..],
            ),
            (
                &reset,
                "Reset Zoom",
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
            zoom.append(Some(label), Some(&name));
            app.set_accels_for_action(&name, shortcuts);
        }
        self.menu.append_section(None, &zoom);
        let button = gtk::MenuButton::builder()
            .label("View")
            .menu_model(&self.menu)
            .build();
        controls.append(&button);

        // Avoid reacting to ordinary scrolling and to row height estimates.
        let size = Cell::new(0.);
        list.vadjustment()
            .expect("file scroller")
            .connect_changed(glib::clone!(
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
    let model = directory.selection_model();
    let selected = model.selection();
    let list = gtk::ListView::new(Some(model.clone()), None::<gtk::SignalListItemFactory>);
    let view = View::new(directory);
    let factory = super::entry_rows(&view);
    let rows = crate::context_menu::install(
        &list,
        &factory,
        directory,
        &gtk::ToggleButton::new(),
        &crate::jobs::Jobs::default(),
    );
    list.set_factory(Some(&factory));
    let scroll = gtk::ScrolledWindow::builder()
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
        .default_width(440)
        .default_height(380)
        .child(&content)
        .build();
    view.install(app, &window, &controls, &list, &rows);
    let css = gtk::CssProvider::new();
    css.load_from_data(".large-test-name .odyssey-file-name { font-size: 24px; }");
    list.add_css_class("large-test-name");
    let display = gtk::prelude::WidgetExt::display(&window);
    gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_USER);
    window.present();
    let adjustment = scroll.vadjustment();
    wait_for(|| adjustment.page_size() > 0. && adjustment.upper() > 100_000.);
    let last = || {
        view.rows
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|row| row.row.is_mapped() && row.name.text().starts_with("file-99999"))
    };
    let visible = || {
        last().is_some_and(|row| {
            row.row.compute_bounds(&list).is_some_and(|bounds| {
                bounds.y() >= 0. && bounds.y() + bounds.height() <= list.height() as f32
            })
        })
    };
    adjustment.set_value(adjustment.upper() - adjustment.page_size());
    wait_for(visible);
    rows.focus_position(&list, 99_999);
    wait_for(|| rows.focused_position(&list) == Some(99_999));
    assert!(last().unwrap().name.layout().is_ellipsized());
    assert!(
        app.actions_for_accel("<Control>0")
            .iter()
            .any(|a| a == "win.zoom-reset")
    );
    list.activate_action("win.view", Some(&"compact".to_variant()))
        .unwrap();
    wait_for(|| visible() && !view.headings.is_visible() && last().unwrap().icon.width() == 16);
    assert!(!last().unwrap().size.is_visible());
    let width = list.width();
    window.set_default_size(310, 180);
    wait_for(|| list.width() < width && visible());
    assert!(last().unwrap().name.height() >= 24);
    for _ in 0..4 {
        list.activate_action("win.zoom-in", None).unwrap();
    }
    wait_for(|| visible() && last().unwrap().icon.width() == 48);
    list.activate_action("win.zoom-reset", None).unwrap();
    wait_for(|| visible() && last().unwrap().icon.width() == 16);
    list.activate_action("win.view", Some(&"details".to_variant()))
        .unwrap();
    wait_for(|| visible() && view.headings.is_visible() && last().unwrap().icon.width() == 20);
    assert_eq!(rows.focused_position(&list), Some(99_999));
    assert!(selected.equals(&model.selection()));
    assert_eq!(model.n_items(), 100_000);
    gtk::style_context_remove_provider_for_display(&display, &css);
    window.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_is_bounded_and_reset_tracks_density() {
        for compact in [false, true] {
            let initial = Layout { compact, zoom: 0 };
            let large = (0..10).fold(initial, |s, _| s.zoom_by(1));
            let small = (0..10).fold(initial, |s, _| s.zoom_by(-1));
            assert_eq!(large.zoom, MAX);
            assert_eq!(small.zoom, MIN);
            assert!(small.icon_size() < initial.icon_size());
            assert!(large.icon_size() > initial.icon_size());
            assert_eq!(large.zoom_by(0).icon_size(), initial.icon_size());
        }
    }
}
