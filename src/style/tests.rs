use crate::tests::{find, in_private_trash_session, wait_for};
use gtk::{gio, prelude::*};

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn menus_and_dialogs_share_the_file_view_palette() {
    in_private_trash_session(
        "style::tests::menus_and_dialogs_share_the_file_view_palette",
        |_| {
            gtk::init().unwrap();
            let settings = gtk::Settings::default().unwrap();
            settings.set_gtk_theme_name(Some("Default"));
            settings.set_gtk_enable_animations(false);
            settings.set_gtk_application_prefer_dark_theme(true);
            // A user stylesheet can request light menus even on a dark desktop.
            let user = gtk::CssProvider::new();
            user.load_from_data(
                "@define-color theme_base_color white;
                 @define-color secondary_sidebar_bg_color white;
                 popover contents { background: @secondary_sidebar_bg_color; }
                 modelbutton *, list row:selected label { color: black; }",
            );
            gtk::style_context_add_provider_for_display(
                &gtk::gdk::Display::default().unwrap(),
                &user,
                gtk::STYLE_PROVIDER_PRIORITY_USER,
            );
            super::install();
            let window = gtk::Window::builder()
                .css_classes(["odyssey-window"])
                .build();
            let menu = gio::Menu::new();
            menu.append(Some("Open"), None);
            let popup = gtk::PopoverMenu::from_model(Some(&menu));
            window.set_child(Some(&gtk::MenuButton::builder().popover(&popup).build()));
            let item = find(popup.upcast_ref(), &|l: &gtk::Label| l.label() == "Open").unwrap();
            let dialog = gtk::Dialog::builder().transient_for(&window).build();
            let picker = gtk::ListBox::new();
            picker.add_css_class("od-picker");
            dialog.content_area().append(&picker);
            let result = gtk::Label::new(Some("Open in Terminal"));
            picker.append(&result);
            picker.select_row(picker.row_at_index(0).as_ref());
            for (scheme, dark) in [
                (super::Scheme::System, true),
                (super::Scheme::Light, false),
                (super::Scheme::Burgundy, true),
                (super::Scheme::Dark, true),
            ] {
                super::set_palette(scheme, super::Palette::default());
                let context = window.style_context();
                let surface = context.lookup_color("od_surface").unwrap();
                let panel = context.lookup_color("secondary_sidebar_bg_color").unwrap();
                assert_eq!(surface.red() < 0.25, dark);
                assert_eq!(panel.red() < 0.25, dark);
                let ink = context.color();
                assert_eq!(ink.red() > 0.75, dark);
                assert_eq!(item.style_context().color(), ink);
                assert_eq!(dialog.style_context().color(), ink);
                assert_eq!(result.style_context().color(), gtk::gdk::RGBA::WHITE);
            }
            let custom = super::Palette {
                accent: 7,
                background: 3,
            };
            let selected = || window.style_context().lookup_color("od_selected").unwrap();
            let default_blue = selected();
            super::set_palette(
                super::Scheme::Burgundy,
                super::Palette {
                    accent: super::BURGUNDY_INDEX,
                    background: 0,
                },
            );
            let color = |hex: &str| gtk::gdk::RGBA::parse(hex).unwrap();
            assert_eq!(selected(), color("#ad1847"));
            let accent = || window.style_context().lookup_color("od_accent").unwrap();
            assert_eq!(accent(), color("#ff92ae"));
            settings.set_gtk_theme_name(Some("HighContrast"));
            assert_eq!(selected(), default_blue);
            settings.set_gtk_theme_name(Some("Default"));
            assert_eq!(selected(), color("#ad1847"));
            super::set_palette(super::Scheme::Dark, custom);
            assert_ne!(selected(), default_blue);
            settings.set_gtk_theme_name(Some("HighContrast"));
            assert_eq!(selected(), default_blue);
            settings.set_gtk_theme_name(Some("Default"));
            assert_ne!(selected(), default_blue);
            dialog.destroy();
            window.destroy();
        },
    );
}

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn high_contrast_selection_uses_the_theme_in_both_file_views() {
    in_private_trash_session(
        "style::tests::high_contrast_selection_uses_the_theme_in_both_file_views",
        |home| {
            gtk::init().unwrap();
            let settings = gtk::Settings::default().unwrap();
            settings.set_gtk_theme_name(Some("HighContrast"));
            settings.set_gtk_enable_animations(false);
            settings.set_gtk_font_name(Some("Sans 10"));
            std::fs::write(home.join("sample.txt"), []).unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.SelectionTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            crate::show_browser(&app, dir.clone(), &Default::default());
            let window = app.active_window().unwrap();
            let root = window.upcast_ref::<gtk::Widget>();
            wait_for(|| dir.is_ready() && window.is_mapped() && window.has_css_class("od-loaded"));
            let selected = window
                .style_context()
                .lookup_color("theme_selected_fg_color")
                .unwrap();
            for view in ["details", "icons"] {
                root.activate_action("win.view", Some(&view.to_variant()))
                    .unwrap();
                let name = || {
                    find(root, &|l: &gtk::Label| {
                        l.is_mapped() && l.label() == "sample.txt"
                    })
                };
                wait_for(|| name().is_some());
                let label = name().unwrap();
                let font_size = || label.pango_context().font_description().unwrap().size();
                let before = font_size();
                settings.set_gtk_font_name(Some("Sans 16"));
                wait_for(|| font_size() > before);
                settings.set_gtk_font_name(Some("Sans 10"));
                wait_for(|| font_size() == before);
                let model = dir.selection_model();
                let unselected = label.style_context().color();
                assert!(model.select_item(0, true));
                wait_for(|| label.style_context().color() == selected);
                let icon = find(root, &|i: &gtk::Image| {
                    i.has_css_class("odyssey-file-icon") && i.is_mapped()
                })
                .unwrap();
                assert_eq!(icon.style_context().color(), selected);
                assert!(model.unselect_all());
                wait_for(|| label.style_context().color() == unselected);
            }
            assert!(!settings.is_gtk_enable_animations());
            window.close();
        },
    );
}
