use super::*;
use crate::tests::{find, in_private_trash_session, wait_for};
use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use std::{fs, time::Duration};

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn long_names_fit_the_grid_and_layout_changes_keep_selection() {
    in_private_trash_session(
        "files::view::gallery_tests::long_names_fit_the_grid_and_layout_changes_keep_selection",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.LayoutTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            for index in 0..24 {
                fs::write(
                    home.join(format!(
                        "Very_Long_Unbroken_Filename_{}_Report_{index:02}.txt",
                        "Project".repeat(6)
                    )),
                    [],
                )
                .unwrap();
            }
            let directory = Directory::for_folder(&gio::File::for_path(home));
            let model = directory.selection_model();
            let _tabs = crate::show_browser(&app, directory, &Default::default());
            let window = app.active_window().unwrap();
            window.set_default_size(1894, 800);
            let root = window.upcast_ref::<gtk::Widget>();
            root.activate_action("win.view", Some(&"icons".to_variant()))
                .unwrap();
            let grid = || find(root, &|g: &gtk::GridView| g.is_mapped() && g.width() > 0);
            wait_for(|| grid().is_some() && model.n_items() == 24);
            let grid = grid().unwrap();
            let name = || {
                find(grid.upcast_ref(), &|l: &gtk::Label| {
                    l.has_css_class("od-grid-name") && l.is_mapped() && l.width() > 0
                })
            };
            wait_for(|| name().is_some());
            let label = name().unwrap();
            assert!(
                label.width() < 160,
                "name was {} px wide in a {} px grid",
                label.width(),
                grid.width()
            );
            assert_eq!(label.lines(), 2);
            assert_eq!(label.tooltip_text().unwrap(), label.text());
            let width = label.width();
            model.select_item(2, true);
            let open = || {
                root.activate_action("win.icon-layout", None).unwrap();
                let dialog = gtk::Window::list_toplevels()
                    .into_iter()
                    .find_map(|w| {
                        w.downcast::<gtk::Dialog>()
                            .ok()
                            .filter(|d| d.title().as_deref() == Some("Icon Layout"))
                    })
                    .unwrap();
                wait_for(|| dialog.is_mapped() && dialog.is_sensitive());
                dialog
            };
            let dialog = open();
            find(dialog.upcast_ref(), &|_: &gtk::Scale| true)
                .unwrap()
                .set_value(48.);
            for first in ["Compact", "1 line"] {
                find(dialog.upcast_ref(), &|d: &gtk::DropDown| {
                    d.model()
                        .unwrap()
                        .item(0)
                        .and_downcast::<gtk::StringObject>()
                        .unwrap()
                        .string()
                        == first
                })
                .unwrap()
                .set_selected(0);
            }
            dialog.response(gtk::ResponseType::Accept);
            wait_for(|| {
                !dialog.is_visible() && name().is_some_and(|l| l.lines() == 1 && l.width() < width)
            });
            assert!(model.is_selected(2));
            let dialog = open();
            let scale = find(dialog.upcast_ref(), &|_: &gtk::Scale| true).unwrap();
            assert_eq!(scale.value(), 48.);
            dialog.response(gtk::ResponseType::Other(1));
            assert_eq!(scale.value(), 72.);
            dialog.response(gtk::ResponseType::Cancel);
            assert_eq!(name().unwrap().lines(), 1);
            window.close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn icons_preview_local_images_by_default_and_respect_opt_out() {
    in_private_trash_session(
        "files::view::gallery_tests::icons_preview_local_images_by_default_and_respect_opt_out",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.IconsTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, 800, 400).unwrap();
            pixels.fill(0x13dd42ff);
            fs::write(
                home.join("pasted file.png"),
                pixels.save_to_bufferv("png", &[]).unwrap(),
            )
            .unwrap();
            let page = crate::show_browser(
                &app,
                Directory::for_folder(&gio::File::for_path(home)),
                &Default::default(),
            )
            .initial_page();
            let icons = || {
                page.actions
                    .activate_action("view", Some(&"icons".to_variant()))
            };
            icons();
            let texture = || {
                find(page.file_widget(), &|i: &gtk::Image| {
                    i.is_mapped() && i.paintable().is_some_and(|p| p.is::<gtk::gdk::Texture>())
                })
            };
            assert_eq!(
                page.actions.action_state("thumbnails"),
                Some(true.to_variant())
            );
            assert_eq!(
                page.actions.action_state("remote-thumbnails"),
                Some(false.to_variant())
            );
            wait_for(|| texture().is_some());
            let icon = texture().unwrap();
            let preview = icon.paintable().unwrap();
            assert_eq!(preview.intrinsic_width(), 2 * preview.intrinsic_height());
            page.actions.activate_action("thumbnails", None);
            assert!(texture().is_none());
            page.actions
                .activate_action("view", Some(&"details".to_variant()));
            icons();
            assert_eq!(
                page.actions.action_state("thumbnails"),
                Some(false.to_variant())
            );
            assert!(texture().is_none());
            app.active_window().unwrap().close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn gallery_follows_selection_and_releases_images() {
    in_private_trash_session(
        "files::view::gallery_tests::gallery_follows_selection_and_releases_images",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.GalleryTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("Photos");
            fs::create_dir(&folder).unwrap();
            for (name, width) in [("a.png", 800), ("b.png", 400)] {
                let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, width, 300).unwrap();
                pixels.fill(0x00ff00ff);
                fs::write(
                    folder.join(name),
                    pixels.save_to_bufferv("png", &[]).unwrap(),
                )
                .unwrap();
            }
            fs::write(folder.join("c.txt"), "plain text").unwrap();
            let directory = Directory::for_folder(&gio::File::for_path(&folder));
            let model = directory.selection_model();
            crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let window = app
                .active_window()
                .and_downcast::<gtk::ApplicationWindow>()
                .unwrap();
            let widget = window.upcast_ref::<gtk::Widget>();
            let switch = |mode: &str| {
                widget
                    .activate_action("win.view", Some(&mode.to_variant()))
                    .unwrap()
            };
            let preview = || {
                find(widget, &|image: &gtk::Picture| image.is_mapped())
                    .and_then(|image| image.paintable())
            };
            let strip = || find(widget, &|g: &gtk::GridView| g.is_mapped());
            wait_for(|| model.n_items() == 3 && window.is_mapped());
            let details = find(widget, &|v: &gtk::ListView| {
                v.model().is_some_and(|m| m == model)
            })
            .unwrap();
            wait_for(|| details.grab_focus() && details.focus_child().is_some());
            model.select_item(1, true);
            switch("gallery");
            assert_eq!(window.action_state("view"), Some("gallery".to_variant()));
            // If GTK has already mapped the selected tile, a key press can
            // arrive before the next tick or the asynchronous image decode.
            if let Some(grid) = strip()
                && find(grid.upcast_ref(), &|l: &gtk::Label| {
                    l.is_mapped() && l.text() == "b.png"
                })
                .is_some()
            {
                assert!(
                    grid.focus_child().is_some_and(|row| {
                        find(&row, &|l: &gtk::Label| l.text() == "b.png").is_some()
                    }),
                    "mapped gallery row must receive keyboard focus immediately"
                );
            }
            wait_for(|| preview().is_some_and(|p| p.intrinsic_width() == 400));
            let grid = strip().unwrap();
            assert_eq!(grid.orientation(), gtk::Orientation::Horizontal);
            assert_eq!(grid.model().unwrap(), model);
            assert!(
                grid.focus_child().is_some_and(|row| {
                    find(&row, &|l: &gtk::Label| l.text() == "b.png").is_some()
                }),
                "arrow keys must start from the previewed file"
            );
            assert!(
                find(widget, &|image: &gtk::Picture| image
                    .alternative_text()
                    .as_deref()
                    == Some("b.png"))
                .is_some()
            );
            wait_for(|| {
                find(grid.upcast_ref(), &|i: &gtk::Image| {
                    i.is_mapped()
                        && i.paintable().is_some_and(|p| {
                            p.is::<gtk::gdk::Texture>() && p.intrinsic_width() == 128
                        })
                })
                .is_some()
            });
            // A sibling monitor event must preserve zoom and the original texture.
            let first = preview().unwrap().downgrade();
            fs::write(folder.join("d.txt"), "unrelated").unwrap();
            wait_for(|| model.n_items() == 4);
            fs::remove_file(folder.join("d.txt")).unwrap();
            wait_for(|| model.n_items() == 3);
            glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(155)));
            assert!(first.upgrade().is_some() && preview() == first.upgrade());
            for pos in [0, 1, 2, 1, 0] {
                model.select_item(pos, true);
            }
            wait_for(|| {
                preview().is_some_and(|p| p.intrinsic_width() == 800) && first.upgrade().is_none()
            });
            model.select_item(2, true);
            wait_for(|| {
                preview().is_none()
                    && find(widget, &|l: &gtk::Label| {
                        l.is_mapped() && l.text().contains("PNG")
                    })
                    .is_some()
            });
            model.select_item(0, true);
            wait_for(|| preview().is_some_and(|p| p.intrinsic_width() == 800));
            let removed = preview().unwrap().downgrade();
            fs::remove_file(folder.join("a.png")).unwrap();
            wait_for(|| model.n_items() == 2 && removed.upgrade().is_none() && preview().is_none());
            model.select_item(0, true);
            wait_for(|| preview().is_some_and(|p| p.intrinsic_width() == 400));
            let shown = preview().unwrap().downgrade();
            switch("details");
            wait_for(|| strip().is_none() && shown.upgrade().is_none());
            assert!(model.is_selected(0));
            assert_eq!(
                directory.file_at(0).unwrap().path().unwrap(),
                folder.join("b.png")
            );
            switch("gallery");
            switch("icons");
            assert_eq!(grid.orientation(), gtk::Orientation::Vertical);
            assert!(model.is_selected(0));
            switch("gallery");
            switch("details");
            glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(150)));
            assert!(preview().is_none() && grid.model().is_none());
            window.close();
        },
    );
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn gallery_keeps_arrow_keys_focus_and_horizontal_history() {
    use gtk::gdk;
    in_private_trash_session(
        "files::view::gallery_tests::gallery_keeps_arrow_keys_focus_and_horizontal_history",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.GalleryNavigation")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let folder = home.join("Sources");
            fs::create_dir(&folder).unwrap();
            for i in 0..50 {
                fs::write(folder.join(format!("{i:02}.txt")), []).unwrap();
            }
            let directory = Directory::for_folder(&gio::File::for_path(&folder));
            let tabs = crate::show_browser(&app, directory.clone(), &crate::jobs::Jobs::default());
            let page = tabs.initial_page();
            let window = app.active_window().unwrap();
            let widget = window.upcast_ref::<gtk::Widget>();
            let activate = |action| widget.activate_action(action, None).unwrap();
            wait_for(|| directory.n_items() == 50 && window.is_mapped());
            widget
                .activate_action("win.view", Some(&"gallery".to_variant()))
                .unwrap();
            let strip = page
                .file_widget()
                .clone()
                .downcast::<gtk::GridView>()
                .unwrap();
            let in_strip = || {
                gtk::prelude::RootExt::focus(&window)
                    .is_some_and(|w| w == strip || w.is_ancestor(&strip))
            };
            let capture = |widget: &gtk::Widget, key: gdk::Key| {
                widget
                    .observe_controllers()
                    .iter::<glib::Object>()
                    .flatten()
                    .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
                    .filter(|controller| {
                        controller.propagation_phase() == gtk::PropagationPhase::Capture
                    })
                    .any(|controller| {
                        controller.emit_by_name::<bool>(
                            "key-pressed",
                            &[&key, &0u32, &gdk::ModifierType::empty()],
                        )
                    })
            };
            activate("win.column-view");
            wait_for(|| strip.is_mapped() && in_strip());
            for arrow in [gdk::Key::Right, gdk::Key::Left] {
                assert!(
                    !capture(page.pane.upcast_ref(), arrow),
                    "column captured {arrow:?}"
                );
            }
            activate("win.column-view");
            activate("win.filter");
            let filter = find(widget, &|e: &gtk::SearchEntry| e.is_mapped()).unwrap();
            filter.emit_stop_search();
            assert!(in_strip(), "Escape in the filter must focus the filmstrip");
            activate("win.location");
            let address = find(widget, &|e: &gtk::Entry| e.is_mapped()).unwrap();
            assert!(capture(address.upcast_ref(), gdk::Key::Escape));
            assert!(in_strip(), "Escape in the address must focus the filmstrip");

            // Return to a partially visible thumbnail with no selection to
            // rely on. A vertical anchor would choose the beginning instead.
            let scroll = strip.hadjustment().unwrap();
            wait_for(|| scroll.upper() > 4000. && scroll.page_size() > 0.);
            scroll.set_value(2250.);
            glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(100)));
            let offset = scroll.value();
            assert!(offset > 2100.);
            directory.open(&gio::File::for_path(home));
            wait_for(|| directory.is_ready() && directory.n_items() != 50 && scroll.value() < 1.);
            activate("win.back");
            wait_for(|| directory.n_items() == 50 && (offset - scroll.value()).abs() < 2.);
            window.close();
        },
    );
}
