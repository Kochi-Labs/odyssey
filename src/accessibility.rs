//! Typed wrappers for the GTK 4.0 accessibility properties we use.
use gtk::{glib, prelude::*};

// These GTK 4.0 functions are exposed by gtk4-rs only with its GTK 4.10
// Accessible interface bindings. Keep the existing runtime minimum.
unsafe extern "C" {
    fn gtk_accessible_update_state(
        widget: *mut gtk::ffi::GtkAccessible,
        first: gtk::ffi::GtkAccessibleState,
        ...
    );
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
    #[cfg(test)]
    fn gtk_test_accessible_check_relation(
        widget: *mut gtk::ffi::GtkAccessible,
        relation: gtk::ffi::GtkAccessibleRelation,
        ...
    ) -> *mut std::ffi::c_char;
    #[cfg(test)]
    fn gtk_test_accessible_check_state(
        widget: *mut gtk::ffi::GtkAccessible,
        state: gtk::ffi::GtkAccessibleState,
        ...
    ) -> *mut std::ffi::c_char;
    fn gtk_accessible_update_property(
        widget: *mut gtk::ffi::GtkAccessible,
        first: gtk::ffi::GtkAccessibleProperty,
        ...
    );
}

// Nested PopoverMenus are separate native surfaces. Track the actual
// flyout so pointer hover and keyboard navigation report the same state.
pub(crate) fn submenu(row: &gtk::Widget, popup: &gtk::PopoverMenu) {
    fn expanded(row: &gtk::Widget, open: bool) {
        // SAFETY: GtkWidget implements GtkAccessible. EXPANDED takes an
        // optional boolean encoded as a C int, followed by the end marker.
        unsafe {
            gtk_accessible_update_state(
                row.as_ptr().cast(),
                gtk::ffi::GTK_ACCESSIBLE_STATE_EXPANDED,
                i32::from(open),
                -1i32,
            );
        }
    }
    // SAFETY: HAS_POPUP takes a C boolean followed by the end marker.
    unsafe {
        gtk_accessible_update_property(
            row.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_PROPERTY_HAS_POPUP,
            1i32,
            -1i32,
        );
    }
    expanded(row, popup.is_mapped());
    popup.connect_map(glib::clone!(
        #[weak]
        row,
        move |_| expanded(&row, true)
    ));
    popup.connect_unmap(glib::clone!(
        #[weak]
        row,
        move |_| expanded(&row, false)
    ));
}

#[cfg(test)]
#[track_caller]
pub(crate) fn assert_submenu(row: &gtk::Widget, expanded: bool) {
    // SAFETY: GTK checks the optional boolean and returns an owned
    // diagnostic on mismatch, NULL on success.
    unsafe {
        assert_ne!(
            gtk_test_accessible_has_property(
                row.as_ptr().cast(),
                gtk::ffi::GTK_ACCESSIBLE_PROPERTY_HAS_POPUP,
            ),
            0
        );
        let error: Option<glib::GString> =
            glib::translate::from_glib_full(gtk_test_accessible_check_state(
                row.as_ptr().cast(),
                gtk::ffi::GTK_ACCESSIBLE_STATE_EXPANDED,
                i32::from(expanded),
            ));
        assert!(error.is_none(), "unexpected submenu state: {error:?}");
    }
}

pub(crate) fn describe(widget: &gtk::Widget, detail: &gtk::Label) {
    // SAFETY: Both widgets implement GtkAccessible. DESCRIBED_BY takes a
    // NULL-terminated list of accessible pointers, then -1 ends the call.
    unsafe {
        gtk_accessible_update_relation(
            widget.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_RELATION_DESCRIBED_BY,
            detail.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
            std::ptr::null::<gtk::ffi::GtkAccessible>(),
            -1i32,
        );
    }
}

