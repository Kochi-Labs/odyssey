//! Load GTK4 VTE on the first panel request. Retain the single loader
//! reference for the process lifetime. GType can keep callbacks after the
//! last widget is destroyed, so unloading the library would be unsafe.
use gtk::{gio, glib};
use std::{
    ffi::{CStr, c_char, c_int, c_long},
    sync::OnceLock,
};
use vte_sys::{self as ffi, VteTerminal};

static API: OnceLock<Option<Api>> = OnceLock::new();
pub(super) fn get() -> Option<&'static Api> {
    API.get_or_init(|| resolve(c"libvte-2.91-gtk4.so.0"))
        .as_ref()
}

// Check every signature against the generated bindings at compile time.
// Derive the exported symbol from the same identifier. No runtime reference
// to the linked symbol is needed before a terminal is requested.
macro_rules! functions {
    ($($name:ident: $ty:ty),+ $(,)?) => {
        $(const _: $ty = ffi::$name;)+

        pub(super) struct Api {
            $(pub(super) $name: $ty,)+
        }

        fn resolve(soname: &CStr) -> Option<Api> {
            // SAFETY: the only production caller supplies the fixed GTK4
            // VTE soname. Input paths and configuration cannot choose it.
            let handle = unsafe {
                libc::dlopen(soname.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL)
            };
            if handle.is_null() {
                return None;
            }
            Some(Api {
                $($name: {
                    let symbol = concat!(stringify!($name), "\0");
                    // SAFETY: the handle stays open. On Linux dlsym returns
                    // the named function's address or null on failure. The
                    // function ABI above is checked by the generated bindings.
                    unsafe {
                        let address = libc::dlsym(handle, symbol.as_ptr().cast());
                        if address.is_null() {
                            return None;
                        }
                        std::mem::transmute::<*mut libc::c_void, $ty>(address)
                    }
                },)+
            })
        }
    };
}

functions! {
    vte_terminal_new: unsafe extern "C" fn() -> *mut VteTerminal,
    vte_terminal_set_scrollback_lines: unsafe extern "C" fn(*mut VteTerminal, c_long),
    vte_terminal_get_scrollback_lines: unsafe extern "C" fn(*mut VteTerminal) -> c_long,
    vte_terminal_get_font_scale: unsafe extern "C" fn(*mut VteTerminal) -> f64,
    vte_terminal_set_font_scale: unsafe extern "C" fn(*mut VteTerminal, f64),
    vte_terminal_copy_clipboard_format: unsafe extern "C" fn(*mut VteTerminal, ffi::VteFormat),
    vte_terminal_paste_text: unsafe extern "C" fn(*mut VteTerminal, *const c_char),
    vte_terminal_spawn_async: unsafe extern "C" fn(
        *mut VteTerminal,
        ffi::VtePtyFlags,
        *const c_char,
        *mut *mut c_char,
        *mut *mut c_char,
        glib::ffi::GSpawnFlags,
        glib::ffi::GSpawnChildSetupFunc,
        glib::ffi::gpointer,
        glib::ffi::GDestroyNotify,
        c_int,
        *mut gio::ffi::GCancellable,
        ffi::VteTerminalSpawnAsyncCallback,
        glib::ffi::gpointer,
    ),
}

#[test]
fn a_missing_library_cannot_publish_partial_bindings() {
    assert!(resolve(c"libodyssey-absent-gtk4-vte.so.0").is_none());
}
