//! The sample owns its CSS provider. Editing or cancelling never changes a live pane.
use super::{Appearance, OPTIONS, Palette, Scheme, folder_style, style};
use crate::i18n::{mark, tr};
use gtk::{gdk, prelude::*};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
struct Preset {
    name: &'static str,
    palette: Palette,
    folder: u8,
}

impl Preset {
    const fn new(name: &'static str, accent: u8, folder: u8, background: u8) -> Self {
        Self {
            name,
            palette: Palette { accent, background },
            folder,
        }
    }
}

const PRESETS: [Preset; 6] = [
    Preset::new(mark("Classic"), 0, 0, 0),
    Preset::new(mark("Lagoon"), 1, 1, 3),
    Preset::new(mark("Grove"), 2, 2, 1),
    Preset::new(mark("Plum"), 7, 7, 2),
    Preset::new(mark("Dusk"), 8, 4, 4),
    Preset::new(mark("Glass"), 0, 1, 6),
];

fn swatches(panel: &gtk::Box, title: &str, folders: bool) -> Vec<gtk::ToggleButton> {
    let caption = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let label = gtk::Label::builder()
        .label(title)
        .xalign(0.)
        .wrap(true)
        .build();
    let value = gtk::Label::builder()
        .css_classes(["dim-label"])
        .hexpand(true)
        .xalign(1.)
        .build();
    caption.append(&label);
    caption.append(&value);
    panel.append(&caption);
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    strip.set_homogeneous(true);
    strip.set_hexpand(true);
    panel.append(&strip);
    let mut buttons = Vec::new();
    for (index, (name, _)) in folder_style::COLORS.iter().enumerate() {
        let name = tr(name);
        let button = gtk::ToggleButton::builder()
            .css_classes(["flat", "od-swatch"])
            .tooltip_text(name.as_str())
            .build();
        crate::accessibility::set_label(button.upcast_ref(), &format!("{title} {name}"));
        if folders {
            button.set_child(Some(&folder_icon(index as u8, 22)));
        } else {
            let color = gdk::RGBA::parse(style::ACCENTS[index]).unwrap();
            let dot = gtk::DrawingArea::new();
            dot.set_draw_func(move |_, cr, width, height| {
                cr.set_source_color(&color);
                cr.arc(
                    f64::from(width) / 2.,
                    f64::from(height) / 2.,
                    9.,
                    0.,
                    std::f64::consts::TAU,
                );
                let _ = cr.fill();
            });
            button.set_child(Some(&dot));
        }
        let caption = value.clone();
        button.connect_toggled(move |button| {
            if button.is_active() {
                caption.set_label(&name);
            }
        });
        button.set_group(buttons.first());
        strip.append(&button);
        buttons.push(button);
    }
    label.set_mnemonic_widget(buttons.first());
    buttons
}

fn folder_icon(index: u8, pixels: i32) -> gtk::Image {
    gtk::Image::builder()
        .pixel_size(pixels)
        .paintable(&folder_style::preview(index, 0))
        .build()
}

pub(super) struct Editor {
    presets: [gtk::ToggleButton; PRESETS.len()],
    pub scheme: gtk::DropDown,
    background: gtk::DropDown,
    accents: Vec<gtk::ToggleButton>,
    folders: Vec<gtk::ToggleButton>,
    checks: [gtk::CheckButton; OPTIONS.len()],
    sample: [gtk::Image; 2],
    css: gtk::CssProvider,
}

impl Editor {
    pub fn build(area: &gtk::Box, height: i32) -> Rc<Self> {
        // Keep a selection and an ordinary row in view while editing. Scope
        // the CSS to this sample so Cancel never has to undo window changes.
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .margin_start(18)
            .margin_end(18)
            .margin_top(12)
            .css_classes(["od-preview"])
            .build();
        let css = gtk::CssProvider::new();
        let style_sample = |widget: &gtk::Widget| {
            widget
                .style_context()
                .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        };
        style_sample(card.upcast_ref());
        let sample = [
            ("od-preview-selected", tr("Projects")),
            ("od-preview-row", tr("Documents")),
        ]
        .map(|(class, title)| {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.add_css_class(class);
            let icon = folder_icon(0, 21);
            row.append(&icon);
            let label = gtk::Label::builder()
                .label(title)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["od-preview-name"])
                .build();
            row.append(&label);
            style_sample(row.upcast_ref());
            style_sample(label.upcast_ref());
            card.append(&row);
            icon
        });
        area.append(&card);
        let panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(12)
            .margin_start(18)
            .margin_end(18)
            .margin_bottom(12)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .child(&panel)
            .overlay_scrolling(false)
            .margin_bottom(8)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height((height - 230).clamp(140, 500))
            .vexpand(true)
            .build();
        area.append(&scroll);

