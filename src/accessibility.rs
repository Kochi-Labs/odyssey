//! Typed wrappers for the GTK 4.0 accessibility properties we use.
use gtk::{glib, prelude::*};

// This GTK 4.0 function is exposed by gtk4-rs only with its GTK 4.10
// Accessible interface bindings. Keep the existing runtime minimum.
unsafe extern "C" {
    fn gtk_accessible_update_property(
        widget: *mut gtk::ffi::GtkAccessible,
        first: gtk::ffi::GtkAccessibleProperty,
        ...
    );
}

pub(crate) fn slider_pixels(scale: &gtk::Scale, size: i32) {
    let value = glib::GString::from(format!("{size} px"));
    // SAFETY: GtkScale implements GtkAccessible. VALUE_TEXT takes a NUL-terminated
    // string, copied during the call. The -1 ends the property list.
    unsafe {
        gtk_accessible_update_property(
            scale.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_VALUE_TEXT,
            value.as_ptr(),
            -1i32,
        );
    }
}

pub(crate) fn set_sort_accessibility(
    button: &gtk::Button,
    name: &str,
    direction: gtk::AccessibleSort,
) {
    use glib::translate::IntoGlib;
    let name = glib::GString::from(name);
    // SAFETY: GtkButton implements GtkAccessible. Each property is followed
    // by its expected C type (NUL-terminated string or enum), then -1.
    unsafe {
        gtk_accessible_update_property(
            button.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_LABEL,
            name.as_ptr(),
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_SORT,
            direction.into_glib(),
            -1i32,
        );
    }
}

pub(crate) fn set_label(widget: &gtk::Widget, label: &str) {
    let label = glib::GString::from(label);
    // SAFETY: GtkWidget implements GtkAccessible. GTK copies the label
    // from the NUL-terminated string before returning. -1 ends the list.
    unsafe {
        gtk_accessible_update_property(
            widget.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_LABEL,
            label.as_ptr(),
            -1i32,
        );
    }
}
