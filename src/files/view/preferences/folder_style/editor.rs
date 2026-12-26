//! Edits stay in this dialog until the settings file has been replaced.
use super::{COLORS, Choice, Decoration, SYMBOLS, config, enqueue, preview, publish, store};
use gtk::{gio, glib, prelude::*};
use std::rc::Rc;

struct Editor {
    preview: gtk::Image,
    background: gtk::DropDown,
    colors: Vec<gtk::ToggleButton>,
    symbols: Vec<gtk::ToggleButton>,
    examples: Vec<gtk::Image>,
    color_name: gtk::Label,
    symbol_name: gtk::Label,
}

fn heading(parent: &gtk::Box, name: &str) -> gtk::Label {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    row.set_margin_top(6);
    row.append(
        &gtk::Label::builder()
            .label(name)
            .css_classes(["heading"])
            .build(),
    );
    let label = gtk::Label::builder()
        .hexpand(true)
        .xalign(1.)
        .css_classes(["dim-label"])
        .build();
    row.append(&label);
    parent.append(&row);
    label
}

fn button(
    group: &mut Vec<gtk::ToggleButton>,
    name: &str,
    child: &impl IsA<gtk::Widget>,
) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder()
        .child(child)
        .css_classes(["flat", "od-folder-choice"])
        .tooltip_text(name)
        .build();
    crate::accessibility::set_label(button.upcast_ref(), name);
    if let Some(first) = group.first() {
        button.set_group(Some(first));
    }
    group.push(button.clone());
    button
}

impl Editor {
    fn new(area: &gtk::Box, title: &str, initial: Choice) -> Rc<Self> {
        let preview = gtk::Image::builder()
            .pixel_size(80)
            .css_classes(["od-folder-sample"])
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        area.append(&preview);
        area.append(
            &gtk::Label::builder()
                .label(title)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .max_width_chars(38)
                .lines(1)
                .single_line_mode(true)
                .css_classes(["heading"])
                .build(),
        );

        let color_name = heading(area, "Folder color");
        let palette = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        palette.set_homogeneous(true);
        let mut colors = Vec::new();
        let reset = gtk::Image::from_icon_name("edit-undo-symbolic");
        palette.append(&button(&mut colors, "Use default folder color", &reset));
        for &(name, hex) in COLORS {
            let chip = gtk::DrawingArea::builder()
                .content_height(22)
                .content_width(22)
                .build();
            let color = gtk::gdk::RGBA::parse(hex).expect("valid folder color");
            chip.set_draw_func(move |_, cr, w, h| {
                cr.arc(
                    f64::from(w) / 2.,
                    f64::from(h) / 2.,
                    10.,
                    0.,
                    std::f64::consts::TAU,
                );
                cr.set_source_rgba(
                    color.red().into(),
                    color.green().into(),
                    color.blue().into(),
                    1.,
                );
                let _ = cr.fill_preserve();
                cr.set_source_rgba(0., 0., 0., 0.16);
                cr.set_line_width(1.);
                let _ = cr.stroke();
            });
            palette.append(&button(&mut colors, &crate::i18n::tr(name), &chip));
        }
        area.append(&palette);

        let symbol_name = heading(area, "Symbol");
        let grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .column_spacing(5)
            .row_spacing(5)
            .build();
        let mut symbols = Vec::new();
        let mut examples = Vec::new();
        for (i, name) in SYMBOLS.iter().enumerate() {
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 1);
            let image = gtk::Image::builder().pixel_size(36).build();
            tile.append(&image);
            examples.push(image);
            tile.append(
                &gtk::Label::builder()
                    .label(*name)
                    .css_classes(["caption"])
                    .build(),
            );
            grid.attach(
                &button(&mut symbols, name, &tile),
                i as i32 % 5,
                i as i32 / 5,
                1,
                1,
            );
        }
        area.append(&grid);
        let mut names = vec!["Use Appearance"];
        names.extend(crate::style::BACKGROUNDS);
        if initial.background.is_none() {
            names.push("Keep each background");
        }
        let background = gtk::DropDown::from_strings(&names);
        background.set_selected(
            initial
                .background
                .map_or((names.len() - 1) as u32, u32::from),
        );
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let label = gtk::Label::with_mnemonic("Folder _background");
        label.set_mnemonic_widget(Some(&background));
        label.set_xalign(0.);
        label.set_hexpand(true);
        row.append(&label);
        row.append(&background);
        area.append(&row);
        if let Some(color) = initial.color {
            colors[color as usize].set_active(true);
        }
        if let Some(symbol) = initial.symbol {
            symbols[symbol as usize].set_active(true);
        }

