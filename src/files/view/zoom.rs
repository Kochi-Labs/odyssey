//! The footer, shortcuts and saved folder views share the same pane-local zoom.
use super::{Layout, MAX, MIN, Mode, View};
use gtk::{glib, prelude::*};
use std::rc::Rc;

impl Layout {
    pub(super) fn display_size(self) -> i32 {
        match self.mode {
            Mode::Gallery => [64, 96, 104, 112, 120, 128][(self.zoom - MIN) as usize],
            Mode::Icons => crate::files::grid::current_layout().size + 8 * i32::from(self.zoom),
            Mode::Details | Mode::Compact => self.icon_size(),
        }
    }
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn status_zoom_tracks_pane_and_shortcuts() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    use gtk::gio;
    in_private_trash_session(
        "files::view::zoom::status_zoom_tracks_pane_and_shortcuts",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.ZoomTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            std::fs::write(home.join("sample.txt"), []).unwrap();
            let folder = crate::Directory::for_folder(&gio::File::for_path(home));
            let tabs = crate::show_browser(&app, folder, &Default::default());
            let page = tabs.initial_page();
            let scale = find(page.pane.upcast_ref(), &|s: &gtk::Scale| {
                s.widget_name() == "odyssey-icon-size"
            })
            .unwrap();
            wait_for(|| scale.is_mapped());
            glib::MainContext::default().block_on(View::wait_for_preferences());
            page.actions
                .activate_action("view", Some(&"icons".to_variant()));
            let image = || {
                find(page.pane.upcast_ref(), &|i: &gtk::Image| {
                    i.has_css_class("odyssey-file-icon") && i.is_mapped()
                })
            };
            let normal = page.view.layout.get().display_size();
            wait_for(|| image().is_some_and(|i| i.pixel_size() == normal));
            assert!(scale.grab_focus());
            scale.set_value(2.);
            assert_eq!(page.view.layout.get().display_size(), normal + 16);
            assert_eq!(image().unwrap().pixel_size(), normal + 16);
            assert_eq!(
                scale.root().unwrap().focus().as_ref(),
                Some(scale.upcast_ref::<gtk::Widget>())
            );
            page.actions.activate_action("zoom-reset", None);
            assert_eq!(scale.value(), 0.);
            let button = |name: &str| {
                find(page.pane.upcast_ref(), &|b: &gtk::Button| {
                    b.tooltip_text().as_deref() == Some(name)
                })
                .unwrap()
            };
            button("Smaller icons").emit_clicked();
            assert_eq!(scale.value(), f64::from(MIN));
            assert!(!page.actions.is_action_enabled("zoom-out"));
            scale.set_value(20.);
            assert_eq!(page.view.layout.get().zoom, MAX);
            assert!(!button("Larger icons").is_sensitive());
            page.pane
                .activate_action("app.show-status-bar", None)
                .unwrap();
            assert!(!scale.is_mapped());
            app.active_window().unwrap().close();
        },
    );
}

impl View {
    pub fn zoom_controls(self: &Rc<Self>) -> gtk::Box {
        let controls = gtk::Box::builder()
            .css_classes(["od-zoom"])
            .valign(gtk::Align::Center)
            .margin_end(10)
            .build();
        let scale = gtk::Scale::new(gtk::Orientation::Horizontal, Some(&self.zoom));
        scale.set_widget_name("odyssey-icon-size");
        scale.set_draw_value(false);
        scale.set_round_digits(0);
        scale.set_width_request(96);
        scale.set_tooltip_text(Some("Icon size"));
        self.grid.zoom.set(Some(&scale));
        crate::files::slider_pixels(&scale, self.layout.get().display_size());
        scale.connect_query_tooltip(glib::clone!(
            #[weak(rename_to = view)]
            self,
            #[upgrade_or]
            false,
            move |_, _, _, _, tooltip| {
                let size = view.layout.get().display_size();
                tooltip.set_text(Some(&format!("Icon size · {size} px")));
                true
            }
        ));

        let button = |name, pixels, step: f64, limit: i8| {
            let button: gtk::Button =
                crate::browser_page::tool_button_sized(name, "finder-icons", pixels);
            self.zoom
                .bind_property("value", &button, "sensitive")
                .transform_to(move |_, value: f64| Some(value != f64::from(limit)))
                .sync_create()
                .build();
            button.connect_clicked(glib::clone!(
                #[weak(rename_to = zoom)]
                self.zoom,
                move |_| zoom.set_value(zoom.value() + step)
            ));
            button
        };
        controls.append(&button("Smaller icons", 13, -1., MIN));
        controls.append(&scale);
        controls.append(&button("Larger icons", 18, 1., MAX));
        controls
    }

    pub(super) fn connect_zoom(self: &Rc<Self>, change: impl Fn(Layout, bool) + 'static) {
        self.zoom.connect_value_changed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |zoom| {
                let layout = view.layout.get();
                let zoom = zoom.value().round() as i8;
                // Applying an existing preference or shortcut also updates the
                // adjustment. Only a new slider step needs another layout pass.
                if layout.zoom != zoom {
                    change(Layout { zoom, ..layout }, true);
                }
            }
        ));
    }
}
