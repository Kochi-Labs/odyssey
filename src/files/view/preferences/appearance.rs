//! One small, versioned preference per installation. CSS classes affect
//! existing and newly bound rows alike, with no per-file settings lookups.
use super::{config, enqueue, read_setting, write_setting};
use gtk::{gio, glib, prelude::*};

const OPTIONS: [(&str, &str); 4] = [
    ("od-large", "Larger file names and details"),
    ("od-roomy", "Extra space between rows"),
    ("od-lines", "Dividers between rows"),
    ("od-contrast", "Stronger contrast and selection outlines"),
];

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Appearance(u8);
impl Appearance {
    fn parse(source: &str) -> Option<Self> {
        let flags = source.trim().strip_prefix("v1 ")?.parse::<u8>().ok()?;
        (flags < 1 << OPTIONS.len()).then_some(Self(flags))
    }

    fn apply(self, window: &gtk::ApplicationWindow) {
        for (i, (class, _)) in OPTIONS.iter().enumerate() {
            if self.0 & (1 << i) != 0 {
                window.add_css_class(class);
            } else {
                window.remove_css_class(class);
            }
        }
    }
    fn current(window: &gtk::ApplicationWindow) -> Self {
        Self(
            OPTIONS
                .iter()
                .enumerate()
                .fold(0, |flags, (i, (class, _))| {
                    flags | (u8::from(window.has_css_class(class)) << i)
                }),
        )
    }
}

pub(crate) fn install(app: &gtk::Application, window: &gtk::ApplicationWindow) {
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
    area.append(
        &gtk::Label::builder()
            .label("File lists in this session and future windows")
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
    let source = window.downgrade();
    enqueue(async move {
        if let (Some(dialog), Some(window)) = (weak.upgrade(), source.upgrade()) {
            let flags = Appearance::current(&window);
            for (i, b) in checks.iter().enumerate() {
                b.set_active(flags.0 & (1 << i) != 0);
            }
            dialog.set_sensitive(true);
            checks[0].grab_focus();
        }
    });
    let error = gtk::Label::builder()
        .wrap(true)
        .visible(false)
        .css_classes(["error"])
        .build();
    area.append(&error);
    dialog.connect_response(glib::clone!(#[weak] app,move|dialog,response|{
        match response {
            gtk::ResponseType::Other(1)=>{for b in &buttons{b.set_active(false);}return;}
            gtk::ResponseType::Accept if dialog.is_sensitive()=>(),
            _=>{dialog.close();return;}
        }
        let settings=Appearance(buttons.iter().enumerate().fold(0,|flags,(i,b)|flags|(u8::from(b.is_active())<<i)));
        dialog.set_sensitive(false);
        let hold=app.hold();
        let app=app.clone();
        let dialog=dialog.downgrade();
        let error=error.downgrade();
        enqueue(async move{
            let _hold=hold;
            let result=gio::spawn_blocking(move ||write_setting(&config().join("appearance"),&format!("v1 {}",settings.0))).await;
            if matches!(result,Ok(Ok(()))) {
                for window in app.windows().into_iter().filter_map(|w|w.downcast::<gtk::ApplicationWindow>().ok()){
                    settings.apply(&window);
                }
                if let Some(dialog)=dialog.upgrade(){dialog.close();}
            } else if let (Some(dialog),Some(error))=(dialog.upgrade(),error.upgrade()){
                error.set_label("Could not save the appearance. Check your configuration folder and try again.");
                error.set_visible(true);
                dialog.set_sensitive(true);
            }
        });
    }));
    dialog.present();
}

#[test]
fn invalid_and_future_appearance_settings_fall_back() {
    for flags in 0..16 {
        assert_eq!(
            Appearance::parse(&format!("v1 {flags}\n")),
            Some(Appearance(flags))
        );
    }
    for invalid in ["", "v2 1", "v1 16", "v1 -1", "v1 3 extra"] {
        assert_eq!(Appearance::parse(invalid), None);
    }
}
