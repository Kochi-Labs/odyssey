//! One small, versioned preference per installation. CSS classes affect
//! existing and newly bound rows alike, with no per-file settings lookups.
use super::{config, enqueue, read_setting, write_setting};
use crate::{
    folder_style,
    i18n::{mark, tr},
    style::{self, Palette, Scheme},
};
use gtk::{gio, glib, prelude::*};

mod editor;

// Bit positions are persisted. v1/v2 use four bits and v3 uses six.
const OPTIONS: [(&str, &str); 8] = [
    ("od-large", mark("Larger file names and details")),
    ("od-roomy", mark("Extra space between rows")),
    ("od-lines", mark("Dividers between rows")),
    (
        "od-contrast",
        mark("Stronger contrast and selection outlines"),
    ),
    ("od-plain-rows", mark("Use plain rows instead of stripes")),
    (
        "od-tint-sidebar",
        mark("Tint the sidebar with the accent color"),
    ),
    ("od-bold", mark("Bold file names")),
    ("od-limit-motion", mark("Reduce interface transitions")),
];

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Appearance {
    flags: u8,
    scheme: Scheme,
    palette: Palette,
    folder: u8,
}
impl Appearance {
    fn parse(source: &str) -> Option<Self> {
        let mut parts = source.split_whitespace();
        let version = parts.next()?;
        let flags = parts.next()?.parse::<u8>().ok()?;
        let scheme = match (version, parts.next()) {
            ("v1", None) => Scheme::System,
            ("v3" | "v4", Some("system")) => Scheme::System,
            ("v2" | "v3" | "v4", Some("light")) => Scheme::Light,
            ("v2" | "v3" | "v4", Some("dark")) => Scheme::Dark,
            ("v3" | "v4", Some("burgundy")) => Scheme::Burgundy,
            _ => return None,
        };
        let mut settings = Self {
            flags,
            scheme,
            ..Self::default()
        };
        if matches!(version, "v3" | "v4") {
            let mut index = |count: usize| {
                let value: u8 = parts.next()?.parse().ok()?;
                (usize::from(value) < count).then_some(value)
            };
            settings.palette.accent = index(style::ACCENTS.len())?;
            settings.palette.background = index(style::BACKGROUNDS.len())?;
            settings.folder = index(folder_style::COLORS.len())?;
        }
        let bits = match version {
            "v4" => OPTIONS.len(),
            "v3" => 6,
            _ => 4,
        };
        (u16::from(flags) < 1u16 << bits && parts.next().is_none()).then_some(settings)
    }

    fn encode(self) -> String {
        // Preserve the old format whenever its fields are sufficient.
        let scheme = match self.scheme {
            Scheme::System => "system",
            Scheme::Light => "light",
            Scheme::Dark => "dark",
            Scheme::Burgundy => "burgundy",
        };
        if self.flags < 16 && self.palette == Palette::default() && self.folder == 0 {
            match self.scheme {
                Scheme::System => return format!("v1 {}", self.flags),
                Scheme::Light | Scheme::Dark => return format!("v2 {} {scheme}", self.flags),
                Scheme::Burgundy => (),
            }
        }
        let version = if self.flags >= 64 { "v4" } else { "v3" };
        format!(
            "{version} {} {} {} {} {}",
            self.flags, scheme, self.palette.accent, self.palette.background, self.folder
        )
    }

