//! One small, versioned preference per installation. CSS classes affect
//! existing and newly bound rows alike, with no per-file settings lookups.
use super::{config, enqueue, read_setting, write_setting};
use crate::style::{self, Scheme};
use gtk::{gio, glib, prelude::*};

const OPTIONS: [(&str, &str); 4] = [
    ("od-large", "Larger file names and details"),
    ("od-roomy", "Extra space between rows"),
    ("od-lines", "Dividers between rows"),
    ("od-contrast", "Stronger contrast and selection outlines"),
];

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Appearance {
    flags: u8,
    scheme: Scheme,
}
impl Appearance {
    fn parse(source: &str) -> Option<Self> {
        let mut parts = source.split_whitespace();
        let version = parts.next()?;
        let flags = parts.next()?.parse::<u8>().ok()?;
        let scheme = match (version, parts.next()) {
            ("v1", None) => Scheme::System,
            ("v2", Some("light")) => Scheme::Light,
            ("v2", Some("dark")) => Scheme::Dark,
            _ => return None,
        };
        (flags < 1 << OPTIONS.len() && parts.next().is_none()).then_some(Self { flags, scheme })
    }

    fn encode(self) -> String {
        // Preserve compatibility with earlier versions when following the desktop.
        match self.scheme {
            Scheme::System => format!("v1 {}", self.flags),
            Scheme::Light => format!("v2 {} light", self.flags),
            Scheme::Dark => format!("v2 {} dark", self.flags),
        }
    }

    fn apply(self, window: &gtk::ApplicationWindow) {
        style::set_scheme(self.scheme);
        for (i, (class, _)) in OPTIONS.iter().enumerate() {
            if self.flags & (1 << i) != 0 {
                window.add_css_class(class);
            } else {
                window.remove_css_class(class);
            }
        }
        update_desktop_style(window);
    }
    fn current(window: &gtk::ApplicationWindow) -> Self {
        Self {
            scheme: style::scheme(),
            flags: OPTIONS
                .iter()
                .enumerate()
                .fold(0, |flags, (i, (class, _))| {
                    flags | (u8::from(window.has_css_class(class)) << i)
                }),
        }
    }
}

fn update_desktop_style(window: &gtk::ApplicationWindow) {
    let settings = window.settings();
    // GTK 4.20 added the contrast enum and 4.22 added reduced motion.
    // Look up both at runtime so older GTK installations still work.
    let prefers = |property: &str, nick: &str| {
        settings.has_property(property)
            && glib::EnumValue::from_value(&settings.property_value(property))
                .is_some_and(|(_, value)| value.nick() == nick)
    };
    if prefers("gtk-interface-reduced-motion", "reduce") {
        window.add_css_class("od-reduce-motion");
    } else {
        window.remove_css_class("od-reduce-motion");
    }
    let desktop = matches!(
        settings.gtk_theme_name().as_deref(),
        Some("HighContrast" | "HighContrastInverse")
    ) || prefers("gtk-interface-contrast", "more");
    // Keep the effective style separate from the flag saved by Appearance.
    if desktop || window.has_css_class("od-contrast") {
        window.add_css_class("od-strong");
    } else {
        window.remove_css_class("od-strong");
    }
}

pub(crate) fn install(app: &gtk::Application, window: &gtk::ApplicationWindow) {
    update_desktop_style(window);
    let settings = window.settings();
    for property in [
        "gtk-theme-name",
        "gtk-interface-contrast",
        "gtk-interface-reduced-motion",
    ] {
        if settings.has_property(property) {
            settings.connect_closure(
                &format!("notify::{property}"),
                false,
                glib::closure_local!(
                    #[watch]
                    window,
                    move |_: gtk::Settings, _: glib::ParamSpec| update_desktop_style(window)
                ),
            );
        }
    }
    let action = gio::SimpleAction::new("appearance", None);
    action.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| show(&window)
    ));
    app.set_accels_for_action("win.appearance", &["<Control>comma"]);
    window.add_action(&action);
    // Subsequent windows inherit the in-process setting. Queue a new window
    // behind any in-flight save so it cannot restore an old preference.
    let window = window.downgrade();
    enqueue(async move {
        let Some(target) = window.upgrade() else {
            return;
        };
        let other = target.application().and_then(|app| {
            app.windows()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::ApplicationWindow>().ok())
                .find(|w| w != &target && w.has_css_class("od-loaded"))
        });
        let settings = if let Some(other) = other {
            Appearance::current(&other)
        } else {
            gio::spawn_blocking(|| {
                read_setting(&config().join("appearance"))
                    .as_deref()
                    .and_then(Appearance::parse)
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
        };
        if settings != Appearance::default() {
            settings.apply(&target);
        }
        target.add_css_class("od-loaded");
    });
}

