//! A tab owns one session. Removing the session retires all its callbacks.
mod loader;
use crate::{
    columns::Tab,
    i18n::{plural, tr},
};
use gtk::{gdk, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    ffi::{CString, OsStr},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    rc::Rc,
};

fn shell(preferred: Option<&OsStr>) -> Option<PathBuf> {
    let path = Path::new(preferred.unwrap_or(OsStr::new("/bin/sh")));
    (path.is_absolute()
        && path.is_file()
        && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok())
    .then(|| path.to_path_buf())
}

fn local_path(folder: &gio::File) -> Option<PathBuf> {
    folder
        .path()
        .filter(|p| folder.is_native() && folder.has_uri_scheme("file") && p.is_absolute())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zoom {
    In,
    Out,
    Reset,
}

impl Zoom {
    fn scale(self, current: f64) -> f64 {
        let step = (current * 10.).round();
        match self {
            Self::In => (step + 1.).clamp(6., 24.) / 10.,
            Self::Out => (step - 1.).clamp(6., 24.) / 10.,
            Self::Reset => 1.,
        }
    }

    fn shortcut(key: gdk::Key, modifiers: gdk::ModifierType) -> Option<Self> {
        use gdk::ModifierType as Mods;
        let ctrl = Mods::CONTROL_MASK;
        // '+' needs Shift on some layouts. Leave Ctrl+_ to the shell.
        if key == gdk::Key::plus && modifiers == (ctrl | Mods::SHIFT_MASK) {
            return Some(Self::In);
        }
        if modifiers != ctrl {
            return None;
        }
        match key {
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => Some(Self::In),
            gdk::Key::minus | gdk::Key::KP_Subtract => Some(Self::Out),
            gdk::Key::_0 | gdk::Key::KP_0 => Some(Self::Reset),
            _ => None,
        }
    }
}

const PASTE_LIMIT: usize = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
enum PasteError {
    Unavailable,
    TooLarge,
}

async fn clipboard_text(clipboard: &gdk::Clipboard) -> Result<glib::GString, PasteError> {
    // A process-local string is already available as a typed value. Avoid
    // round-tripping it through the backend's MIME serializer on X11.
    if let Some(content) = clipboard.content()
        && let Ok(value) = content.value(String::static_type())
        && let Ok(text) = value.get::<&str>()
    {
        return if text.len() <= PASTE_LIMIT {
            Ok(text.into())
        } else {
            Err(PasteError::TooLarge)
        };
    }
    let (input, _) = clipboard
        .read_future(
            &["text/plain;charset=utf-8", "text/plain"],
            glib::Priority::DEFAULT,
        )
        .await
        .map_err(|_| PasteError::Unavailable)?;
    read_paste(&input).await
}

async fn read_paste(input: &gio::InputStream) -> Result<glib::GString, PasteError> {
    // Probe one byte beyond the limit. Never paste a truncated command, or
    // expand an unbounded clipboard into a still larger escaped review.
    let mut bytes = Vec::new();
    loop {
        let remaining = PASTE_LIMIT - bytes.len();
        let chunk = input
            .read_bytes_future((remaining + 1).min(8192), glib::Priority::DEFAULT)
            .await
            .map_err(|_| PasteError::Unavailable)?;
        if chunk.len() > remaining {
            return Err(PasteError::TooLarge);
        }
        if chunk.is_empty() {
            // Decode only after EOF, as a multibyte character may span chunks.
            return glib::GString::from_utf8_checked(bytes).map_err(|_| PasteError::Unavailable);
        }
        bytes.extend_from_slice(&chunk);
    }
}

fn paste_review(text: &str) -> Option<String> {
    // Control keys can accept a command or change the current input.
    // Make invisible characters visible only in the review, never rewrite
    // the original clipboard contents sent to VTE.
    let hidden = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    };
    if !text.chars().any(hidden) {
        return None;
    }
    let mut preview = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\n' {
            preview.push_str("↵\n");
        } else if hidden(c) || c == '\\' {
            preview.extend(c.escape_debug());
        } else {
            preview.push(c);
        }
    }
    Some(preview)
}

// The high-level VTE binding takes UTF-8 cwd/argv. Keep the native byte and
// ownership boundary here; callers never construct a Terminal from a Widget.
mod vte {
    use super::*;
    use futures_channel::oneshot;
    use glib::translate::from_glib_none;
    use std::ptr::null_mut;
    use vte_sys as ffi;

