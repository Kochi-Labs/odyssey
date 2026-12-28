//! A lazily created, line-oriented Command Prompt per tab. Opening a folder
//! never starts a shell. Text crosses the input pipe only on an explicit Enter.
//! This is a redirected shell, not a pseudoconsole for full-screen TUI programs.
use super::*;
use std::{
    ffi::OsString,
    io::{Read, Write},
    os::windows::{ffi::OsStringExt, io::AsRawHandle, process::CommandExt},
    process::{Child, Command, Stdio},
    thread,
};
use windows::{
    Win32::{
        Globalization::*,
        System::{
            JobObjects::*,
            SystemInformation::GetSystemDirectoryW,
            Threading::{CREATE_NEW_CONSOLE, CREATE_NO_WINDOW},
        },
        UI::Controls::{EM_GETSEL, EM_SCROLLCARET},
    },
    core::{BOOL, PCSTR},
};
pub(super) const OUTPUT: u32 = WM_APP + 67;
const LIMIT: usize = 32 * 1024;
const CHUNK: usize = 4096;
const QUEUE: usize = 8;

fn invalid(msg: &str) -> Error {
    Error::new(E_INVALIDARG, msg)
}

fn executable() -> Result<PathBuf> {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(invalid("Windows system folder unavailable"));
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..n])).join("cmd.exe"))
}

fn shell(path: &Path) -> Result<Command> {
    if !path.is_absolute() || !preview::local(path) || !path.is_dir() {
        return Err(invalid("Use a local folder for the terminal."));
    }
    let mut command = Command::new(executable()?);
    // Disable cmd AutoRun. Pass the folder as the process directory only,
    // never via 'cd', a command-line argument, or text sent to the shell.
    command
        .arg("/D")
        .current_dir(path)
        .env("NoDefaultCurrentDirectoryInExePath", "1");
    Ok(command)
}

fn decode(bytes: &[u8]) -> String {
    let mut buf = vec![0u16; bytes.len()];
    let n = unsafe {
        MultiByteToWideChar(
            CP_OEMCP,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut buf),
        )
    };
    String::from_utf16_lossy(&buf[..n as usize])
}
fn encode(line: &str) -> Result<Vec<u8>> {
    let bad = || invalid("Use one visible line supported by the Windows console code page.");
    if line.chars().any(|c|c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')) {
        return Err(bad())
    }
    if line.is_empty() {
        return Ok(b"\r\n".to_vec());
    }
    let wide: Vec<_> = line.encode_utf16().collect();
    if wide.len() > 4096 {
        return Err(bad());
    }
    let mut data = vec![0; wide.len() * 4];
    let mut replaced = BOOL::default();
    let n = unsafe {
        if GetOEMCP() == CP_UTF8 {
            return Ok(format!("{line}\r\n").into_bytes());
        }
        WideCharToMultiByte(
            CP_OEMCP,
            WC_NO_BEST_FIT_CHARS,
            &wide,
            Some(&mut data),
            PCSTR::null(),
            Some(&mut replaced),
        )
    };
    data.truncate(n as usize);
    // Reject best-fit or lossy conversions, including changes into punctuation.
    if replaced.as_bool() || decode(&data) != line {
        return Err(bad());
    }
    data.extend_from_slice(b"\r\n");
    Ok(data)
}

