//! Icon defaults are shared by all panes. Only Apply writes or changes the grid.
use super::{config, enqueue, read_setting, write_setting};
use crate::files::grid::{IconLayout, current_layout, set_layout};
use gtk::{gio, glib, prelude::*};
use std::cell::Cell;

const FILE: &str = "icon-layout";
const MIN_SIZE: i32 = 48;
const MAX_SIZE: i32 = 112;
const STEP: i32 = 8;

fn parse(source: &str) -> Option<IconLayout> {
    let mut parts = source.split_whitespace();
    if parts.next()? != "v1" {
        return None;
    }
    let layout = IconLayout {
        size: parts.next()?.parse().ok()?,
        spacing: parts.next()?.parse().ok()?,
        lines: parts.next()?.parse().ok()?,
    };
    ((MIN_SIZE..=MAX_SIZE).contains(&layout.size)
        && layout.size % STEP == 0
        && layout.spacing <= 2
        && (1..=3).contains(&layout.lines)
        && parts.next().is_none())
    .then_some(layout)
}

fn encode(layout: IconLayout) -> String {
    format!("v1 {} {} {}", layout.size, layout.spacing, layout.lines)
}

pub(crate) fn install(app: &gtk::Application, window: &gtk::ApplicationWindow) {
    thread_local! { static LOADING_STARTED: Cell<bool> = const { Cell::new(false) }; }
    if !LOADING_STARTED.replace(true) {
        enqueue(async {
            let saved = gio::spawn_blocking(|| {
                read_setting(&config().join(FILE))
                    .as_deref()
                    .and_then(parse)
            })
            .await;
            if let Ok(Some(layout)) = saved {
                set_layout(layout);
            }
        });
    }
    let action = gio::SimpleAction::new("icon-layout", None);
    action.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, _| show(&window)
    ));
    app.set_accels_for_action("win.icon-layout", &["<Control><Shift>j"]);
    window.add_action(&action);
}

#[cold]
fn show(window: &gtk::ApplicationWindow) {
    let dialog = gtk::Dialog::builder()
        .title("Icon Layout")
        .default_width(400)
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .build();
    dialog.add_button("Reset", gtk::ResponseType::Other(1));
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog
        .add_button("Apply", gtk::ResponseType::Accept)
        .add_css_class("suggested-action");
    dialog.set_default_response(gtk::ResponseType::Accept);

    let grid = gtk::Grid::builder()
        .margin_top(18)
        .margin_bottom(16)
        .margin_start(18)
        .margin_end(18)
        .row_spacing(12)
        .column_spacing(16)
        .build();
    dialog.content_area().append(&grid);
    let size = gtk::Scale::with_range(
        gtk::Orientation::Horizontal,
        MIN_SIZE.into(),
        MAX_SIZE.into(),
        STEP.into(),
    );
    size.set_hexpand(true);
    size.set_draw_value(false);
    let pixels = gtk::Label::builder()
        .label(format!("{MIN_SIZE} px"))
        .width_chars(6)
        .xalign(1.)
        .build();
    let slider = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    slider.append(&size);
    slider.append(&pixels);
    size.connect_value_changed(move |scale| {
        // The keyboard step alone does not snap pointer drags.
        let value = (scale.value() / f64::from(STEP)).round() as i32 * STEP;
        if scale.value() != f64::from(value) {
            scale.set_value(value.into());
        }
        crate::files::slider_pixels(scale, value);
        pixels.set_label(&format!("{value} px"));
    });
    crate::files::slider_pixels(&size, MIN_SIZE);
    let spacing = gtk::DropDown::from_strings(&["Compact", "Standard", "Spacious"]);
    let lines = gtk::DropDown::from_strings(&["1 line", "2 lines", "3 lines"]);
    for (row, title, control) in [
        (0, "Icon _size", size.upcast_ref::<gtk::Widget>()),
        (1, "_Grid spacing", spacing.upcast_ref()),
        (2, "Filename _lines", lines.upcast_ref()),
    ] {
        let label = gtk::Label::with_mnemonic(title);
        label.set_xalign(0.);
        label.set_mnemonic_widget(Some(control));
        grid.attach(&label, 0, row, 1, 1);
    }
    grid.attach(&slider, 1, 0, 1, 1);
    grid.attach(&spacing, 1, 1, 1, 1);
    grid.attach(&lines, 1, 2, 1, 1);
    let message = gtk::Label::builder()
        .label("Applies to icon view in every window.")
        .xalign(0.)
        .css_classes(["dim-label"])
        .build();
    grid.attach(&message, 0, 3, 2, 1);

    // Wait for startup restoration or an earlier save from another window.
    dialog.set_sensitive(false);
    let populate = glib::clone!(
        #[strong]
        size,
        #[strong]
        spacing,
        #[strong]
        lines,
        move |layout: IconLayout| {
            size.set_value(layout.size.into());
            spacing.set_selected(layout.spacing);
            lines.set_selected((layout.lines - 1) as u32);
        }
    );
    let weak = dialog.downgrade();
    let initial = populate.clone();
    enqueue(async move {
        if let Some(dialog) = weak.upgrade() {
            initial(current_layout());
            dialog.set_sensitive(true);
        }
    });
    dialog.connect_response(move |dialog, response| match response {
        gtk::ResponseType::Other(1) => populate(IconLayout::default()),
        gtk::ResponseType::Accept if dialog.is_sensitive() => {
            let layout = IconLayout {
                size: size.value() as i32,
                spacing: spacing.selected(),
                lines: lines.selected() as i32 + 1,
            };
            dialog.set_sensitive(false);
            let hold = dialog.transient_for().and_then(|w| w.application()).map(|app| app.hold());
            let dialog = dialog.downgrade();
            let message = message.downgrade();
            enqueue(async move {
                let _hold = hold;
                let saved = gio::spawn_blocking(move || {
                    write_setting(&config().join(FILE), &encode(layout))
                }).await;
                if matches!(saved, Ok(Ok(()))) {
                    set_layout(layout);
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.destroy();
                    }
                } else if let (Some(dialog), Some(message)) = (dialog.upgrade(), message.upgrade()) {
                    message.remove_css_class("dim-label");
                    message.add_css_class("error");
                    message.set_wrap(true);
                    message.set_label("Could not save the icon layout. Check your configuration folder and try again.");
                    dialog.set_sensitive(true);
                }
            });
        }
        _ => dialog.destroy(),
    });
    dialog.present();
}

#[test]
fn icon_layout_settings_are_versioned_and_persisted() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join(FILE);
    for size in (MIN_SIZE..=MAX_SIZE).step_by(STEP as usize) {
        for spacing in 0..=2 {
            for lines in 1..=3 {
                let layout = IconLayout {
                    size,
                    spacing,
                    lines,
                };
                assert_eq!(parse(&encode(layout)), Some(layout));
            }
        }
    }
    let saved = IconLayout {
        size: 88,
        spacing: 2,
        lines: 3,
    };
    write_setting(&path, &encode(saved)).unwrap();
    assert_eq!(read_setting(&path).as_deref().and_then(parse), Some(saved));
    for bad in [
        "",
        "v2 72 1 2",
        "v1 40 1 2",
        "v1 49 1 2",
        "v1 120 1 2",
        "v1 72 3 2",
        "v1 72 1 0",
        "v1 72 1 4",
        "v1 72 1",
        "v1 72 1 2 extra",
    ] {
        assert!(parse(bad).is_none(), "{bad}");
    }
}