    pub(super) struct Terminal(gtk::Widget, &'static loader::Api);

    impl Terminal {
        pub(super) fn new() -> Option<Self> {
            let api = loader::get()?;
            #[cfg(test)]
            crate::tests::scroll::TERMINAL.hit();
            assert!(gtk::is_initialized_main_thread());
            // SAFETY: VteTerminal is a GtkWidget. Sink its floating reference
            // into a non-Send gtk-rs handle on GTK's main thread.
            unsafe {
                let terminal = (api.vte_terminal_new)();
                if terminal.is_null() {
                    return None;
                }
                (api.vte_terminal_set_scrollback_lines)(terminal, 10_000);
                debug_assert_eq!((api.vte_terminal_get_scrollback_lines)(terminal), 10_000);
                Some(Self(from_glib_none(terminal.cast()), api))
            }
        }

        pub(super) fn widget(&self) -> &gtk::Widget {
            &self.0
        }

        fn ptr(&self) -> *mut ffi::VteTerminal {
            self.0.as_ptr().cast()
        }

        #[cfg(test)]
        pub(super) fn scrollback_lines(&self) -> libc::c_long {
            // SAFETY: self owns the terminal. Query VTE's native signed
            // count, including -1 for unlimited scrollback.
            unsafe { (self.1.vte_terminal_get_scrollback_lines)(self.ptr()) }
        }

        pub(super) fn copy(&self) {
            // SAFETY: self owns this VteTerminal throughout the call.
            unsafe { (self.1.vte_terminal_copy_clipboard_format)(self.ptr(), ffi::VTE_FORMAT_TEXT) }
        }

        pub(super) fn zoom(&self, zoom: Zoom) {
            // SAFETY: the widget owns the VteTerminal on the GTK thread.
            unsafe {
                let current = (self.1.vte_terminal_get_font_scale)(self.ptr());
                let next = zoom.scale(current);
                if next != current {
                    (self.1.vte_terminal_set_font_scale)(self.ptr(), next);
                }
            }
        }

        pub(super) fn paste(&self, text: &glib::GStr) {
            // SAFETY: VTE borrows the terminated text for the duration of paste.
            unsafe { (self.1.vte_terminal_paste_text)(self.ptr(), text.as_ptr()) }
        }

        pub(super) fn spawn(&self, cwd: &Path, shell: &Path) -> oneshot::Receiver<bool> {
            unsafe extern "C" fn spawned(
                terminal: *mut ffi::VteTerminal,
                pid: glib::ffi::GPid,
                _error: *mut glib::ffi::GError,
                data: glib::ffi::gpointer,
            ) {
                // SAFETY: VTE invokes this callback exactly once, including
                // cancellation. If the widget was destroyed, VTE aborts the
                // child and we only release the boxed sender.
                let done = unsafe { Box::from_raw(data.cast::<oneshot::Sender<bool>>()) };
                if !terminal.is_null() {
                    let _ = done.send(pid > 0);
                }
            }
            let (send, receive) = oneshot::channel();
            // Both paths came from the filesystem, so cannot contain NUL.
            let cwd = CString::new(cwd.as_os_str().as_bytes()).unwrap();
            let shell = CString::new(shell.as_os_str().as_bytes()).unwrap();
            let mut argv = [shell.as_ptr().cast_mut(), null_mut()];
            // SAFETY: VTE copies cwd and the NULL-terminated argument list
            // before returning. Only the callback
            // takes ownership of send. No child setup or shell text.
            unsafe {
                (self.1.vte_terminal_spawn_async)(
                    self.ptr(),
                    ffi::VTE_PTY_DEFAULT,
                    cwd.as_ptr(),
                    argv.as_mut_ptr(),
                    null_mut(),
                    0,
                    None,
                    null_mut(),
                    None,
                    10_000,
                    null_mut(),
                    Some(spawned),
                    Box::into_raw(Box::new(send)).cast(),
                );
            }
            receive
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Closed,
    Starting,
    Running,
    Exited,
}

struct Session {
    terminal: vte::Terminal,
    status: gtk::Label,
    state: Cell<State>,
}

impl Session {
    fn widget(&self) -> &gtk::Widget {
        self.terminal.widget()
    }

    fn exited(&self, failed: bool) {
        self.state.set(State::Exited);
        let message = if failed {
            tr("Shell unavailable. Check SHELL or use Open in Terminal.")
        } else {
            tr("Shell exited")
        };
        self.status.set_label(&message);
        self.status.set_tooltip_text(Some(&message));
    }

    fn start(self: &Rc<Self>, cwd: PathBuf) {
        let weak = Rc::downgrade(self);
        self.widget()
            .connect_local("child-exited", false, move |_| {
                if let Some(session) = weak.upgrade()
                    && session.state.get() != State::Closed
                {
                    session.exited(false);
                }
                None
            });
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let checked = gio::spawn_blocking(move || {
                let program = shell(std::env::var_os("SHELL").as_deref())?;
                (cwd.is_dir() && rustix::fs::access(&cwd, rustix::fs::Access::EXEC_OK).is_ok())
                    .then_some((cwd, program))
            })
            .await;
            let Some(session) = weak.upgrade() else {
                return;
            };
            let Ok(Some((cwd, program))) = checked else {
                session.exited(true);
                return;
            };
            // Keep the widget alive until VTE installs its child watch. A
            // shell can already be running before spawn_async completes.
            // On an intervening close, dropping this last handle after the
            // callback lets VTE hang up and reap that child normally.
            let _hold = session
                .widget()
                .root()
                .and_downcast::<gtk::Window>()
                .and_then(|window| window.application())
                .map(|app| app.hold());
            let success = session
                .terminal
                .spawn(&cwd, &program)
                .await
                .unwrap_or(false);
            if session.state.get() == State::Starting {
                if success {
                    session.state.set(State::Running);
                    session.status.set_label(&tr("Terminal"));
                } else {
                    session.exited(true);
                }
            }
        });
    }

    fn paste(self: &Rc<Self>, clipboard: gdk::Clipboard) {
        if self.state.get() != State::Running {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let paste = clipboard_text(&clipboard).await;
            let ready = |s: &Rc<Session>| s.state.get() == State::Running && s.widget().is_mapped();
            let Some(session) = weak.upgrade().filter(ready) else {
                return;
            };
            let text = match paste {
                Ok(text) => text,
                Err(PasteError::Unavailable) => return,
                Err(PasteError::TooLarge) => {
                    let message = tr("Paste cancelled. Use up to 64 KiB of text.");
                    session.status.set_label(&message);
                    session.status.set_tooltip_text(Some(&message));
                    return;
                }
            };
            session.status.set_label(&tr("Terminal"));
            session.status.set_tooltip_text(None);
            if let Some(preview) = paste_review(&text) {
                let Some(window) = session.widget().root().and_downcast::<gtk::Window>() else {
                    return;
                };
                let dialog = gtk::MessageDialog::builder()
                    .transient_for(&window)
                    .destroy_with_parent(true)
                    .modal(true)
                    .text(if text.contains(['\r', '\n']) {
                        tr("Paste multiple lines into the terminal?")
                    } else {
                        tr("Paste")
                    })
                    .secondary_text(tr("Pasted lines may run commands immediately."))
                    .build();
                let review = gtk::TextView::builder()
                    .editable(false)
                    .monospace(true)
                    .build();
                review.buffer().set_text(&preview);
                let scroll = gtk::ScrolledWindow::builder()
                    .min_content_width(360)
                    .min_content_height(140)
                    .child(&review)
                    .build();
                dialog.content_area().append(&scroll);
                dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
                dialog.add_button(&tr("Paste"), gtk::ResponseType::Accept);
                dialog.set_default_response(gtk::ResponseType::Cancel);
                dialog.connect_response(move |dialog, response| {
                    dialog.close();
                    if response == gtk::ResponseType::Accept
                        && let Some(session) = weak.upgrade().filter(ready)
                    {
                        session.terminal.paste(text.as_gstr());
                    }
                });
                dialog.present();
            } else {
                session.terminal.paste(text.as_gstr());
            }
        });
    }
}

