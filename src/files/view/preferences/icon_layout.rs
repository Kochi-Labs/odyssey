//! Icon defaults are shared by all panes. Only Apply writes or changes the grid.
use super::{config, enqueue, read_setting, write_setting};
use crate::files::grid::{IconLayout, current_layout, set_layout};
use crate::i18n::tr;
use gtk::{gio, glib, prelude::*};
use std::cell::Cell;
use std::rc::Rc;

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

// Apply only fields edited since opening, unless Reset was explicit.
fn merge(current: IconLayout, opened: Option<IconLayout>, edited: IconLayout) -> IconLayout {
    let Some(old) = opened else { return edited };
    IconLayout {
        size: if old.size != edited.size {
            edited.size
        } else {
            current.size
        },
        spacing: if old.spacing != edited.spacing {
            edited.spacing
        } else {
            current.spacing
        },
        lines: if old.lines != edited.lines {
            edited.lines
        } else {
            current.lines
        },
    }
}

#[cold]
fn show(window: &gtk::ApplicationWindow) {
    let (dialog, content) = super::layout_dialog(window, &tr("Icon Layout"));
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
    let spacing = gtk::DropDown::from_strings(&[&tr("Compact"), &tr("Standard"), &tr("Spacious")]);
    let lines = gtk::DropDown::from_strings(&[&tr("1 line"), &tr("2 lines"), &tr("3 lines")]);
    for (title, control, row) in [
        (
            tr("Icon _size"),
            size.upcast_ref::<gtk::Widget>(),
            slider.upcast_ref::<gtk::Widget>(),
        ),
        (
            tr("_Grid spacing"),
            spacing.upcast_ref(),
            spacing.upcast_ref(),
        ),
        (
            tr("Filename _lines"),
            lines.upcast_ref(),
            lines.upcast_ref(),
        ),
    ] {
        let label = gtk::Label::with_mnemonic(&title);
        label.set_xalign(0.);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_mnemonic_widget(Some(control));
        let group = gtk::Box::new(gtk::Orientation::Vertical, 3);
        group.append(&label);
        group.append(row);
        content.append(&group);
    }
    let message = gtk::Label::builder()
        .label(tr("Applies to icon view in every window."))
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.)
        .css_classes(["dim-label"])
        .build();
    content.append(&message);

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
    let opened = Rc::new(Cell::new(None));
    let starting_layout = opened.clone();
    enqueue(async move {
        if let Some(dialog) = weak.upgrade() {
            let layout = current_layout();
            starting_layout.set(Some(layout));
            initial(layout);
            dialog.set_sensitive(true);
        }
    });
    dialog.connect_response(move |dialog, response| match response {
        gtk::ResponseType::Other(1) => {
            opened.set(None);
            populate(IconLayout::default());
        },
        gtk::ResponseType::Accept if dialog.is_sensitive() => {
            let before = opened.get();
            let edited = IconLayout {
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
                let layout = merge(current_layout(), before, edited);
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
                    message.set_label(&tr("Could not save the icon layout. Check your configuration folder and try again."));
                    dialog.set_sensitive(true);
                }
            });
        }
        _ => dialog.destroy(),
    });
    dialog.present();
}

#[test]
fn saves_merge_independent_icon_edits_and_honor_explicit_reset() {
    let initial = IconLayout::default();
    let concurrent = IconLayout {
        size: 48,
        spacing: 2,
        ..initial
    };
    let edited = IconLayout {
        lines: 3,
        ..initial
    };
    assert_eq!(
        merge(concurrent, Some(initial), edited),
        IconLayout {
            lines: 3,
            ..concurrent
        }
    );
    assert_eq!(merge(concurrent, Some(initial), initial), concurrent);
    assert_eq!(merge(concurrent, None, initial), initial);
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