    fn apply(self, window: &gtk::ApplicationWindow) {
        style::set_palette(self.scheme, self.palette);
        folder_style::set_default_color(self.folder);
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
            palette: style::palette(),
            folder: folder_style::default_color(),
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
    if window.has_css_class("od-limit-motion") || prefers("gtk-interface-reduced-motion", "reduce")
    {
        window.add_css_class("od-reduce-motion");
    } else {
        window.remove_css_class("od-reduce-motion");
    }
    let (_, desktop) = style::desktop_scheme(&settings, Scheme::System);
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
        .title(tr("Appearance"))
        .transient_for(window)
        .modal(true)
        .destroy_with_parent(true)
        .default_width(504)
        .build();
    dialog.add_button(&tr("Reset"), gtk::ResponseType::Other(1));
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    dialog
        .add_button(&tr("Apply"), gtk::ResponseType::Accept)
        .add_css_class("suggested-action");
    let area = dialog.content_area();
    let editor = editor::Editor::build(&area, window.height());
    // The first editor can be opened before restoration has completed.
    dialog.set_sensitive(false);
    let weak = dialog.downgrade();
    let initial = editor.clone();
    let source = window.downgrade();
    enqueue(async move {
        if let (Some(dialog), Some(window)) = (weak.upgrade(), source.upgrade()) {
            initial.restore(Appearance::current(&window));
            dialog.set_sensitive(true);
            initial.scheme.grab_focus();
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
                editor.restore(Appearance::default());
                return;
            }
            gtk::ResponseType::Accept if dialog.is_sensitive() => (),
            _ => {
                dialog.close();
                return;
            }
        }
        let settings = editor.settings();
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
                error.set_label(&tr(
                    "Could not save the appearance. Check your configuration folder and try again.",
                ));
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
                ..Appearance::default()
            })
        );
        for scheme in [
            Scheme::System,
            Scheme::Light,
            Scheme::Dark,
            Scheme::Burgundy,
        ] {
            let settings = Appearance {
                flags,
                scheme,
                ..Appearance::default()
            };
            assert_eq!(Appearance::parse(&settings.encode()), Some(settings));
        }
    }
    for invalid in [
        "",
        "v2 1",
        "v2 1 other",
        "v2 1 burgundy",
        "v2 1 dark extra",
        "v2 16 dark",
        "v1 16",
        "v1 -1",
        "v1 3 extra",
        "v3 64 system 0 0 0",
        "v4 256 light 0 0 0",
        "v4 64 system 10 0 0",
        "v4 128 system 0 0 0 extra",
        "v3 0 night 0 0 0",
        "v3 0 system 10 0 0",
        "v3 0 light 0 7 0",
        "v3 0 dark 0 0 10",
        "v3 0 dark 0 0",
        "v3 0 dark 0 0 0 extra",
    ] {
        assert_eq!(Appearance::parse(invalid), None);
    }
}

#[test]
fn palette_and_new_flags_round_trip_independently() {
    for flags in 0..=u8::MAX {
        let value = Appearance {
            flags,
            ..Appearance::default()
        };
        assert_eq!(Appearance::parse(&value.encode()), Some(value));
    }
    let burgundy = Appearance::parse("v4 224 burgundy 9 6 9").unwrap();
    assert_eq!(burgundy.encode(), "v4 224 burgundy 9 6 9");
    assert_eq!(style::ACCENTS.len(), folder_style::COLORS.len());
    for (index, _) in style::ACCENTS.iter().enumerate() {
        for (background, _) in style::BACKGROUNDS.iter().enumerate() {
            let settings = Appearance {
                flags: 63,
                scheme: Scheme::Light,
                palette: Palette {
                    accent: index as u8,
                    background: background as u8,
                },
                folder: (style::ACCENTS.len() - index - 1) as u8,
            };
            let encoded = settings.encode();
            assert!(encoded.len() + 1 < 64);
            assert_eq!(Appearance::parse(&encoded), Some(settings));
        }
    }
}