fn show(window: &gtk::ApplicationWindow) {
    let Some(app) = window.application() else {
        return;
    };
    let dialog = gtk::Dialog::builder()
        .title("Appearance")
        .transient_for(window)
        .modal(true)
        .destroy_with_parent(true)
        .default_width(420)
        .build();
    dialog.add_button("Reset", gtk::ResponseType::Other(1));
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Apply", gtk::ResponseType::Accept);
    let area = dialog.content_area();
    area.set_spacing(10);
    area.set_margin_top(16);
    area.set_margin_bottom(16);
    area.set_margin_start(16);
    area.set_margin_end(16);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    let scheme = gtk::DropDown::from_strings(&["System", "Light", "Dark"]);
    let label = gtk::Label::with_mnemonic("_Color scheme");
    label.set_mnemonic_widget(Some(&scheme));
    label.set_xalign(0.);
    label.set_hexpand(true);
    row.append(&label);
    row.append(&scheme);
    area.append(&row);
    area.append(
        &gtk::Label::builder()
            .label("File lists")
            .xalign(0.)
            .css_classes(["heading"])
            .build(),
    );
    let buttons = OPTIONS.map(|(_, title)| {
        let b = gtk::CheckButton::with_label(title);
        area.append(&b);
        b
    });
    // Apply the loaded flags only after startup restoration has completed.
    dialog.set_sensitive(false);
    let weak = dialog.downgrade();
    let checks = buttons.clone();
    let picker = scheme.clone();
    let source = window.downgrade();
    enqueue(async move {
        if let (Some(dialog), Some(window)) = (weak.upgrade(), source.upgrade()) {
            let settings = Appearance::current(&window);
            picker.set_selected(match settings.scheme {
                Scheme::System => 0,
                Scheme::Light => 1,
                Scheme::Dark => 2,
            });
            for (i, b) in checks.iter().enumerate() {
                b.set_active(settings.flags & (1 << i) != 0);
            }
            dialog.set_sensitive(true);
            picker.grab_focus();
        }
    });
    let error = gtk::Label::builder()
        .wrap(true)
        .visible(false)
        .css_classes(["error"])
        .build();
    area.append(&error);
    let app = app.downgrade();
    dialog.connect_response(move |dialog, response| {
        match response {
            gtk::ResponseType::Other(1) => {
                scheme.set_selected(0);
                for b in &buttons {
                    b.set_active(false);
                }
                return;
            }
            gtk::ResponseType::Accept if dialog.is_sensitive() => (),
            _ => {
                dialog.close();
                return;
            }
        }
        let settings = Appearance {
            flags: buttons
                .iter()
                .enumerate()
                .fold(0, |flags, (i, b)| flags | (u8::from(b.is_active()) << i)),
            scheme: match scheme.selected() {
                1 => Scheme::Light,
                2 => Scheme::Dark,
                _ => Scheme::System,
            },
        };
        dialog.set_sensitive(false);
        let Some(app) = app.upgrade() else { return };
        let hold = app.hold();
        let dialog = dialog.downgrade();
        let error = error.downgrade();
        enqueue(async move {
            let _hold = hold;
            let result = gio::spawn_blocking(move || {
                write_setting(&config().join("appearance"), &settings.encode())
            })
            .await;
            if matches!(result, Ok(Ok(()))) {
                for window in app
                    .windows()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::ApplicationWindow>().ok())
                {
                    settings.apply(&window);
                }
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            } else if let (Some(dialog), Some(error)) = (dialog.upgrade(), error.upgrade()) {
                error.set_label(
                    "Could not save the appearance. Check your configuration folder and try again.",
                );
                error.set_visible(true);
                dialog.set_sensitive(true);
            }
        });
    });
    dialog.present();
}

