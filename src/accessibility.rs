//! Typed wrappers for the GTK 4.0 accessibility properties we use.
use gtk::{glib, prelude::*};

// These GTK 4.0 functions are exposed by gtk4-rs only with its GTK 4.10
// Accessible interface bindings. Keep the existing runtime minimum.
unsafe extern "C" {
    fn gtk_accessible_update_relation(
        widget: *mut gtk::ffi::GtkAccessible,
        first: gtk::ffi::GtkAccessibleRelation,
        ...
    );
    fn gtk_accessible_reset_relation(
        widget: *mut gtk::ffi::GtkAccessible,
        relation: gtk::ffi::GtkAccessibleRelation,
    );
    #[cfg(test)]
    fn gtk_test_accessible_has_relation(
        widget: *mut gtk::ffi::GtkAccessible,
        relation: gtk::ffi::GtkAccessibleRelation,
    ) -> glib::ffi::gboolean;
    #[cfg(test)]
    fn gtk_test_accessible_has_property(
        widget: *mut gtk::ffi::GtkAccessible,
        property: gtk::ffi::GtkAccessibleProperty,
    ) -> glib::ffi::gboolean;
    fn gtk_accessible_update_property(
        widget: *mut gtk::ffi::GtkAccessible,
        first: gtk::ffi::GtkAccessibleProperty,
        ...
    );
}

// Picker focus stays in the search field while arrow keys move the list
// selection. Expose the list and its current result to assistive technology.
pub(crate) fn picker_results(search: &gtk::SearchEntry, list: &gtk::ListBox) {
    // SAFETY: Both widgets implement GtkAccessible. CONTROLS takes a
    // NULL-terminated list of accessible pointers, then -1 ends the call.
    unsafe {
        gtk_accessible_update_relation(
            search.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_RELATION_CONTROLS,
            list.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
            std::ptr::null::<gtk::ffi::GtkAccessible>(),
            -1i32,
        );
    }
}

pub(crate) fn picker_selection(search: &gtk::SearchEntry, row: Option<&gtk::ListBoxRow>) {
    let relation = gtk::ffi::GTK_ACCESSIBLE_RELATION_ACTIVE_DESCENDANT;
    // SAFETY: Both widgets implement GtkAccessible. ACTIVE_DESCENDANT takes
    // exactly one accessible pointer. Clear the relation for empty searches.
    unsafe {
        if let Some(row) = row {
            gtk_accessible_update_relation(
                search.as_ptr().cast(),
                relation,
                row.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
                -1i32,
            );
        } else {
            gtk_accessible_reset_relation(search.as_ptr().cast(), relation);
        }
    }
}

#[cfg(test)]
pub(crate) fn has_picker_selection(search: &gtk::SearchEntry) -> bool {
    // SAFETY: GtkSearchEntry implements GtkAccessible and is borrowed here.
    unsafe {
        gtk_test_accessible_has_relation(
            search.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_RELATION_ACTIVE_DESCENDANT,
        ) != 0
    }
}

#[cfg(test)]
pub(crate) fn has_direct_label(widget: &gtk::Widget) -> bool {
    // SAFETY: GtkWidget implements GtkAccessible and is borrowed for this call.
    unsafe {
        gtk_test_accessible_has_property(
            widget.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_LABEL,
        ) != 0
            && gtk_test_accessible_has_relation(
                widget.as_ptr().cast(),
                gtk::ffi::GTK_ACCESSIBLE_RELATION_LABELLED_BY,
            ) == 0
    }
}

pub(crate) fn set_menu_label(widget: &gtk::Widget, name: &str) {
    set_label(widget, name);
    // The model button's internal presentation label can take precedence
    // over its explicit name and return an empty string through AT-SPI.
    // SAFETY: GtkWidget implements GtkAccessible. Only the redundant
    // labelled-by relation on this static menu item is cleared.
    unsafe {
        gtk_accessible_reset_relation(
            widget.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_RELATION_LABELLED_BY,
        );
    }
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
