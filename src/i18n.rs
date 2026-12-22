//! Translate presentation strings only. Action IDs and file names stay byte-exact.
use gtk::glib;
use std::{ffi::CString, os::unix::ffi::OsStrExt, path::Path};

#[cfg(test)]
pub(crate) mod tests;

const DOMAIN: Option<&str> = Some("odyssey");

// GLib exposes the lookup functions, but not GNU gettext's directory binding.
unsafe extern "C" {
    fn bindtextdomain(domain: *const libc::c_char, dir: *const libc::c_char) -> *mut libc::c_char;
    fn bind_textdomain_codeset(
        domain: *const libc::c_char,
        encoding: *const libc::c_char,
    ) -> *mut libc::c_char;
}

pub(crate) fn init() {
    if let Ok(exe) = std::env::current_exe()
        && let Some(prefix) = exe.parent().and_then(Path::parent)
    {
        bind(&prefix.join("share/locale"));
    }
}

fn bind(dir: &Path) {
    let Ok(dir) = CString::new(dir.as_os_str().as_bytes()) else {
        return;
    };
    // SAFETY: all strings are NUL-terminated for the duration of each call.
    // Run before GTK and worker threads start. Gettext copies the directory.
    unsafe {
        libc::setlocale(libc::LC_MESSAGES, c"".as_ptr());
        bindtextdomain(c"odyssey".as_ptr(), dir.as_ptr());
        bind_textdomain_codeset(c"odyssey".as_ptr(), c"UTF-8".as_ptr());
    }
}

pub(crate) const fn mark(id: &'static str) -> &'static str {
    id
}
pub(crate) fn tr(id: &str) -> glib::GString {
    glib::dgettext(DOMAIN, id)
}
pub(crate) fn context(scope: &str, id: &str) -> glib::GString {
    glib::dpgettext2(DOMAIN, scope, id)
}
pub(crate) fn plural(one: &str, many: &str, n: usize) -> glib::GString {
    glib::dngettext(DOMAIN, one, many, n as libc::c_ulong)
}

// Only unsigned decimal numbers are substituted, never user-controlled text.
pub(crate) fn counts(message: &str, count: u32, skipped: usize) -> String {
    message
        .replace("{count}", &count.to_string())
        .replace("{skipped}", &skipped.to_string())
}