        let heading = |text| {
            gtk::Label::builder()
                .label(text)
                .xalign(0.)
                .css_classes(["heading"])
                .build()
        };
        panel.append(&heading(tr("Presets")));
        let presets = gtk::FlowBox::builder()
            .min_children_per_line(1)
            .max_children_per_line(6)
            .homogeneous(true)
            .selection_mode(gtk::SelectionMode::None)
            .build();
        panel.append(&presets);
        let grid = gtk::Grid::builder()
            .row_spacing(9)
            .column_spacing(12)
            .build();
        panel.append(&grid);
        let dropdown = |items: &[gtk::glib::GString]| {
            gtk::DropDown::from_strings(&items.iter().map(|s| s.as_str()).collect::<Vec<_>>())
        };
        let scheme = dropdown(&[
            tr("System"),
            tr("Light"),
            tr("Dark"),
            tr("Burgundy Lightning"),
        ]);
        let background = dropdown(&style::BACKGROUNDS.map(tr));
        for (row, text, control) in [
            (0, tr("_Color scheme"), &scheme),
            (1, tr("_Background"), &background),
        ] {
            let label = gtk::Label::with_mnemonic(&text);
            label.set_wrap(true);
            control.set_hexpand(true);
            label.set_xalign(0.);
            label.set_mnemonic_widget(Some(control));
            grid.attach(&label, 0, row, 1, 1);
            grid.attach(control, 1, row, 1, 1);
        }
        let accents = swatches(&panel, &tr("Accent"), false);
        let folders = swatches(&panel, &tr("Default folder"), true);
        panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        panel.append(&heading(tr("File browser")));
        let options = gtk::Box::new(gtk::Orientation::Vertical, 3);
        let checks = OPTIONS.map(|(_, label)| {
            let check = gtk::CheckButton::with_label(&tr(label));
            if let Some(label) = check.last_child().and_downcast::<gtk::Label>() {
                label.set_wrap(true);
                label.set_xalign(0.);
            }
            check
        });
        for i in [0, 6, 1, 2, 4, 5, 3, 7] {
            options.append(&checks[i]);
        }
        panel.append(&options);