// One owner, no inherited handle. Closing a panel cannot strand subprocesses
// blocked on terminal I/O, even if a descendant inherited the pipe handles.
struct Job(HANDLE);
impl Job {
    fn new() -> Result<Self> {
        unsafe {
            let job = Self(CreateJobObjectW(None, PCWSTR::null())?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            Ok(job)
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct Session {
    _job: Job,
    process: Child,
    input: mpsc::SyncSender<Vec<u8>>,
    output: mpsc::Receiver<Vec<u8>>,
    notified: Arc<AtomicBool>,
}
impl Session {
    fn open(path: &Path, owner: HWND) -> Result<Self> {
        let mut cmd = shell(path)?;
        let job = Job::new()?;
        let (mut reader, writer) = io::pipe()?;
        let mut child = cmd
            .creation_flags(CREATE_NO_WINDOW.0)
            .arg("/Q")
            .env("PROMPT", "$P$G ")
            .stdin(Stdio::piped())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .spawn()?;
        // No command is supplied before assignment. Fail closed if the host
        // denies a nested job. Closing the local job retires all later errors.
        if let Err(e) = unsafe { AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())) } {
            let _ = child.kill();
            return Err(e);
        }
        let mut sink = child
            .stdin
            .take()
            .ok_or_else(|| invalid("Terminal input unavailable"))?;
        let (input, commands) = mpsc::sync_channel::<Vec<u8>>(1);
        let (out, output) = mpsc::sync_channel(QUEUE);
        let notified = Arc::new(AtomicBool::new(false));
        let notice = notified.clone();
        let hwnd = owner.0 as usize;
        thread::Builder::new()
            .name("terminal input".into())
            .spawn(move || {
                for data in commands {
                    if sink.write_all(&data).is_err() {
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("terminal output".into())
            .spawn(move || {
                let mut buf = [0u8; CHUNK];
                loop {
                    let n = reader.read(&mut buf).unwrap_or(0);
                    if out.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                    if hwnd != 0 && !notice.swap(true, Ordering::AcqRel) {
                        // No pointer travels with the notification. Content stays
                        // in the originating tab's bounded channel.
                        if unsafe {
                            PostMessageW(Some(HWND(hwnd as _)), OUTPUT, WPARAM(0), LPARAM(0))
                        }
                        .is_err()
                        {
                            notice.store(false, Ordering::Release);
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
            })?;
        Ok(Self {
            _job: job,
            process: child,
            input,
            output,
            notified,
        })
    }
    fn send(&self, line: &str) -> Result<()> {
        self.input
            .try_send(encode(line)?)
            .map_err(|_| invalid("Terminal busy or closed. Input was not sent."))
    }
    fn cancel(&self) -> Result<()> {
        unsafe { TerminateJobObject(self._job.0, 1) }
    }
}

fn append(log: &mut String, text: &str) {
    log.extend(
        text.chars()
            .filter(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t')),
    );
    if log.len() > LIMIT {
        let mut cut = log.len() - LIMIT;
        while !log.is_char_boundary(cut) {
            cut += 1;
        }
        if let Some(i) = log[cut..].find('\n').filter(|&i| i < CHUNK) {
            cut += i + 1
        }
        log.drain(..cut);
    }
}

struct Field(HWND);
impl Field {
    fn new(hwnd: HWND, output: bool) -> Result<Self> {
        let flags = if output {
            WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32)
        } else {
            WINDOW_STYLE(ES_AUTOHSCROLL as u32)
        };
        unsafe {
            let field = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                None,
                WS_CHILD | WS_TABSTOP | flags,
                0,
                0,
                0,
                0,
                Some(hwnd),
                None,
                None,
                None,
            )?;
            SendMessageW(
                field,
                EM_SETLIMITTEXT,
                Some(WPARAM(if output { LIMIT } else { 32767 })),
                None,
            );
            Ok(Self(field))
        }
    }
    fn place(&self, area: Area, dpi: u32, font: HFONT) {
        let px = |v: i32| v * dpi as i32 / 96;
        unsafe {
            SendMessageW(
                self.0,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(0)),
            );
            let _ = MoveWindow(self.0, px(area.0), px(area.1), px(area.2), px(area.3), true);
            let _ = ShowWindow(self.0, SW_SHOWNA);
        }
    }
}
impl Drop for Field {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

pub(super) struct Panel {
    input: Field,
    output: Field,
    session: Option<Session>,
    directory: PathBuf,
    log: String,
    bounds: Area,
    dpi: u32,
    visible: bool,
    focus: bool,
}
impl Panel {
    fn open(hwnd: HWND, path: &Path) -> Result<Box<Self>> {
        let session = Session::open(path, hwnd)?;
        Ok(Box::new(Self {
            session: Some(session),
            directory: path.into(),
            input: Field::new(hwnd, false)?,
            output: Field::new(hwnd, true)?,
            log: String::new(),
            bounds: Area::default(),
            dpi: 0,
            visible: true,
            focus: true,
        }))
    }
    fn hide(&mut self) {
        if self.bounds != Area::default() {
            self.bounds = Area::default();
            unsafe {
                let _ = ShowWindow(self.input.0, SW_HIDE);
                let _ = ShowWindow(self.output.0, SW_HIDE);
            }
        }
    }
    fn update_output(&self) {
        unsafe {
            let mut start = 0u32;
            let mut end = 0u32;
            SendMessageW(
                self.output.0,
                EM_GETSEL,
                Some(WPARAM((&raw mut start) as usize)),
                Some(LPARAM((&raw mut end) as isize)),
            );
            let _ = SetWindowTextW(self.output.0, &HSTRING::from(&self.log));
            if start != end {
                SendMessageW(
                    self.output.0,
                    EM_SETSEL,
                    Some(WPARAM(start as usize)),
                    Some(LPARAM(end as isize)),
                );
            } else {
                SendMessageW(
                    self.output.0,
                    EM_SETSEL,
                    Some(WPARAM(usize::MAX)),
                    Some(LPARAM(-1)),
                );
                SendMessageW(self.output.0, EM_SCROLLCARET, None, None);
            }
        }
    }
    fn drain(&mut self) {
        let Some(session) = &mut self.session else {
            return;
        };
        if !session.notified.swap(false, Ordering::AcqRel) {
            return;
        }
        let mut ended = false;
        for _ in 0..QUEUE {
            let Ok(data) = session.output.try_recv() else {
                break;
            };
            if data.is_empty() {
                ended = true;
                break;
            }
            append(&mut self.log, &decode(&data));
        }
        if ended {
            let code = session
                .process
                .try_wait()
                .ok()
                .flatten()
                .and_then(|s| s.code());
            let info = code.map_or_else(
                || "Session ended".into(),
                |c| format!("Session ended ({c})"),
            );
            append(
                &mut self.log,
                &format!("\r\n{info}. Use Restart to open a new session.\r\n"),
            );
            self.session = None;
        }
        self.update_output();
    }
    fn enter(&mut self) -> Result<()> {
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| invalid("Restart the terminal before sending input."))?;
        let mut buf = [0; 4098];
        let n = unsafe { GetWindowTextW(self.input.0, &mut buf) } as usize;
        let line = String::from_utf16(&buf[..n]).map_err(|_| invalid("Invalid terminal input"))?;
        session.send(&line)?;
        append(&mut self.log, &line);
        append(&mut self.log, "\r\n");
        unsafe {
            SetWindowTextW(self.input.0, w!(""))?;
        }
        self.update_output();
        Ok(())
    }
}

impl App {
    fn terminal_folder(&self) -> Result<&Path> {
        let p = self.pane();
        if p.title.is_some() || ops::local_trash().as_ref() == Some(&p.folder.path) {
            return Err(invalid("Choose a local folder outside Trash."));
        }
        Ok(&p.folder.path)
    }
    pub(super) fn external_terminal(&self) -> Result<()> {
        shell(self.terminal_folder()?)?
            .creation_flags(CREATE_NEW_CONSOLE.0)
            .spawn()?;
        Ok(())
    }
    pub(super) fn toggle_terminal(&mut self) -> Result<()> {
        let hwnd = self.hwnd;
        if let Some(panel) = &mut self.tab_mut().terminal {
            panel.visible = !panel.visible;
            panel.focus = panel.visible;
            if !panel.visible {
                unsafe {
                    let _ = SetFocus(Some(hwnd));
                }
            }
        } else {
            let panel = Panel::open(hwnd, self.terminal_folder()?)?;
            self.tab_mut().terminal = Some(panel);
        }
        Ok(())
    }
    pub(super) fn terminal_key(&mut self, m: &MSG) -> Result<Option<bool>> {
        if self.editing.is_some() {
            return Ok(None);
        }
        let key = VIRTUAL_KEY(m.wParam.0 as u16);
        let ctrl = down(VK_CONTROL);
        let shift = down(VK_SHIFT);
        if ctrl && !down(VK_MENU) && (key == VK_OEM_3 || shift && key == VK_O) {
            if m.lParam.0 & (1 << 30) == 0 {
                if key == VK_O {
                    self.external_terminal()?
                } else {
                    self.toggle_terminal()?
                }
            }
            return Ok(Some(true));
        }
        let hwnd = self.hwnd;
        let Some(panel) = self.tab_mut().terminal.as_mut().filter(|p| p.visible) else {
            return Ok(None);
        };
        let input = m.hwnd == panel.input.0;
        let focused = input || m.hwnd == panel.output.0;
        if ctrl && shift && key == VK_F6 {
            unsafe {
                let _ = SetFocus(Some(if focused { hwnd } else { panel.input.0 }));
            }
            return Ok(Some(true));
        }
        if !focused {
            return Ok(None);
        }
        match key {
            VK_ESCAPE => unsafe {
                let _ = SetFocus(Some(hwnd));
            },
            VK_RETURN if input => {
                if m.lParam.0 & (1 << 30) == 0 {
                    panel.enter()?;
                }
            }
            VK_TAB => unsafe {
                let _ = SetFocus(Some(if input { panel.output.0 } else { panel.input.0 }));
            },
            VK_L if ctrl => {
                panel.log.clear();
                panel.update_output();
            }
            VK_C if ctrl && shift => unsafe {
                SendMessageW(panel.output.0, WM_COPY, None, None);
            },
            VK_V if ctrl && shift => unsafe {
                let _ = SetFocus(Some(panel.input.0));
                SendMessageW(panel.input.0, WM_PASTE, None, None);
            },
            VK_CANCEL if ctrl => {
                if let Some(s) = &panel.session {
                    s.cancel()?
                }
            }
            // Let the native edit receive typing and editing shortcuts.
            // Do not route terminal keystrokes to file operations.
            _ => return Ok(Some(false)),
        }
        Ok(Some(true))
    }
    pub(super) fn terminal_output(&mut self) {
        for t in &mut self.tabs {
            if let Some(panel) = &mut t.terminal {
                panel.drain();
            }
        }
    }
    pub(super) fn terminal_press(&mut self, pos: Pos) -> bool {
        let Some(panel) = self.tab().terminal.as_ref().filter(|p| p.visible) else {
            return false;
        };
        let Area(x, y, w, _) = panel.bounds;
        if !panel.bounds.has(pos) {
            if unsafe { GetFocus() } == panel.input.0 || unsafe { GetFocus() } == panel.output.0 {
                unsafe {
                    let _ = SetFocus(Some(self.hwnd));
                }
            }
            return false;
        }
        if pos.1 < y + 30 && pos.0 >= x + w - 30 {
            unsafe {
                let _ = SetFocus(Some(self.hwnd));
            }
            self.tab_mut().terminal = None;
        } else if pos.1 < y + 30 && pos.0 >= x + w - 104 {
            if panel.session.is_some() {
                if let Some(s) = &panel.session
                    && let Err(e) = s.cancel()
                {
                    self.message = e.to_string();
                }
            } else {
                match self
                    .terminal_folder()
                    .and_then(|p| Panel::open(self.hwnd, p))
                {
                    Ok(new) => self.tab_mut().terminal = Some(new),
                    Err(e) => self.message = e.to_string(),
                }
            }
        } else {
            unsafe {
                let _ = SetFocus(Some(panel.input.0));
            }
        }
        true
    }
    pub(super) fn terminal_layout(&mut self, area: Area, g: &Canvas) -> Area {
        let Area(x, y, w, h) = area;
        for (index, t) in self.tabs.iter_mut().enumerate() {
            if let Some(panel) = &mut t.terminal {
                // Handle notifications that arrived while a native menu owned
                // the UI borrow, and park controls for inactive tabs.
                panel.drain();
                if index != self.tab || !panel.visible || h < 110 || self.finder.is_some() {
                    panel.hide()
                }
            }
        }
        if self.finder.is_some() {
            return area;
        }
        let Some(panel) = self.tabs[self.tab]
            .terminal
            .as_mut()
            .filter(|p| p.visible && h >= 110)
        else {
            return area;
        };
        let ph = (h * 2 / 5).clamp(100, 320).min(h - 10);
        let py = y + h - ph;
        let c = paint::palette(self.prefs.theme);
        EDIT_THEME.set(self.prefs.theme);
        g.fill(x, py, w, ph, c.bg);
        g.fill(x, py, w, 30, c.bar);
        g.fill(x, py, w, 1, c.edge);
        let title = format!("Terminal  ·  {}", panel.directory.display());
        g.text(x + 12, py, w - 124, 30, &title, 13, true, false, c.fg);
        let action = if panel.session.is_some() {
            "Stop"
        } else {
            "Restart"
        };
        g.text(
            x + w - 104,
            py,
            74,
            30,
            locale::translate(self.prefs.language, action),
            13,
            false,
            true,
            c.fg,
        );
        g.icon(x + w - 24, py + 6, 18, "close", c.fg);
        g.fill(x + 10, py + ph - 31, w - 20, 1, c.edge);
        g.text(x + 10, py + ph - 30, 18, 30, ">", 14, true, true, c.accent);
        let bounds = Area(x, py, w, ph);
        if panel.bounds != bounds || panel.dpi != self.dpi {
            panel.bounds = bounds;
            panel.dpi = self.dpi;
            panel
                .output
                .place(Area(x + 12, py + 32, w - 24, ph - 65), self.dpi, self.font);
            panel
                .input
                .place(Area(x + 30, py + ph - 24, w - 42, 20), self.dpi, self.font);
        }
        if std::mem::take(&mut panel.focus) {
            unsafe {
                let _ = SetFocus(Some(panel.input.0));
            }
        }
        Area(x, y, w, h - ph)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_hidden_controls_and_long_commands() {
        for input in ["abc\r\necho 1", "x\0y", "x\u{202e}y", "x\u{200b}y"] {
            assert!(encode(input).is_err())
        }
        assert!(encode(&"a".repeat(4097)).is_err());
        assert_eq!(encode("echo hello").unwrap(), b"echo hello\r\n");
        assert_eq!(encode("").unwrap(), b"\r\n");
    }
    #[test]
    fn bounded_scrollback_keeps_recent_complete_text() {
        let mut log = String::new();
        append(&mut log, &"aΩ".repeat(LIMIT));
        append(&mut log, "first\nlast\0");
        assert!(log.len() <= LIMIT);
        assert!(log.ends_with("last"));
    }
    #[test]
    fn no_shell_text_is_derived_from_the_working_folder() -> Result<()> {
        let root = std::env::temp_dir().join(format!("Odyssey & (test) {}", std::process::id()));
        fs::create_dir(&root)?;
        let cmd = shell(&root)?;
        assert_eq!(cmd.get_current_dir(), Some(root.as_path()));
        assert!(Path::new(cmd.get_program()).is_absolute());
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), vec![OsStr::new("/D")]);
        fs::remove_dir(root)?;
        assert!(shell(Path::new(r"\\nas\share")).is_err());
        Ok(())
    }
    #[test]
    fn session_receives_only_entered_lines_and_stops() -> Result<()> {
        let session = Session::open(&std::env::temp_dir(), HWND::default())?;
        session.send("echo odyssey-shell-check")?;
        let mut output = String::new();
        for _ in 0..8 {
            let Ok(data) = session
                .output
                .recv_timeout(std::time::Duration::from_secs(3))
            else {
                break;
            };
            if data.is_empty() {
                break;
            }
            append(&mut output, &decode(&data));
            if output.contains("odyssey-shell-check") {
                break;
            }
        }
        session.cancel()?;
        assert!(output.contains("odyssey-shell-check"), "{output:?}");
        Ok(())
    }
}
