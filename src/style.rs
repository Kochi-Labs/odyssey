use crate::i18n::mark;
use std::cell::{Cell, OnceCell};

use gtk::{gdk, glib, prelude::*};

pub(crate) mod dialog;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Scheme {
    #[default]
    System,
    Light,
    Dark,
    Burgundy,
}

// The indices are shared with folder_style::COLORS and persisted in v3.
// Darken bright hues such as yellow for selected rows with white labels.
pub(crate) const ACCENTS: [&str; 10] = [
    "#0867d5", "#00736f", "#26733c", "#916400", "#ad5000", "#bd3339", "#b02770", "#7445bf",
    "#555f70", "#ad1847",
];
pub(crate) const BURGUNDY_INDEX: u8 = 9;
pub(crate) const BACKGROUNDS: [&str; 7] = [
    mark("Plain"),
    mark("Tinted"),
    mark("Fade"),
    mark("Aurora"),
    mark("Warm"),
    mark("Cool"),
    mark("Glass"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Palette {
    pub accent: u8,
    pub background: u8,
}

impl Palette {
    fn css(self, scheme: Scheme) -> String {
        let mut css = match scheme {
            Scheme::System => String::new(),
            Scheme::Dark => [DARK, SURFACES].concat(),
            Scheme::Light => [LIGHT, SURFACES].concat(),
            Scheme::Burgundy => [BURGUNDY, SURFACES].concat(),
        };
        if scheme == Scheme::Burgundy && self.accent == BURGUNDY_INDEX {
            css.push_str(&format!(
                "@define-color od_selected {};\n@define-color od_accent #ff92ae;\n",
                ACCENTS[usize::from(self.accent)]
            ));
        } else if self.accent != 0 {
            let color = ACCENTS[self.accent as usize];
            css.push_str(&format!(
                "@define-color od_selected {color};\n\
                 @define-color od_accent mix(@theme_fg_color, {color}, 0.50);\n"
            ));
        }
        if self.background != 0 {
            let fill = self.fill();
            css.push_str(&format!(
                ".odyssey-window:not(.od-strong) .odyssey-main gridview, \
                 .odyssey-window:not(.od-strong) listview.odyssey-list {{ background: {fill}; }}"
            ));
        }
        if self.background == 6 {
            // Static highlights rather than a compositor blur or animation.
            css.push_str(r#"
.odyssey-window:not(.od-strong) .odyssey-toolbar {
 background: linear-gradient(115deg, mix(@od_surface, @od_selected, 0.14), @od_surface 48%, mix(@od_surface, #40c8ba, 0.12));
 box-shadow: inset 0 1px alpha(white, 0.19);
}
.odyssey-window:not(.od-strong) .odyssey-location {
 background: alpha(@od_surface, 0.68);
 box-shadow: inset 0 0 0 1px alpha(@od_ink, 0.13), inset 0 1px alpha(white, 0.18);
}
.odyssey-window:not(.od-strong) .odyssey-sidebar {
 background: linear-gradient(160deg, mix(@od_rail, @od_selected, 0.13), @od_rail 55%, mix(@od_rail, #37b6ac, 0.11));
 box-shadow: inset -1px 0 alpha(white, 0.10);
}
"#);
        }
        for index in 0..BACKGROUNDS.len() {
            let fill = Self {
                background: index as u8,
                ..self
            }
            .fill();
            css.push_str(&format!(
                ".odyssey-window:not(.od-strong) .odyssey-main .od-pane-{index} gridview, \
                 .odyssey-window:not(.od-strong) .odyssey-main .od-pane-{index} listview.odyssey-list, \
                 window.dialog .od-folder-sample.od-pane-{index} {{ background: {fill}; }}"
            ));
        }
        css
    }

    pub(crate) fn fill(self) -> &'static str {
        match self.background {
            1 => "mix(@od_surface, @od_selected, 0.095)",
            2 => "linear-gradient(to bottom, mix(@od_surface, @od_selected, 0.15), @od_surface)",
            3 => {
                "linear-gradient(135deg, mix(@od_surface, @od_selected, 0.15), @od_surface 55%, mix(@od_surface, #29b5b0, 0.13))"
            }
            4 => "mix(@od_surface, #db9c50, 0.11)",
            5 => "mix(@od_surface, #759fcf, 0.12)",
            6 => {
                "linear-gradient(125deg, mix(@od_surface, @od_selected, 0.11), mix(@od_surface, white, 0.04) 39%, @od_surface 63%, mix(@od_surface, #56bcca, 0.12))"
            }
            _ => "@od_surface",
        }
    }
}

// Themes may resolve GTK's symbolic colors and the user's color-scheme media
// queries independently. Keep menu contents, text and controls on one palette.
const DARK: &str = r#"
@define-color theme_base_color #1e1f22;
@define-color theme_bg_color #2a2b2f;
@define-color theme_fg_color #f0f1f4;
@define-color accent_color #83bcff;
"#;
const BURGUNDY: &str = r#"
@define-color theme_base_color #201a1f;
@define-color theme_bg_color #32242d;
@define-color theme_fg_color #fff7f8;
@define-color accent_color @od_accent;
@define-color accent_bg_color @od_selected;
@define-color accent_fg_color white;
.odyssey-window scrollbar, .odyssey-window scrollbar trough,
.odyssey-window paned > separator { background: @od_rail; }
.odyssey-window scrollbar slider { background: alpha(@od_ink, 0.42); border-color: transparent; }
.odyssey-window scrollbar slider:hover { background: @od_accent; }
.odyssey-window button.toggle.text-button:not(.flat) {
    color: @od_ink;
    background: @od_soft;
    border-color: @od_line;
    text-shadow: none;
    box-shadow: none;
}
.odyssey-window button.toggle.text-button:not(.flat):hover { background: alpha(@od_accent, 0.2); }
.odyssey-window button.toggle.text-button:not(.flat):checked {
    background: @od_selected;
    color: white;
}
.odyssey-window entry:focus-within { outline-color: @od_accent; }
"#;
const LIGHT: &str = r#"
@define-color theme_base_color #ffffff;
@define-color theme_bg_color #f4f5f8;
@define-color theme_fg_color #1d1e22;
@define-color accent_color #0764cf;
"#;
const SURFACES: &str = r#"
@define-color theme_text_color @theme_fg_color;
@define-color window_bg_color @theme_bg_color;
@define-color window_fg_color @theme_fg_color;
@define-color headerbar_bg_color @theme_bg_color;
@define-color headerbar_backdrop_color @theme_bg_color;
@define-color headerbar_fg_color @theme_fg_color;
@define-color view_bg_color @theme_base_color;
@define-color view_fg_color @theme_fg_color;
@define-color card_bg_color @theme_base_color;
@define-color card_fg_color @theme_fg_color;
@define-color dialog_bg_color @od_panel;
@define-color dialog_fg_color @theme_fg_color;
@define-color popover_bg_color @od_panel;
@define-color popover_fg_color @theme_fg_color;
@define-color secondary_sidebar_bg_color @od_panel;
@define-color secondary_sidebar_fg_color @theme_fg_color;
@define-color sidebar_bg_color @theme_bg_color;
@define-color sidebar_fg_color @theme_fg_color;
window.dialog, window.dialog headerbar, popover.background > contents, popover.background > arrow {
    background: @od_panel;
    color: @od_ink;
}
popover.menu modelbutton.flat > *, window.dialog list.od-picker row:selected label,
window.dialog searchentry > text { color: inherit; }
popover.menu modelbutton.flat:hover:not(:disabled),
popover.menu modelbutton.flat:focus-visible:not(:disabled) {
    background: @od_selected;
    color: white;
}
gridview.view, listview.view, treeview.view, textview, textview > text,
list:not(.odyssey-bookmarks), entry, window.dialog searchentry {
    color: @od_ink;
    background-color: @od_surface;
}
window.dialog button:not(.flat):not(.suggested-action):not(.destructive-action):not(:checked),
popover button:not(.flat):not(.suggested-action):not(.destructive-action):not(:checked) {
    color: @od_ink;
    background: alpha(@od_ink, 0.09);
    text-shadow: none;
}
window.dialog button:not(.flat):not(.suggested-action):not(.destructive-action):hover:not(:disabled),
popover button:not(.flat):not(.suggested-action):not(.destructive-action):hover:not(:disabled) {
    background: alpha(@od_ink, 0.15);
}
window.dialog button.flat, popover button.flat { color: @od_ink; }
.od-path-bar menubutton > button {
    color: @od_ink;
    background: transparent;
    box-shadow: none;
    text-shadow: none;
}
.od-path-bar menubutton > button:hover, .od-path-bar menubutton > button:checked {
    background: alpha(@od_ink, 0.1);
}
.od-path-bar menubutton > button *,
window.dialog button.text-button *, popover button.text-button * {
    color: inherit;
}
window.dialog button:disabled, popover button:disabled { opacity: 0.52; }
dropdown popover listview > row:selected, window.dialog list.od-picker row:selected {
    color: white;
    background: @od_selected;
}
"#;

thread_local! {
    static OVERRIDE: Cell<Scheme> = const { Cell::new(Scheme::System) };
    static COLORS: Cell<Palette> = Cell::default();
    static ACTIVE: Cell<Option<(Scheme, Palette)>> = const { Cell::new(None) };
    static PALETTE: gtk::CssProvider = gtk::CssProvider::new();
}

pub(crate) fn scheme() -> Scheme {
    OVERRIDE.get()
}

pub(crate) fn palette() -> Palette {
    COLORS.get()
}

pub(crate) fn set_palette(scheme: Scheme, palette: Palette) {
    OVERRIDE.set(scheme);
    COLORS.set(palette);
    if let Some(settings) = gtk::Settings::default() {
        refresh_palette(&settings);
    }
}

pub(crate) fn desktop_scheme(settings: &gtk::Settings, requested: Scheme) -> (Scheme, bool) {
    // GTK 4.20 added the interface properties. Retain the older GTK fallback.
    let prefers = |property: &str, nick: &str| {
        settings.has_property(property)
            && glib::EnumValue::from_value(&settings.property_value(property))
                .is_some_and(|(_, value)| value.nick() == nick)
    };
    let theme = settings.gtk_theme_name().unwrap_or_default();
    let high_contrast = matches!(theme.as_str(), "HighContrast" | "HighContrastInverse")
        || prefers("gtk-interface-contrast", "more");
    let effective = if high_contrast {
        Scheme::System
    } else if requested != Scheme::System {
        requested
    } else if prefers("gtk-interface-color-scheme", "light") {
        Scheme::Light
    } else if prefers("gtk-interface-color-scheme", "dark")
        || settings.is_gtk_application_prefer_dark_theme()
        || theme.to_ascii_lowercase().ends_with("dark")
        || std::env::var("GTK_THEME").is_ok_and(|s| s.to_ascii_lowercase().ends_with("dark"))
    {
        Scheme::Dark
    } else {
        Scheme::System
    };
    (effective, high_contrast)
}

fn refresh_palette(settings: &gtk::Settings) {
    let (effective, high_contrast) = desktop_scheme(settings, scheme());
    let colors = if high_contrast {
        Palette::default()
    } else {
        palette()
    };
    let next = Some((effective, colors));
    if ACTIVE.replace(next) != next {
        PALETTE.with(|provider| provider.load_from_data(&colors.css(effective)));
    }
}

// Both surfaces derive from the desktop palette so light and dark themes share the layout.
const STYLESHEET: &str = r#"
@define-color od_surface @theme_base_color;
@define-color od_ink @theme_fg_color;
@define-color od_rail mix(@theme_bg_color, @theme_base_color, 0.12);
@define-color od_line alpha(@theme_fg_color, 0.12);
@define-color od_soft mix(@theme_base_color, @theme_fg_color, 0.075);
@define-color od_accent mix(@theme_fg_color, #007aff, 0.78);
@define-color od_selected #0867d5;
@define-color od_panel mix(@theme_base_color, @theme_bg_color, 0.68);

/* Keep native popover placement, keyboard navigation and focus rings. */
popover.background > contents {
    background: @od_panel;
    color: @od_ink;
    border: 1px solid alpha(@od_ink, 0.17);
    border-radius: 12px;
    box-shadow: 0 4px 12px alpha(black, 0.18);
}
popover.background > arrow { background: @od_panel; border-color: alpha(@od_ink, 0.17); }
popover.menu > contents { padding: 5px; }
popover.menu modelbutton.flat, dropdown popover listview > row {
    min-height: 25px;
    padding: 1px 8px;
    border-radius: 6px;
}
popover.menu modelbutton.flat:disabled { color: alpha(@od_ink, 0.47); }
popover.menu modelbutton.flat:hover:not(:disabled),
popover.menu modelbutton.flat:focus-visible:not(:disabled),
dropdown popover listview > row:selected {
    background: @od_selected;
    color: white;
}
popover.menu modelbutton accelerator { color: inherit; opacity: 0.82; }
popover.menu modelbutton accelerator:dir(ltr) { margin-left: 18px; }
popover.menu modelbutton accelerator:dir(rtl) { margin-right: 18px; }
.odyssey-toolbar menubutton.odyssey-operations-active > button { color: @od_accent; }
.odyssey-toolbar menubutton.odyssey-operations-warning > button { color: mix(@od_ink, #ed8500, 0.80); }
popover.menu separator { margin: 4px 7px; background: @od_line; min-height: 1px; }
window.dialog, window.dialog headerbar {
    background: @od_panel;
    color: @od_ink;
}
window.dialog headerbar { border-bottom: 1px solid @od_line; box-shadow: none; }
window.dialog list.od-picker { padding: 4px; border-radius: 9px; }
window.dialog list.od-picker row { border-radius: 6px; }
window.dialog list.od-picker row:selected .dim-label { opacity: 0.9; }
window.dialog list.od-picker row:focus-visible,
window.dialog button:focus-visible, window.dialog checkbutton:focus-visible,
popover button:focus-visible, popover checkbutton:focus-visible {
    outline: 2px solid currentColor;
    outline-offset: -2px;
}
window.dialog entry, window.dialog dropdown > button, window.dialog button,
popover:not(.menu) entry, popover:not(.menu) button { border-radius: 7px; }
window.dialog .dialog-action-area > button {
    padding: 4px 14px;
    min-height: 22px;
    font-weight: 500;
}
window.dialog .dialog-action-area { margin: 0 12px 12px; }
window.dialog .dialog-action-area button + button { margin-left: 8px; }
window.dialog.od-review .dialog-action-area > button { padding: 6px 8px; }
window.dialog.od-review .dialog-action-area button + button:dir(rtl) { margin-left: 0; margin-right: 8px; }
window.dialog .dialog-action-area button.suggested-action:not(:disabled) {
    background: @od_selected;
    color: white;
}
window.dialog button.od-swatch {
    min-width: 29px;
    min-height: 29px;
    padding: 0;
    border: none;
    background: transparent;
    box-shadow: none;
}
window.dialog button.od-swatch:hover { background: alpha(@od_ink, 0.09); }
window.dialog button.od-swatch:checked {
    box-shadow: inset 0 0 0 2px @od_ink;
}
window.dialog button.od-preset {
    padding: 6px 2px;
    font-size: 0.92em;
}
window.dialog button.od-preset:checked {
    background: alpha(@od_selected, 0.18);
    box-shadow: inset 0 0 0 2px @od_ink;
    color: @od_ink;
}
window.dialog .od-folder-sample {
    border: 1px solid @od_line;
    border-radius: 10px;
    padding: 4px;
}
window.dialog button.od-folder-choice {
    padding: 4px;
    min-width: 24px;
    min-height: 24px;
    border-radius: 9px;
}
window.dialog button.od-folder-choice:checked {
    background: alpha(@od_selected, 0.14);
    box-shadow: inset 0 0 0 2px @od_selected;
    color: @od_ink;
}
window.dialog button.od-folder-choice:focus-visible,
window.dialog button.od-swatch:focus-visible,
window.dialog button.od-preset:focus-visible {
    outline: 2px solid @od_ink;
    outline-offset: 1px;
}

.odyssey-window, .odyssey-main, listview.odyssey-list {
    background-color: @od_surface;
    color: @od_ink;
}
/* Share the UI font across the first page. Keep headings distinct by
   weight and contrast without loading a different face for every region. */
.od-window-title { font-weight: bold; margin: 0 8px; }
.od-window-buttons { margin: 0 3px; }
button.od-window-control {
    min-width: 22px;
    min-height: 30px;
    padding: 0;
    border: 0;
    background: transparent;
    box-shadow: none;
}
.od-dot {
    min-width: 14px;
    min-height: 14px;
    font-weight: bold;
    /* Keep the decorative symbol inside the circle at large text sizes. */
    font-size: 11px;
    color: transparent;
    border-radius: 50%;
    box-shadow: inset 0 0 0 1px alpha(black, 0.11);
}
.close .od-dot { background: #ff6058; }
.minimize .od-dot { background: #ffbd44; }
.maximize .od-dot { background: #2ac840; }
.od-window-buttons:hover .od-dot, .od-window-control:focus-visible .od-dot { color: alpha(black, 0.67); }
.od-window-control:active .od-dot { opacity: 0.7; }
.od-rail-header { min-height: 54px; padding: 0 10px; }
.odyssey-view-switch, .od-navigation {
    background-color: alpha(@theme_fg_color, 0.065);
    border-radius: 9px;
    padding: 2px;
}
.odyssey-view-switch button.odyssey-tool, .od-navigation button.odyssey-tool {
    min-width: 28px;
    min-height: 26px;
    border-radius: 7px;
}
.odyssey-view-switch button.odyssey-tool:checked {
    background: mix(@od_surface, white, 0.15);
    box-shadow: 0 1px 3px alpha(black, 0.26), inset 0 0 0 1px alpha(@od_ink, 0.06);
    color: @od_ink;
}
.od-column-mode .odyssey-view-switch button.odyssey-tool:checked:not(.od-columns-button) {
    background: transparent;
    box-shadow: none;
}
.od-navigation button.odyssey-tool { min-width: 31px; }
.od-navigation button + button { box-shadow: -1px 0 @od_line; }
.od-path-bar {
    background: mix(@od_surface, @od_rail, 0.48);
    padding: 0 10px;
}
.od-path-bar button.odyssey-tool { min-height: 24px; min-width: 24px; }
.od-library-actions button { padding: 4px 9px; border-radius: 7px; font-size: 0.9em; }
.od-path-bar menubutton > button { min-height: 22px; min-width: 22px; padding: 2px 5px; background: transparent; border: none; box-shadow: none; border-radius: 6px; }
.od-path-bar menubutton > button:hover { background: @od_soft; }
button.odyssey-place.odyssey-unavailable { opacity: 0.52; }
.odyssey-tabs > header { background: @od_rail; border-color: @od_line; }
.odyssey-tabs > header tab { color: alpha(@od_ink, 0.78); }
.odyssey-tabs > header tab:checked {
    background: @od_surface;
    color: @od_ink;
    box-shadow: inset 0 -3px @od_accent;
}
.odyssey-columns { background-color: @od_line; }
.odyssey-columns .focused-column .odyssey-location { background: alpha(@od_accent, 0.09); }
.odyssey-columns .focused-column .odyssey-folder-title { color: @od_accent; }
.odyssey-split .odyssey-main { border-top: 3px solid transparent; }
.odyssey-split .focused-column .odyssey-main { border-top-color: @od_accent; }
.odyssey-sidebar {
    background: linear-gradient(to bottom, @od_rail, mix(@od_rail, @od_ink, 0.026));
    border-right: 1px solid @od_line;
}
.od-tint-sidebar:not(.od-strong) .odyssey-sidebar {
    background: linear-gradient(to bottom, mix(@od_rail, @od_selected, 0.14), mix(@od_rail, @od_selected, 0.05));
}
.odyssey-storage {
    padding: 10px 14px 12px;
    border-top: 1px solid @od_line;
    color: @od_ink;
    font-size: 0.92em;
}
.odyssey-storage progressbar { margin-top: 5px; }
.odyssey-storage trough, .odyssey-storage progress {
    min-width: 0;
    min-height: 5px;
    border-radius: 4px;
    background: @od_line;
}
.odyssey-storage progress { background: @od_accent; }
.odyssey-bookmarks { background: transparent; }
.odyssey-bookmarks > row { padding: 0; }
.odyssey-section-label {
    font-weight: bold;
    color: alpha(@od_ink, 0.64);
    margin-top: 5px;
}
.odyssey-file-headings {
    font-weight: bold;
    color: alpha(@od_ink, 0.80);
}
button.odyssey-place, button.odyssey-tool,
.odyssey-toolbar menubutton > button, .odyssey-footer menubutton > button {
    background: transparent;
    color: @od_ink;
    box-shadow: none;
    border: 0;
    border-radius: 7px;
}
button.odyssey-place {
    padding: 5px 9px;
    font-weight: 400;
    font-size: 1em;
    min-height: 20px;
}
button.odyssey-place:hover, button.odyssey-tool:hover,
.odyssey-toolbar menubutton > button:hover, .odyssey-footer menubutton > button:hover {
    background: @od_soft;
}
button.odyssey-place.current {
    background: alpha(@od_ink, 0.095);
    color: @od_ink;
    font-weight: bold;
}
button.odyssey-tool:checked,
.odyssey-toolbar menubutton > button:checked, .odyssey-footer menubutton > button:checked {
    color: @od_ink;
    background: alpha(@od_accent, 0.17);
}
button.odyssey-place .odyssey-symbolic { color: alpha(@od_ink, 0.86); }
button.odyssey-tool:checked image { color: @od_accent; }
button.odyssey-tool, .odyssey-toolbar menubutton > button {
    min-width: 30px;
    min-height: 30px;
    padding: 2px;
}
.odyssey-toolbar menubutton > button.text-button { padding: 2px 8px; }
button.odyssey-tool:disabled, .odyssey-toolbar menubutton:disabled > button { color: alpha(@od_ink, 0.34); }
.odyssey-toolbar {
    background: linear-gradient(to bottom, @od_surface, mix(@od_surface, @od_rail, 0.72));
    min-height: 53px;
    border-bottom: 1px solid @od_line;
    box-shadow: none;
}
.odyssey-location {
    border-radius: 9px;
    padding: 3px 6px;
}
.odyssey-path link, .odyssey-path link:visited {
    color: alpha(@od_ink, 0.72);
    text-decoration-line: none;
}
.odyssey-path link:hover { color: @od_accent; text-decoration-line: underline; }
.odyssey-selection-count { color: @od_accent; font-weight: bold; }
.odyssey-footer { min-height: 27px; background-color: mix(@od_surface, @od_rail, 0.48); }
.odyssey-footer .od-zoom button.odyssey-tool {
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    color: alpha(@od_ink, 0.82);
}
.odyssey-footer .od-zoom button:disabled { color: alpha(@od_ink, 0.36); }
.od-zoom scale { padding: 4px 7px; }
.od-zoom scale trough, .od-zoom scale highlight {
    min-height: 4px;
    border: 0;
    background: alpha(@od_ink, 0.23);
    border-radius: 4px;
}
.od-zoom scale highlight { min-width: 0; margin: 0; padding: 0; background: @od_accent; }
.od-zoom scale slider {
    min-height: 12px;
    min-width: 12px;
    margin: -5px;
    border: 1px solid alpha(black, 0.18);
    border-radius: 50%;
    background: white;
    box-shadow: 0 1px 3px alpha(black, 0.23);
}
.od-zoom scale slider:hover { background: mix(white, @od_accent, 0.15); }
.odyssey-status { color: alpha(@od_ink, 0.80); }
.odyssey-file-headings {
    background-color: transparent;
    border-bottom: 1px solid @od_line;
    margin-bottom: 4px;
}
/* Repaint the entire cell when columns shift. Cairo can otherwise
   leave the top edge of a glyph behind after a narrow resize. */
.odyssey-file-headings > * { background-color: @od_surface; }
.odyssey-file-headings > button {
    padding: 0;
    min-height: 30px;
    border: 0;
    border-radius: 5px;
    color: inherit;
    font: inherit;
}
.odyssey-file-headings > button:hover { background: @od_soft; }
listview.odyssey-list > row {
    border-radius: 6px;
    padding: 0;
    color: @od_ink;
}
listview.odyssey-list > row:nth-child(even) { background-color: alpha(@od_ink, 0.04); }
.od-plain-rows listview.odyssey-list > row:nth-child(even):not(:selected):not(:hover) {
    background-color: transparent;
}
listview.odyssey-list > row:hover { background-color: @od_soft; }
listview.odyssey-list > row:selected {
    background-color: @od_selected;
    color: white;
}
.odyssey-main gridview > child { border-radius: 9px; background: transparent; padding: 1px; margin: 1px; }
.odyssey-main gridview > child:selected { background: transparent; color: @od_ink; }
.odyssey-main gridview .odyssey-file-icon { border-radius: 9px; padding: 3px; }
.odyssey-main gridview .od-page-preview { -gtk-icon-shadow: 0 1px 2px alpha(black, 0.28); }
.odyssey-main gridview > rubberband, .odyssey-main listview.odyssey-list > rubberband {
    background-color: alpha(@od_accent, 0.16);
    border: 1px solid @od_accent;
    border-radius: 3px;
}
.odyssey-main gridview > child:hover .odyssey-file-icon { background: @od_soft; }
.odyssey-main gridview > child:selected .odyssey-file-icon { background: alpha(@od_ink, 0.14); }
.od-grid-name {
    font-size: 0.93em;
    border-radius: 5px;
    padding: 2px 4px;
}
.odyssey-main gridview > child:selected .od-grid-name { color: white; background: @od_selected; }
listview.odyssey-list > row:focus-visible, .odyssey-main gridview > child:focus-visible,
button.odyssey-tool:focus-visible, button.odyssey-place:focus-visible,
.odyssey-file-headings > button:focus-visible,
.odyssey-toolbar menubutton > button:focus-visible, .odyssey-footer menubutton > button:focus-visible {
    outline: 2px solid currentColor;
    outline-offset: -2px;
}
.odyssey-group-heading { color: @od_accent; border-bottom: 1px solid @od_line; padding: 8px 6px 7px; }
.odyssey-file-detail { color: alpha(@od_ink, 0.72); }
listview.odyssey-list > row:selected .odyssey-file-detail { color: alpha(white, 0.90); }
listview.odyssey-list > row:selected .odyssey-file-icon { color: white; }
.odyssey-file-icon { color: alpha(@od_ink, 0.83); }
.odyssey-folder-icon { color: @od_accent; }
.od-reduce-motion * { transition: none; }
.od-bold .odyssey-file-name, .od-bold .od-grid-name { font-weight: bold; }
.od-large listview.odyssey-list, .od-large gridview { font-size: 115%; }
.od-roomy listview.odyssey-list > row { padding: 4px 0; }
.od-lines listview.odyssey-list > row { border-bottom: 1px solid alpha(@od_ink,0.24); }
.od-strong .odyssey-path link, .od-strong .odyssey-path link:visited,
.od-strong .odyssey-path, .od-strong .odyssey-file-detail, .od-strong .odyssey-status,
.od-strong .odyssey-file-headings, .od-strong .odyssey-section-label,
.od-strong .odyssey-file-icon, .od-strong .odyssey-group-heading,
.od-strong .odyssey-columns .focused-column .odyssey-folder-title,
.od-strong .odyssey-selection-count, .od-strong .odyssey-tabs > header tab { color: @od_ink; }
.od-strong listview.odyssey-list > row:selected, .od-strong .odyssey-main gridview > child:selected {
    background: @theme_selected_bg_color;
    color: @theme_selected_fg_color;
    box-shadow: inset 0 0 0 2px currentColor;
}
.od-strong listview.odyssey-list > row:selected *,
.od-strong .odyssey-main gridview > child:selected .od-grid-name,
.od-strong .odyssey-main gridview > child:selected .odyssey-file-icon { color: inherit; background: transparent; }
.od-strong listview.odyssey-list > row:selected:focus-visible,
.od-strong gridview > child:selected:focus-visible {
    outline: 2px dashed currentColor;
    outline-offset: -5px;
}
"#;

pub(super) fn install() {
    thread_local! { static INSTALLED: OnceCell<()> = const { OnceCell::new() }; }
    INSTALLED.with(|installed| {
        installed.get_or_init(|| {
            let provider = gtk::CssProvider::new();
            provider.load_from_data(STYLESHEET);
            gtk::style_context_add_provider_for_display(
                &gdk::Display::default().expect("GTK has an active display"),
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            // Only the palette needs precedence over user CSS declaring
            // contradictory popover colors. Never modify the desktop theme.
            PALETTE.with(|palette| {
                gtk::style_context_add_provider_for_display(
                    &gdk::Display::default().expect("GTK has an active display"),
                    palette,
                    gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
                );
            });
            let settings = gtk::Settings::default().expect("GTK has an active display");
            refresh_palette(&settings);
            for property in [
                "gtk-interface-color-scheme",
                "gtk-application-prefer-dark-theme",
                "gtk-theme-name",
                "gtk-interface-contrast",
            ] {
                if settings.has_property(property) {
                    settings.connect_notify_local(Some(property), |settings, _| {
                        refresh_palette(settings)
                    });
                }
            }
        });
    });
}