        let presets = PRESETS.map(|preset| {
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 3);
            tile.append(&folder_icon(preset.folder, 36));
            tile.append(&gtk::Label::new(Some(&tr(preset.name))));
            let button = gtk::ToggleButton::builder()
                .child(&tile)
                .css_classes(["od-preset"])
                .build();
            crate::accessibility::set_label(button.upcast_ref(), &tr(preset.name));
            presets.insert(&button, -1);
            button
        });
        let editor = Rc::new(Self {
            presets,
            scheme,
            background,
            accents,
            folders,
            checks,
            sample,
            css,
        });
        for (button, preset) in editor.presets.iter().zip(PRESETS) {
            let weak = Rc::downgrade(&editor);
            button.connect_clicked(move |button| {
                if let Some(editor) = weak.upgrade() {
                    editor.choose(preset.palette, preset.folder);
                    button.set_active(true);
                }
            });
        }
        let weak = Rc::downgrade(&editor);
        let previous = Cell::new(Scheme::System);
        editor.scheme.connect_selected_notify(move |_| {
            if let Some(editor) = weak.upgrade() {
                let scheme = editor.settings().scheme;
                let was = previous.replace(scheme);
                let burgundy = usize::from(style::BURGUNDY_INDEX);
                // Only swap the stock colors. Keep personal choices and backgrounds.
                for buttons in [&editor.accents, &editor.folders] {
                    if scheme == Scheme::Burgundy && buttons[0].is_active() {
                        buttons[burgundy].set_active(true);
                    } else if was == Scheme::Burgundy && buttons[burgundy].is_active() {
                        buttons[0].set_active(true);
                    }
                }
                editor.preview();
            }
        });
        let weak = Rc::downgrade(&editor);
        editor.background.connect_selected_notify(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.preview();
            }
        });
        for button in editor.accents.iter().chain(&editor.folders) {
            let weak = Rc::downgrade(&editor);
            button.connect_toggled(move |button| {
                if button.is_active()
                    && let Some(editor) = weak.upgrade()
                {
                    editor.preview();
                }
            });
        }
        for check in &editor.checks {
            let weak = Rc::downgrade(&editor);
            check.connect_toggled(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.preview();
                }
            });
        }
        editor
    }

    fn preview(&self) {
        let settings = self.settings();
        for (button, preset) in self.presets.iter().zip(PRESETS) {
            button
                .set_active(preset.palette == settings.palette && preset.folder == settings.folder);
        }
        let (scheme, desktop_contrast) =
            style::desktop_scheme(&self.scheme.settings(), settings.scheme);
        let strong = desktop_contrast || self.checks[3].is_active();
        let (surface, ink) = match scheme {
            Scheme::Light => ("#ffffff", "#1d1e22"),
            Scheme::Dark => ("#1e1f22", "#f0f1f4"),
            Scheme::Burgundy => ("#201a1f", "#fff7f8"),
            Scheme::System => ("@theme_base_color", "@theme_fg_color"),
        };
        let (accent, text, outline, background) = if strong {
            (
                "@theme_selected_bg_color",
                "@theme_selected_fg_color",
                "inset 0 0 0 2px currentColor",
                surface,
            )
        } else {
            (
                style::ACCENTS[usize::from(settings.palette.accent)],
                "white",
                "none",
                settings.palette.fill(),
            )
        };
        let fill = background
            .replace("@od_surface", surface)
            .replace("@od_selected", accent);
        let size = if self.checks[0].is_active() {
            "115%"
        } else {
            "100%"
        };
        let padding = if self.checks[1].is_active() { 8 } else { 4 };
        let line = u8::from(self.checks[2].is_active());
        let stripe = if self.checks[4].is_active() {
            "transparent".to_owned()
        } else {
            format!("alpha({ink}, 0.04)")
        };
        let weight = if self.checks[6].is_active() {
            "bold"
        } else {
            "normal"
        };
        self.css.load_from_data(&format!(
            ".od-preview {{ background: {fill}; padding: 6px; border-radius: 10px; border: 1px solid @od_line; }}
             .od-preview-selected, .od-preview-row {{ padding: {padding}px 10px; border-radius: 6px; border-bottom: {line}px solid alpha({ink}, 0.24); }}
             .od-preview-selected {{ background: {accent}; color: {text}; box-shadow: {outline}; }}
             .od-preview-row {{ background: {stripe}; color: {ink}; }}
             .od-preview-name {{ color: inherit; font-size: {size}; font-weight: {weight}; }}"
        ));
        for icon in &self.sample {
            icon.set_paintable(Some(&folder_style::preview(settings.folder, 0)));
        }
    }

    fn choose(&self, palette: Palette, folder: u8) {
        self.background.set_selected(u32::from(palette.background));
        self.accents[usize::from(palette.accent)].set_active(true);
        self.folders[usize::from(folder)].set_active(true);
    }

    pub fn restore(&self, settings: Appearance) {
        self.scheme.set_selected(match settings.scheme {
            Scheme::System => 0,
            Scheme::Light => 1,
            Scheme::Dark => 2,
            Scheme::Burgundy => 3,
        });
        self.choose(settings.palette, settings.folder);
        for (index, check) in self.checks.iter().enumerate() {
            check.set_active(settings.flags & (1 << index) != 0);
        }
    }

    pub fn settings(&self) -> Appearance {
        let selected = |buttons: &[gtk::ToggleButton]| {
            buttons
                .iter()
                .position(|b| b.is_active())
                .unwrap_or_default() as u8
        };
        Appearance {
            flags: self
                .checks
                .iter()
                .enumerate()
                .fold(0, |flags, (i, b)| flags | (u8::from(b.is_active()) << i)),
            scheme: match self.scheme.selected() {
                1 => Scheme::Light,
                2 => Scheme::Dark,
                3 => Scheme::Burgundy,
                _ => Scheme::System,
            },
            palette: Palette {
                accent: selected(&self.accents),
                background: self.background.selected() as u8,
            },
            folder: selected(&self.folders),
        }
    }
}