#[cfg(test)]
#[track_caller]
pub(crate) fn assert_described_by(widget: &gtk::Widget, detail: &gtk::Label) {
    // SAFETY: GTK compares the NULL-terminated relation on these borrowed
    // widgets, returning a newly allocated diagnostic only on mismatch.
    unsafe {
        let error: Option<glib::GString> =
            glib::translate::from_glib_full(gtk_test_accessible_check_relation(
                widget.as_ptr().cast(),
                gtk::ffi::GTK_ACCESSIBLE_RELATION_DESCRIBED_BY,
                detail.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
                std::ptr::null::<gtk::ffi::GtkAccessible>(),
            ));
        assert!(error.is_none(), "unexpected description: {error:?}");
    }
}

// Keep repeated actions (Cancel, Retry, Dismiss) identifiable by operation.
// Link to the existing labels once instead of rewriting each button's name
// or sending a new announcement for every byte-count update.
pub(crate) fn action_context(button: &gtk::Button, title: &gtk::Label, detail: &gtk::Label) {
    // SAFETY: All widgets implement GtkAccessible. DESCRIBED_BY takes a
    // NULL-terminated list of accessible pointers, then -1 ends the call.
    unsafe {
        gtk_accessible_update_relation(
            button.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_RELATION_DESCRIBED_BY,
            title.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
            detail.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
            std::ptr::null::<gtk::ffi::GtkAccessible>(),
            -1i32,
        );
    }
}

#[cfg(test)]
#[track_caller]
pub(crate) fn assert_action_context(button: &gtk::Button, title: &gtk::Label, detail: &gtk::Label) {
    // SAFETY: GTK checks the NULL-terminated label list and returns an
    // owned diagnostic on mismatch, NULL on success.
    unsafe {
        let error: Option<glib::GString> =
            glib::translate::from_glib_full(gtk_test_accessible_check_relation(
                button.as_ptr().cast(),
                gtk::ffi::GTK_ACCESSIBLE_RELATION_DESCRIBED_BY,
                title.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
                detail.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
                std::ptr::null::<gtk::ffi::GtkAccessible>(),
            ));
        assert!(error.is_none(), "unexpected operation context: {error:?}");
    }
}

// GTK puts focus and selection on the wrapper around the factory child.
// Keep its name tied to the recycled filename, independent of neighbouring
// metadata, badges and group headings.
pub(crate) fn file_row(row: &gtk::Widget, name: &gtk::Label) {
    // GTK 4.14 can leave SELECTED undefined until the first selection
    // change. Seed it when the row is named, including initially unselected
    // rows. GTK owns subsequent selection changes.
    // SAFETY: Both widgets implement GtkAccessible. SELECTED takes a C int
    // and LABELLED_BY takes a NULL-terminated list. Both end with -1.
    unsafe {
        gtk_accessible_update_state(
            row.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_STATE_SELECTED,
            i32::from(row.state_flags().contains(gtk::StateFlags::SELECTED)),
            -1i32,
        );
        gtk_accessible_update_relation(
            row.as_ptr().cast(),
            gtk::ffi::GTK_ACCESSIBLE_RELATION_LABELLED_BY,
            name.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
            std::ptr::null::<gtk::ffi::GtkAccessible>(),
            -1i32,
        );
    }
}

#[cfg(test)]
#[track_caller]
pub(crate) fn assert_file_row(row: &gtk::Widget, name: &gtk::Label, selected: bool) {
    // SAFETY: GTK checks a NULL-terminated label list and an integer boolean.
    // Each check returns an owned diagnostic on mismatch, NULL on success.
    unsafe {
        let relation: Option<glib::GString> =
            glib::translate::from_glib_full(gtk_test_accessible_check_relation(
                row.as_ptr().cast(),
                gtk::ffi::GTK_ACCESSIBLE_RELATION_LABELLED_BY,
                name.as_ptr().cast::<gtk::ffi::GtkAccessible>(),
                std::ptr::null::<gtk::ffi::GtkAccessible>(),
            ));
        assert!(relation.is_none(), "unexpected row label: {relation:?}");
        let state: Option<glib::GString> =
            glib::translate::from_glib_full(gtk_test_accessible_check_state(
                row.as_ptr().cast(),
                gtk::ffi::GTK_ACCESSIBLE_STATE_SELECTED,
                i32::from(selected),
            ));
        assert!(state.is_none(), "unexpected row selection: {state:?}");
    }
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