#[test]
fn invalid_and_future_appearance_settings_fall_back() {
    for flags in 0..16 {
        assert_eq!(
            Appearance::parse(&format!("v1 {flags}\n")),
            Some(Appearance {
                flags,
                scheme: Scheme::System
            })
        );
        for scheme in [Scheme::System, Scheme::Light, Scheme::Dark] {
            let settings = Appearance { flags, scheme };
            assert_eq!(Appearance::parse(&settings.encode()), Some(settings));
        }
    }
    for invalid in [
        "",
        "v2 1",
        "v2 1 other",
        "v2 1 dark extra",
        "v1 16",
        "v1 -1",
        "v1 3 extra",
    ] {
        assert_eq!(Appearance::parse(invalid), None);
    }
}

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn desktop_contrast_follows_live_settings_without_changing_the_manual_choice() {
    use crate::tests::{find, in_private_trash_session, wait_for};

    in_private_trash_session(
        "files::view::preferences::appearance::desktop_contrast_follows_live_settings_without_changing_the_manual_choice",
        |home| {
            gtk::init().unwrap();
            let settings = gtk::Settings::default().unwrap();
            settings.set_gtk_theme_name(Some("Default"));
            let contrast = settings
                .find_property("gtk-interface-contrast")
                .and_then(|p| glib::EnumClass::with_type(p.value_type()));
            let set_contrast = |nick| {
                if let Some(values) = &contrast {
                    settings.set_property_from_value(
                        "gtk-interface-contrast",
                        &values.to_value_by_nick(nick).unwrap(),
                    );
                }
            };
            set_contrast("no-preference");
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.AppearanceTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let dir = crate::Directory::for_folder(&gio::File::for_path(home));
            crate::show_browser(&app, dir, &Default::default());
            let window = app.active_window().unwrap();
            let root = window.upcast_ref::<gtk::Widget>();
            wait_for(|| window.is_mapped() && window.has_css_class("od-loaded"));
            let label = find(root, &|l: &gtk::Label| {
                l.has_css_class("odyssey-section-label")
            })
            .unwrap();
            let strong = || label.style_context().color() == window.style_context().color();
            assert!(!strong());
            settings.set_gtk_theme_name(Some("HighContrast"));
            wait_for(strong);
            settings.set_gtk_theme_name(Some("Default"));
            wait_for(|| !strong());
            if contrast.is_some() {
                if let Some(motion) = settings
                    .find_property("gtk-interface-reduced-motion")
                    .and_then(|p| glib::EnumClass::with_type(p.value_type()))
                {
                    for (preference, reduced) in [("reduce", true), ("no-preference", false)] {
                        settings.set_property_from_value(
                            "gtk-interface-reduced-motion",
                            &motion.to_value_by_nick(preference).unwrap(),
                        );
                        assert_eq!(window.has_css_class("od-reduce-motion"), reduced);
                    }
                }
                set_contrast("more");
                wait_for(strong);
            } else {
                settings.set_gtk_theme_name(Some("HighContrastInverse"));
                wait_for(strong);
            }

            root.activate_action("win.appearance", None).unwrap();
            let dialog = gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                .find(|d| d.title().as_deref() == Some("Appearance"))
                .unwrap();
            wait_for(|| dialog.is_sensitive());
            let check = find(dialog.upcast_ref(), &|b: &gtk::CheckButton| {
                b.label().is_some_and(|s| s.contains("contrast"))
            })
            .unwrap();
            assert!(!check.is_active());
            check.set_active(true);
            dialog.response(gtk::ResponseType::Accept);
            wait_for(|| !dialog.is_visible());
            set_contrast("no-preference");
            settings.set_gtk_theme_name(Some("Default"));
            assert!(strong());
            window.close();
        },
    );
}
