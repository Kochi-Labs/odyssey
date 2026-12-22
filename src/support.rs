//! Diagnostics are generated only on request. Do not include paths,
//! user identity, session addresses, environment variables or open files.
use gtk::{gio, glib, prelude::*};

pub(super) fn summary() -> String {
    format!(
        "Odyssey {}\nGTK {}.{}.{}\nSystem {} {}\nBuild {}\nContent index {}\nTerminal panel {}",
        env!("CARGO_PKG_VERSION"),
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(debug_assertions) {
            "debug assertions on"
        } else {
            "debug assertions off"
        },
        if cfg!(feature = "content-index") {
            "compiled"
        } else {
            "omitted"
        },
        if cfg!(feature = "terminal-panel") {
            "compiled"
        } else {
            "omitted"
        }
    )
}

pub(super) fn install(window: &gtk::ApplicationWindow) {
    let integration = gio::SimpleAction::new("desktop-integration", None);
    integration.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| crate::desktop::show(window.upcast_ref())
    ));
    window.add_action(&integration);
    let action = gio::SimpleAction::new("support", None);
    action.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| show(&window)
    ));
    window.add_action(&action);
}

#[cold]
fn show(window: &gtk::ApplicationWindow) {
    let dialog = gtk::Dialog::builder()
        .title("About Odyssey")
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .default_width(390)
        .build();
    let area = dialog.content_area();
    area.set_margin_start(18);
    area.set_margin_end(18);
    area.set_margin_top(18);
    area.set_margin_bottom(18);
    area.set_spacing(8);
    area.append(
        &gtk::Label::builder()
            .label("Odyssey")
            .css_classes(["title-1"])
            .build(),
    );
    area.append(&gtk::Label::new(Some(
        "Linux file manager  ·  GPL-3.0-only",
    )));
    let info = summary();
    area.append(
        &gtk::Label::builder()
            .label(&info)
            .selectable(true)
            .margin_top(10)
            .margin_bottom(10)
            .build(),
    );
    let copy = gtk::Button::with_label("Copy System Details");
    copy.connect_clicked(move |b| {
        b.clipboard().set_text(&info);
        b.set_label("System Details Copied");
    });
    area.append(&copy);
    for (label, url) in [
        (
            "Read the user guide",
            "https://github.com/Kochi-Labs/odyssey#readme",
        ),
        (
            "View and report issues",
            "https://github.com/Kochi-Labs/odyssey/issues",
        ),
    ] {
        area.append(&gtk::LinkButton::with_label(url, label));
    }
    dialog.add_button("Close", gtk::ResponseType::Close);
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.present();
}