pub(crate) struct Panel {
    split: gtk::Paned,
    // None is closed. The end child's visibility is independent of child state.
    session: RefCell<Option<Rc<Session>>>,
}

impl Panel {
    pub(crate) fn new(content: &gtk::Box, files: &gtk::Box) -> Self {
        let split = gtk::Paned::new(gtk::Orientation::Vertical);
        split.set_start_child(Some(files));
        split.set_resize_end_child(false);
        split.set_shrink_start_child(false);
        split.set_vexpand(true);
        content.append(&split);
        Self {
            split,
            session: RefCell::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn scrollback_lines(&self) -> libc::c_long {
        self.session
            .borrow()
            .as_ref()
            .unwrap()
            .terminal
            .scrollback_lines()
    }

    #[cfg(test)]
    pub(crate) fn ready_for_input(&self) -> bool {
        self.session.borrow().as_ref().is_some_and(|session| {
            session.state.get() == State::Running && session.widget().is_mapped()
        })
    }

    pub(crate) fn stop(&self) {
        if let Some(session) = self.session.take() {
            session.state.set(State::Closed);
            if session.widget().is_focus()
                && let Some(window) = session.widget().root().and_downcast::<gtk::Window>()
            {
                gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
            }
            // Dropping VTE releases its PTY and leaves reaping to its child
            // watch. Never signal a cached PID or manipulate VTE's FD.
            self.split.set_end_child(None::<&gtk::Widget>);
        }
    }

    pub(crate) fn toggle(tab: &Rc<Tab>) {
        let panel = &tab.panel;
        if let Some(child) = panel.split.end_child() {
            if child.is_visible() {
                child.set_visible(false);
                tab.active().focus_files();
            } else if let Some(session) = panel.session.borrow().as_ref() {
                child.set_visible(true);
                session.widget().grab_focus();
            }
        } else if let Some(cwd) = Self::cwd(tab) {
            Self::show(tab, cwd);
        }
    }

    fn cwd(tab: &Tab) -> Option<PathBuf> {
        let page = tab.active();
        if !page.directory.is_library()
            && !page.directory.is_trash()
            && !page.search.scope.is_active()
            && let Some(path) = page.directory.file().as_ref().and_then(local_path)
        {
            return Some(path);
        }
        Self::unavailable(tab, &tr("Terminal Panel requires a local folder."));
        None
    }

    fn unavailable(tab: &Tab, message: &str) {
        if let Some(window) = tab.content.root().and_downcast::<gtk::Window>() {
            let dialog = gtk::MessageDialog::builder()
                .transient_for(&window)
                .destroy_with_parent(true)
                .modal(true)
                .text(message)
                .buttons(gtk::ButtonsType::Close)
                .build();
            dialog.connect_response(|dialog, _| dialog.close());
            dialog.present();
        }
    }

    fn show(tab: &Rc<Tab>, cwd: PathBuf) {
        let panel = &tab.panel;
        let Some(terminal) = vte::Terminal::new() else {
            Self::unavailable(tab, &tr("GTK4 VTE is unavailable. Use Open in Terminal."));
            return;
        };
        let session = Rc::new(Session {
            terminal,
            status: gtk::Label::new(Some(&tr("Starting shell…"))),
            state: Cell::new(State::Starting),
        });
        session.status.set_hexpand(true);
        session.status.set_xalign(0.);
        session.status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bar.append(&session.status);
        let button = |label: &str, icon| {
            let button: gtk::Button = crate::tool_button(label, icon);
            bar.append(&button);
            button
        };
        button(&tr("Focus Files (Ctrl+Shift+F6)"), "folder-symbolic").connect_clicked(
            glib::clone!(
                #[weak]
                tab,
                move |_| tab.active().focus_files()
            ),
        );
        button(&tr("Copy (Ctrl+Shift+C)"), "edit-copy-symbolic").connect_clicked(glib::clone!(
            #[weak]
            session,
            move |_| session.terminal.copy()
        ));
        button(&tr("Paste (Ctrl+Shift+V)"), "edit-paste-symbolic").connect_clicked(glib::clone!(
            #[weak]
            session,
            move |_| session.paste(session.widget().clipboard())
        ));
        for (label, icon, zoom) in [
            (tr("Zoom out"), "zoom-out-symbolic", Zoom::Out),
            (tr("Reset zoom"), "zoom-original-symbolic", Zoom::Reset),
            (tr("Zoom in"), "zoom-in-symbolic", Zoom::In),
        ] {
            button(&label, icon).connect_clicked(glib::clone!(
                #[weak]
                session,
                move |_| {
                    session.terminal.zoom(zoom);
                    session.widget().grab_focus();
                }
            ));
        }
        button(&tr("Restart Here"), "view-refresh-symbolic").connect_clicked(glib::clone!(
            #[weak]
            tab,
            move |_| Self::finish(&tab, true)
        ));
        button(&tr("Hide Terminal"), "go-down-symbolic").connect_clicked(glib::clone!(
            #[weak]
            tab,
            move |_| Self::toggle(&tab)
        ));
        button(&tr("Close Terminal"), "window-close-symbolic").connect_clicked(glib::clone!(
            #[weak]
            tab,
            move |_| Self::finish(&tab, false)
        ));
        body.append(&bar);
        let terminal = session.widget();
        terminal.set_vexpand(true);
        terminal.set_tooltip_text(Some(&tr("Terminal • Ctrl+Shift+F6 returns to files")));
        terminal.connect_local(
            "paste-clipboard",
            false,
            glib::clone!(
                #[weak]
                session,
                #[upgrade_or]
                None,
                move |_| {
                    session
                        .widget()
                        .stop_signal_emission_by_name("paste-clipboard");
                    session.paste(session.widget().clipboard());
                    None
                }
            ),
        );
        let middle = gtk::GestureClick::new();
        middle.set_button(gdk::BUTTON_MIDDLE);
        middle.set_propagation_phase(gtk::PropagationPhase::Capture);
        middle.connect_pressed(glib::clone!(
            #[weak]
            session,
            move |gesture, _, _, _| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                session.paste(session.widget().primary_clipboard());
            }
        ));
        terminal.add_controller(middle);
        body.append(terminal);
        panel.session.replace(Some(session.clone()));
        panel.split.set_end_child(Some(&body));
        panel.split.set_position(panel.split.height() * 2 / 3);
        terminal.grab_focus();
        session.start(cwd);
    }

    fn finish(tab: &Rc<Tab>, restart: bool) {
        let Some(window) = tab.content.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let cwd = if restart {
            let Some(path) = Self::cwd(tab) else { return };
            Some(path)
        } else {
            None
        };
        let finish = glib::clone!(
            #[weak]
            tab,
            move || {
                tab.panel.stop();
                if let Some(path) = &cwd {
                    Self::show(&tab, path.clone());
                } else {
                    tab.active().focus_files();
                }
            }
        );
        if !guard(&window, std::slice::from_ref(tab), finish.clone()) {
            finish();
        }
    }

    pub(crate) fn key(
        tab: &Tab,
        keys: &gtk::EventControllerKey,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let Some(session) = tab
            .panel
            .session
            .borrow()
            .clone()
            .filter(|s| s.widget().is_focus())
        else {
            return glib::Propagation::Proceed;
        };
        let mods = modifiers & gtk::accelerator_get_default_mod_mask();
        if let Some(zoom) = Zoom::shortcut(key, mods) {
            session.terminal.zoom(zoom);
            return glib::Propagation::Stop;
        }
        let command = gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::CONTROL_MASK;
        match key.to_lower() {
            gdk::Key::c if mods == command => session.terminal.copy(),
            gdk::Key::v if mods == command => session.paste(session.widget().clipboard()),
            gdk::Key::F6 if mods == command => tab.active().focus_files(),
            gdk::Key::Insert if mods == gdk::ModifierType::SHIFT_MASK => {
                session.paste(session.widget().primary_clipboard())
            }
            _ => {
                // Let VTE see editing keys before any window accelerators.
                keys.forward(session.widget());
            }
        }
        glib::Propagation::Stop
    }
}

// Remember session identity, not tab indices. A delayed response must never
// terminate a replacement shell. Callers retry tab/window close after approval.
pub(crate) fn guard(
    window: &gtk::Window,
    tabs: &[Rc<Tab>],
    confirmed: impl Fn() + 'static,
) -> bool {
    let affected: Vec<_> = tabs
        .iter()
        .filter_map(|tab| {
            let session = tab.panel.session.borrow();
            let session = session
                .as_ref()
                .filter(|s| s.state.get() != State::Exited)?;
            Some((Rc::downgrade(tab), Rc::downgrade(session)))
        })
        .collect();
    if affected.is_empty() {
        return false;
    }
    let count = affected.len();
    let dialog = gtk::MessageDialog::builder()
        .transient_for(window)
        .destroy_with_parent(true)
        .modal(true)
        .text(
            plural(
                "End {count} terminal session?",
                "End {count} terminal sessions?",
                count,
            )
            .replace("{count}", &count.to_string()),
        )
        .secondary_text(tr("Running commands may be interrupted."))
        .build();
    dialog.add_button(&tr("Cancel"), gtk::ResponseType::Cancel);
    dialog.add_button(&tr("End Sessions"), gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    dialog.connect_response(move |dialog, response| {
        dialog.close();
        if response != gtk::ResponseType::Accept {
            return;
        }
        if affected.iter().any(|(tab, session)| {
            let Some(tab) = tab.upgrade() else {
                return true;
            };
            tab.panel
                .session
                .borrow()
                .as_ref()
                .is_none_or(|current| !session.ptr_eq(&Rc::downgrade(current)))
        }) {
            return;
        }
        for (tab, _) in &affected {
            if let Some(tab) = tab.upgrade() {
                tab.panel.stop();
            }
        }
        confirmed();
    });
    dialog.present();
    true
}

#[cfg(all(test, feature = "content-index"))]
pub(crate) fn benchmark_terminal(cwd: &Path, program: &Path) -> gtk::Widget {
    let terminal = vte::Terminal::new().expect("VTE runtime required");
    let ready = terminal.spawn(cwd, program);
    assert!(glib::MainContext::default().block_on(ready).unwrap());
    terminal.widget().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn panel_zoom_is_bounded_and_leaves_shell_editing_keys_alone() {
        use gdk::{Key, ModifierType as Mods};
        let ctrl = Mods::CONTROL_MASK;
        assert_eq!(
            Zoom::shortcut(Key::plus, ctrl | Mods::SHIFT_MASK),
            Some(Zoom::In)
        );
        assert_eq!(Zoom::shortcut(Key::KP_Subtract, ctrl), Some(Zoom::Out));
        assert_eq!(Zoom::shortcut(Key::_0, ctrl), Some(Zoom::Reset));
        assert_eq!(
            Zoom::shortcut(Key::underscore, ctrl | Mods::SHIFT_MASK),
            None
        );
        assert_eq!(Zoom::shortcut(Key::minus, Mods::empty()), None);
        assert_eq!(Zoom::In.scale(2.4), 2.4);
        assert_eq!(Zoom::Out.scale(0.6), 0.6);
        assert_eq!(Zoom::Reset.scale(1.4), 1.);
        assert_eq!(Zoom::Out.scale(Zoom::In.scale(1.)), 1.);
    }

    #[test]
    fn paste_stream_is_bounded_before_expanding_controls() {
        glib::MainContext::new().block_on(async {
            let read = |bytes| gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
            let exact = read(vec![0x1b; PASTE_LIMIT]);
            let accepted = read_paste(exact.upcast_ref()).await.unwrap();
            assert_eq!(accepted.len(), PASTE_LIMIT);
            assert!(paste_review(&accepted).unwrap().len() > PASTE_LIMIT);
            for length in [PASTE_LIMIT + 1, PASTE_LIMIT * 3] {
                let oversized = read(vec![0x1b; length]);
                assert_eq!(
                    read_paste(oversized.upcast_ref()).await,
                    Err(PasteError::TooLarge)
                );
                assert_eq!(oversized.tell(), (PASTE_LIMIT + 1) as i64);
            }
            let unicode = format!("{}🌎", "a".repeat(8191));
            let split = read(unicode.clone().into_bytes());
            assert_eq!(
                read_paste(split.upcast_ref()).await.unwrap().as_str(),
                unicode
            );
            for invalid in [vec![0xff], b"one\0two".to_vec()] {
                assert_eq!(
                    read_paste(read(invalid).upcast_ref()).await,
                    Err(PasteError::Unavailable)
                );
            }
        });
    }

    #[test]
    fn paste_review_distinguishes_hidden_keys_from_literal_text() {
        assert!(paste_review("printf '%s' α").is_none());
        assert!(paste_review(r"echo \t").is_none());
        assert_eq!(paste_review("echo \t").unwrap(), r"echo \t");
        assert_eq!(paste_review("first\nnext").unwrap(), "first↵\nnext");
        for input in ["a\r", "a\u{1b}", "a\u{202e}", "a\u{2067}"] {
            let review = paste_review(input).unwrap();
            assert!(!review.contains(input));
        }
    }

    #[test]
    fn shell_is_one_absolute_executable() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("my shell");
        fs::write(&file, b"#!/bin/sh\n").unwrap();
        for invalid in [
            OsStr::new("sh"),
            OsStr::new("/bin/sh -i"),
            root.path().as_os_str(),
            file.as_os_str(),
        ] {
            assert!(shell(Some(invalid)).is_none());
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            shell(Some(file.as_os_str())).as_deref(),
            Some(file.as_path())
        );
        assert_eq!(shell(None).as_deref(), Some(Path::new("/bin/sh")));
    }

    #[test]
    fn panel_requires_a_native_folder_and_preserves_its_bytes() {
        for uri in [
            "trash:///",
            "recent:///",
            "smb://server/share/",
            "sftp://host/tmp",
        ] {
            assert_eq!(local_path(&gio::File::for_uri(uri)), None);
        }
        let path = Path::new(OsStr::from_bytes(b"/tmp/'\n$()\xff"));
        assert_eq!(
            local_path(&gio::File::for_path(path)).as_deref(),
            Some(path)
        );
    }
}
