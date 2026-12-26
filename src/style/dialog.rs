//! Bounded file review content. GTK owns the response buttons, default
//! activation, focus chain and Escape handling outside the scrolling body.
use gtk::prelude::*;

pub(crate) fn body(dialog: &impl IsA<gtk::Dialog>, width: i32) -> gtk::Box {
    let dialog = dialog.as_ref();
    dialog.add_css_class("od-review");
    dialog.set_resizable(true);
    dialog.set_default_width(width);
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_start(16)
        .margin_end(16)
        .margin_top(12)
        .margin_bottom(12)
        .build();
    let viewport = gtk::Viewport::builder()
        .child(&body)
        .scroll_to_focus(true)
        .build();
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .max_content_height(280)
        .propagate_natural_height(true)
        .vexpand(true)
        .child(&viewport)
        .build();
    dialog.content_area().append(&scroll);
    body
}

pub(crate) fn details(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .build()
}

// Keep GTK's accessible names and mnemonics. A non-wrapping check label
// alone can exceed the screen width with large or translated text.
pub(crate) fn wrap_check(check: &gtk::CheckButton) {
    if let Some(label) = check.last_child().and_downcast::<gtk::Label>() {
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    }
}

pub(crate) fn button(
    dialog: &impl IsA<gtk::Dialog>,
    text: &str,
    response: gtk::ResponseType,
) -> gtk::Widget {
    let button = dialog.add_button(text, response);
    wrap_button(&button);
    button
}

pub(crate) fn wrap_button(button: &gtk::Widget) {
    if let Some(label) = button.first_child().and_downcast::<gtk::Label>() {
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_justify(gtk::Justification::Center);
    }
}

pub(crate) fn cancel(dialog: &impl IsA<gtk::Dialog>, text: &str) {
    let cancel = button(dialog, text, gtk::ResponseType::Cancel);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    cancel.grab_focus();
}

// SelectFolder alone can still bind insensitive regular files. The GTK 4.22
// fallback then tries to export their raw Unix names as UTF-8 over AT-SPI.
// Filter before binding. Keep the native chooser and the actual GFile paths.
pub(crate) fn folders_only(chooser: &gtk::FileChooserNative) {
    debug_assert_eq!(chooser.action(), gtk::FileChooserAction::SelectFolder);
    let folders = gtk::FileFilter::new();
    folders.set_name(Some(&crate::i18n::tr("Folders")));
    folders.add_mime_type("inode/directory");
    chooser.set_filter(&folders);
}
