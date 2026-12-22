use std::cell::OnceCell;

use gtk::gdk;

// Both surfaces derive from the desktop palette so light and dark themes share the layout.
const STYLESHEET: &str = r#"
@define-color od_surface @theme_base_color;
@define-color od_ink @theme_fg_color;
@define-color od_rail mix(@theme_bg_color, @theme_base_color, 0.25);
@define-color od_line alpha(@theme_fg_color, 0.12);
@define-color od_soft mix(@theme_base_color, @theme_fg_color, 0.075);
@define-color od_accent mix(@theme_fg_color, #188b82, 0.72);

.odyssey-window, .odyssey-main, listview.odyssey-list {
    background-color: @od_surface;
    color: @od_ink;
}
.odyssey-columns { background-color: @od_line; }
.odyssey-columns .focused-column .odyssey-folder-title { color: @od_accent; }
.odyssey-split .odyssey-main { border-top: 3px solid transparent; }
.odyssey-split .focused-column .odyssey-main { border-top-color: @od_accent; }
.odyssey-sidebar {
    background-color: @od_rail;
    border-right: 1px solid @od_line;
}
.odyssey-bookmarks { background: transparent; }
.odyssey-bookmarks > row { padding: 0; }
.odyssey-section-label, .odyssey-file-headings {
    color: alpha(@od_ink, 0.86);
}
button.odyssey-place, button.odyssey-tool {
    background: transparent;
    color: @od_ink;
    box-shadow: none;
    border: 0;
    border-radius: 7px;
}
button.odyssey-place {
    padding: 7px 10px;
    min-height: 19px;
}
button.odyssey-place:hover, button.odyssey-tool:hover {
    background: @od_soft;
}
button.odyssey-place.current, button.odyssey-tool:checked {
    color: @od_ink;
    background: alpha(@od_accent, 0.17);
}
button.odyssey-place.current image, button.odyssey-tool:checked image { color: @od_accent; }
button.odyssey-tool {
    min-width: 30px;
    min-height: 30px;
    padding: 2px;
}
button.odyssey-tool:disabled { color: alpha(@od_ink, 0.34); }
.odyssey-toolbar {
    background: @od_surface;
    border-bottom: 1px solid @od_line;
    box-shadow: none;
}
.odyssey-folder-title { font-size: 1.85em; }
.odyssey-path, .odyssey-status { color: alpha(@od_ink, 0.73); }
.odyssey-file-headings {
    background-color: mix(@od_surface, @od_rail, 0.68);
    border-radius: 6px;
}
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
listview.odyssey-list > row:hover { background-color: @od_soft; }
listview.odyssey-list > row:selected {
    background-color: alpha(@od_accent, 0.17);
    color: @od_ink;
}
.odyssey-group-heading { color: @od_accent; border-bottom: 1px solid @od_line; padding: 8px 6px 7px; }
.odyssey-file-detail { color: alpha(@od_ink, 0.72); }
.odyssey-file-icon { color: alpha(@od_ink, 0.72); }
.odyssey-folder-icon { color: @od_accent; }
.od-large listview.odyssey-list, .od-large gridview { font-size: 115%; }
.od-roomy listview.odyssey-list > row { padding: 4px 0; }
.od-lines listview.odyssey-list > row { border-bottom: 1px solid alpha(@od_ink,0.24); }
.od-contrast .odyssey-path, .od-contrast .odyssey-file-detail, .od-contrast .odyssey-status,
.od-contrast .odyssey-file-headings, .od-contrast .odyssey-section-label { color: @od_ink; }
.od-contrast listview.odyssey-list > row:selected, .od-contrast gridview > child:selected {
    outline: 2px solid currentColor;
    outline-offset: -2px;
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
        });
    });
}