        let form = Rc::new(Self {
            preview,
            background,
            colors,
            symbols,
            examples,
            color_name,
            symbol_name,
        });
        form.update();
        form.background.connect_selected_notify(glib::clone!(
            #[weak]
            form,
            move |_| form.update()
        ));
        for control in form.colors.iter().chain(&form.symbols) {
            control.connect_toggled(glib::clone!(
                #[weak]
                form,
                move |b| {
                    if b.is_active() {
                        form.update();
                    }
                }
            ));
        }
        form
    }

    fn choice(&self) -> Choice {
        let selected = |buttons: &[gtk::ToggleButton]| {
            buttons.iter().position(|b| b.is_active()).map(|n| n as u8)
        };
        Choice {
            color: selected(&self.colors),
            symbol: selected(&self.symbols),
            background: (self.background.selected() as usize <= crate::style::BACKGROUNDS.len())
                .then(|| self.background.selected() as u8),
        }
    }

    fn update(&self) {
        let choice = self.choice();
        let example = choice.apply(Decoration::default());
        let color = example.effective_color();
        let backdrop = example
            .background
            .checked_sub(1)
            .unwrap_or_else(|| crate::style::palette().background);
        super::set_background(&self.preview, Some(backdrop));
        self.color_name
            .set_label(&crate::i18n::tr(match choice.color {
                None => "Mixed · unchanged",
                Some(0) => "Default",
                Some(_) => COLORS[color as usize].0,
            }));
        self.symbol_name.set_label(
            choice
                .symbol
                .map_or("Mixed · unchanged", |s| SYMBOLS[s as usize]),
        );
        self.preview
            .set_paintable(Some(&preview(color, example.symbol)));
        for (i, image) in self.examples.iter().enumerate() {
            image.set_paintable(Some(&preview(color, i as u8)));
        }
    }
}

pub(super) fn open(
    parent: &gtk::ApplicationWindow,
    title: &str,
    keys: Vec<String>,
    initial: Choice,
) {
    let Some(app) = parent.application() else {
        return;
    };
    let dialog = gtk::Dialog::builder()
        .title(if keys.len() == 1 {
            "Customize Folder"
        } else {
            "Customize Folders"
        })
        .modal(true)
        .transient_for(parent)
        .destroy_with_parent(true)
        .default_width(446)
        .build();
    dialog.add_button("Reset", gtk::ResponseType::Other(1));
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog
        .add_button("Apply", gtk::ResponseType::Accept)
        .add_css_class("suggested-action");
    dialog.set_default_response(gtk::ResponseType::Accept);
    let area = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(7)
        .margin_top(10)
        .margin_bottom(14)
        .margin_start(18)
        .margin_end(18)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(455)
        .child(&area)
        .build();
    dialog.content_area().append(&scroll);
    let form = Editor::new(&area, title, initial);
    let error = gtk::Label::builder()
        .wrap(true)
        .visible(false)
        .max_width_chars(40)
        .xalign(0.)
        .css_classes(["error"])
        .build();
    area.append(&error);
    dialog.connect_response(move |dialog, response| {
        match response {
            gtk::ResponseType::Other(1) => {
                form.colors[0].set_active(true);
                form.symbols[0].set_active(true);
                form.background.set_selected(0);
            }
            gtk::ResponseType::Accept if dialog.is_sensitive() => {
                let mut choice = form.choice();
                if choice == initial {
                    dialog.destroy();
                    return;
                }
                // Only replace the dimensions explicitly edited. This also
                // preserves changes from a second window while we were open.
                if choice.color == initial.color { choice.color = None; }
                if choice.symbol == initial.symbol { choice.symbol = None; }
                if choice.background == initial.background { choice.background = None; }
                dialog.set_sensitive(false);
                let keys = keys.clone();
                let dialog = dialog.downgrade();
                let error = error.downgrade();
                let hold = app.hold();
                enqueue(async move {
                    let _hold = hold;
                    let result = gio::spawn_blocking(move || store::save(&config(), &keys, choice)).await;
                    if let Ok(Ok(styles)) = result {
                        publish(styles);
                        if let Some(dialog) = dialog.upgrade() {
                            dialog.destroy();
                        }
                    } else if let (Some(dialog), Some(error)) = (dialog.upgrade(), error.upgrade()) {
                        error.set_label("Could not save these folder settings. Check your configuration folder and try again.");
                        error.set_visible(true);
                        dialog.set_sensitive(true);
                    }
                });
            }
            _ => dialog.destroy(),
        }
    });
    dialog.present();
}