#[test]
#[ignore = "requires a GTK display and private D-Bus session"]
fn presets_only_change_saved_colors_after_apply() {
    use crate::tests::{find, in_private_trash_session, wait_for};
    in_private_trash_session(
        "files::view::preferences::appearance::presets_only_change_saved_colors_after_apply",
        |home| {
            gtk::init().unwrap();
            let app = gtk::Application::builder()
                .application_id("io.github.kochi_labs.Odyssey.PresetTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(gio::Cancellable::NONE).unwrap();
            let open_window = || {
                let dir = crate::Directory::for_folder(&gio::File::for_path(home));
                crate::show_browser(&app, dir, &Default::default());
                let window = app
                    .active_window()
                    .unwrap()
                    .downcast::<gtk::ApplicationWindow>()
                    .unwrap();
                wait_for(|| window.is_mapped() && window.has_css_class("od-loaded"));
                window
            };
            let first = open_window();
            let open_editor = || {
                show(&first);
                let dialog = gtk::Window::list_toplevels()
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk::Dialog>().ok())
                    .find(|d| d.title().as_deref() == Some("Appearance") && d.is_visible())
                    .unwrap();
                wait_for(|| dialog.is_sensitive());
                dialog
            };
            let path = config().join("appearance");
            let scheme = |dialog: &gtk::Dialog| {
                find(dialog.upcast_ref(), &|picker: &gtk::DropDown| {
                    picker
                        .selected_item()
                        .and_downcast::<gtk::StringObject>()
                        .is_some_and(|v| v.string() == "System")
                })
                .unwrap()
            };
            for response in [gtk::ResponseType::Cancel, gtk::ResponseType::Accept] {
                let editor = open_editor();
                let preset = find(editor.upcast_ref(), &|label: &gtk::Label| {
                    label.label() == "Lagoon"
                })
                .unwrap();
                preset
                    .ancestor(gtk::Button::static_type())
                    .and_downcast::<gtk::Button>()
                    .unwrap()
                    .emit_clicked();
                let toggle = find(editor.upcast_ref(), &|check: &gtk::CheckButton| {
                    check.label().is_some_and(|s| s.starts_with("Tint"))
                })
                .unwrap();
                toggle.set_active(true);
                // Scheme changes should preserve the custom Lagoon colors.
                let picker = scheme(&editor);
                picker.set_selected(3);
                picker.set_selected(0);
                let sample = find(editor.upcast_ref(), &|l: &gtk::Label| {
                    l.has_css_class("od-preview-name")
                })
                .unwrap();
                let weight = || sample.pango_context().font_description().unwrap().weight();
                assert_ne!(weight(), gtk::pango::Weight::Bold);
                for name in ["Bold file names", "Reduce interface transitions"] {
                    find(editor.upcast_ref(), &|c: &gtk::CheckButton| {
                        c.label().as_deref() == Some(name)
                    })
                    .unwrap()
                    .set_active(true);
                }
                wait_for(|| weight() == gtk::pango::Weight::Bold);
                assert_eq!(Appearance::current(&first), Appearance::default());
                assert!(!path.exists());
                editor.response(response);
                wait_for(|| !editor.is_visible());
            }
            let saved = read_setting(&path).unwrap();
            assert_eq!(saved.trim(), "v4 224 system 1 3 1");
            let second = open_window();
            for window in [&first, &second] {
                assert_eq!(Appearance::current(window).encode(), saved.trim());
                assert!(window.has_css_class("od-reduce-motion"));
                assert!(window.has_css_class("od-bold"));
            }
            let theme = open_editor();
            theme.response(gtk::ResponseType::Other(1));
            scheme(&theme).set_selected(3);
            assert_eq!(Appearance::current(&second).encode(), saved.trim());
            theme.response(gtk::ResponseType::Accept);
            wait_for(|| !theme.is_visible());
            let saved = read_setting(&path).unwrap();
            assert_eq!(saved.trim(), "v3 0 burgundy 9 0 9");
            for window in [&first, &second] {
                assert_eq!(Appearance::current(window).encode(), saved.trim());
            }
            let reset = open_editor();
            reset.response(gtk::ResponseType::Other(1));
            reset.response(gtk::ResponseType::Accept);
            wait_for(|| !reset.is_visible());
            assert_eq!(Appearance::current(&second), Appearance::default());
            assert_eq!(read_setting(&path).unwrap().trim(), "v1 0");
            second.close();
            first.close();
        },
    );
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
