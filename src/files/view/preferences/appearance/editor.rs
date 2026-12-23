//! The sample owns its CSS provider. Editing or cancelling never changes a live pane.
use super::{Appearance, OPTIONS, Palette, Scheme, folder_style, style};
use gtk::{gdk, prelude::*};
use std::rc::Rc;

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
    Preset::new("Classic", 0, 0, 0),
    Preset::new("Lagoon", 1, 1, 3),
    Preset::new("Grove", 2, 2, 1),
    Preset::new("Plum", 7, 7, 2),
    Preset::new("Dusk", 8, 4, 4),
    Preset::new("Glass", 0, 1, 6),
];

fn swatches(grid: &gtk::Grid, row: i32, title: &str, folders: bool) -> Vec<gtk::ToggleButton> {
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    strip.set_homogeneous(true);
    strip.set_hexpand(true);
    grid.attach(&strip, 1, row, 2, 1);
    let mut buttons = Vec::new();
    for (index, (name, _)) in folder_style::COLORS.iter().enumerate() {
        let button = gtk::ToggleButton::builder()
            .css_classes(["flat", "od-swatch"])
            .tooltip_text(*name)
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
        button.set_group(buttons.first());
        strip.append(&button);
        buttons.push(button);
    }
    let label = gtk::Label::new(Some(title));
    label.set_xalign(0.);
    label.set_mnemonic_widget(buttons.first());
    grid.attach(&label, 0, row, 1, 1);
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
    sample: gtk::Image,
    css: gtk::CssProvider,
}

impl Editor {
    pub fn build(area: &gtk::Box) -> Rc<Self> {
        let panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(14)
            .margin_start(18)
            .margin_end(18)
            .margin_bottom(12)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .child(&panel)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(530)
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
        panel.append(&heading("Presets"));
        let presets = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        presets.set_homogeneous(true);
        panel.append(&presets);
        let grid = gtk::Grid::builder()
            .row_spacing(9)
            .column_spacing(12)
            .build();
        panel.append(&grid);
        let scheme = gtk::DropDown::from_strings(&["System", "Light", "Dark"]);
        let background = gtk::DropDown::from_strings(&style::BACKGROUNDS);
        for (row, text, control) in [
            (0, "_Color scheme", &scheme),
            (1, "_Background", &background),
        ] {
            let label = gtk::Label::with_mnemonic(text);
            label.set_xalign(0.);
            label.set_mnemonic_widget(Some(control));
            grid.attach(&label, 0, row, 1, 1);
            grid.attach(control, 1, row, 1, 1);
        }
        let sample = folder_icon(0, 42);
        let card = gtk::Box::new(gtk::Orientation::Vertical, 2);
        card.set_hexpand(true);
        card.set_valign(gtk::Align::Fill);
        card.add_css_class("od-preview");
        sample.set_vexpand(true);
        let name = gtk::Label::new(Some("Projects"));
        name.add_css_class("od-preview-name");
        name.set_halign(gtk::Align::Center);
        let css = gtk::CssProvider::new();
        for context in [card.style_context(), name.style_context()] {
            context.add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        }
        card.append(&sample);
        card.append(&name);
        grid.attach(&card, 2, 0, 1, 2);
        let accents = swatches(&grid, 2, "Accent", false);
        let folders = swatches(&grid, 3, "Default folder", true);
        panel.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        panel.append(&heading("File browser"));
        let options = gtk::Box::new(gtk::Orientation::Vertical, 3);
        let checks = OPTIONS.map(|(_, label)| {
            let check = gtk::CheckButton::with_label(label);
            options.append(&check);
            check
        });
        panel.append(&options);

        let presets = PRESETS.map(|preset| {
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 3);
            tile.append(&folder_icon(preset.folder, 36));
            tile.append(&gtk::Label::new(Some(preset.name)));
            let button = gtk::ToggleButton::builder()
                .child(&tile)
                .css_classes(["od-preset"])
                .build();
            crate::accessibility::set_label(button.upcast_ref(), preset.name);
            presets.append(&button);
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
        for picker in [&editor.scheme, &editor.background] {
            let weak = Rc::downgrade(&editor);
            picker.connect_selected_notify(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.preview();
                }
            });
        }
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
        editor
    }

    fn preview(&self) {
        let settings = self.settings();
        for (button, preset) in self.presets.iter().zip(PRESETS) {
            button
                .set_active(preset.palette == settings.palette && preset.folder == settings.folder);
        }
        let accent = style::ACCENTS[usize::from(settings.palette.accent)];
        let surface = match settings.scheme {
            Scheme::Light => "#ffffff",
            Scheme::Dark => "#1e1f22",
            Scheme::System => "@od_surface",
        };
        let fill = settings
            .palette
            .fill()
            .replace("@od_surface", surface)
            .replace("@od_selected", accent);
        self.css.load_from_data(&format!(
            ".od-preview {{ background: {fill}; padding: 4px; border-radius: 9px; border: 1px solid @od_line; }}
             .od-preview-name {{ background: {accent}; color: white; border-radius: 4px; padding: 1px 5px; font-size: 0.9em; }}"
        ));
        self.sample
            .set_paintable(Some(&folder_style::preview(settings.folder, 0)));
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
