#![windows_subsystem = "windows"]

mod desktop;
mod draw;
mod model;
mod operations;
mod shell;
mod ui;

use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    path::{Path, absolute},
    process::ExitCode,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::{COLOR_BTNFACE, GetSysColorBrush},
        System::{
            LibraryLoader::GetModuleHandleW,
            Ole::{OleInitialize, OleUninitialize},
        },
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            Shell::{FOLDERID_Profile, IShellItem},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};

use ui::Window;

const TITLE: PCWSTR = w!("Odyssey");
const COMMAND: u32 = WM_APP + 1;

thread_local! {
    // The shell can dispatch window messages reentrantly. Never expose a raw
    // Rust receiver through GWLP_USERDATA across those messages.
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

fn report(parent: Option<HWND>, error: &Error) {
    let text = HSTRING::from(format!("Odyssey couldn’t complete this action.\n\n{error}"));
    unsafe {
        MessageBoxW(parent, &text, TITLE, MB_OK | MB_ICONWARNING);
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE => PostQuitMessage(0),
            WM_COMMAND if wp.0 >> 16 == BN_CLICKED as usize && lp.0 != 0 => {
                // Button commands can arrive synchronously during keyboard
                // translation. Run them after that borrow has ended.
                let _ = PostMessageW(Some(hwnd), COMMAND, wp, LPARAM(0));
            }
            WM_GETMINMAXINFO => {
                let dpi = GetDpiForWindow(hwnd).max(96);
                // Reserve space for the toolbar and Shell view *inside* the
                // non-client frame, whose dimensions change across monitors.
                let mut frame = RECT {
                    right: ui::MIN_PANE_WIDTH * dpi as i32 / 96,
                    bottom: 340 * dpi as i32 / 96,
                    ..Default::default()
                };
                let _ = AdjustWindowRectExForDpi(
                    &mut frame,
                    WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                    false,
                    WINDOW_EX_STYLE::default(),
                    dpi,
                );
                // The system supplies a writable MINMAXINFO for this message.
                let limits = &mut *(lp.0 as *mut MINMAXINFO);
                limits.ptMinTrackSize = POINT {
                    x: frame.right - frame.left,
                    y: frame.bottom - frame.top,
                };
            }
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            WM_SIZE => WINDOW.with(|cell| {
                if let Ok(window) = cell.try_borrow()
                    && let Some(window) = window.as_ref()
                {
                    let _ = window.layout();
                }
            }),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

fn create_window() -> Result<HWND> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(instance), PCWSTR(101 as *const u16))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))?,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszClassName: w!("KochiLabs.Odyssey"),
            lpfnWndProc: Some(procedure),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_thread());
        }
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            TITLE,
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            // Use Windows' work-area sizing, including small and scaled displays.
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(instance),
            None,
        )
    }
}

fn pump(hwnd: HWND, expected: Option<&IShellItem>) -> Result<()> {
    let start = Instant::now();
    if expected.is_some() && unsafe { SetTimer(Some(hwnd), 1, 100, None) } == 0 {
        return Err(Error::from_thread());
    }
    let mut msg = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => return Err(Error::from_thread()),
            0 if expected.is_none() => return Ok(()),
            0 => return Err(Error::new(E_ABORT, "Test window closed before navigation.")),
            _ => {}
        }

        if let Some(folder) = expected
            && msg.hwnd == hwnd
            && msg.message == WM_TIMER
            && msg.wParam.0 == 1
        {
            if WINDOW
                .with_borrow_mut(|app| app.as_mut().map_or(Ok(false), |w| w.check_panes(folder)))?
            {
                return Ok(());
            }
            if start.elapsed() >= Duration::from_secs(15) {
                return Err(Error::new(
                    E_FAIL,
                    "The folder view did not reach the requested location.",
                ));
            }
            continue;
        }

        let consumed = WINDOW.with_borrow_mut(|app| -> Result<bool> {
            let Some(window) = app.as_mut() else {
                return Ok(false);
            };
            if msg.hwnd == hwnd && msg.message == COMMAND {
                window.command(msg.wParam.0)?;
                Ok(true)
            } else if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                window.key(&msg)
            } else {
                Ok(false)
            }
        });
        match consumed {
            Ok(true) => continue,
            Err(error) if expected.is_some() => return Err(error),
            Err(error) => {
                report(Some(hwnd), &error);
                continue;
            }
            Ok(false) => unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
        }
    }
}

fn run(path: Option<&OsStr>, smoke: bool) -> Result<()> {
    let folder = match path {
        Some(value) => {
            let location =
                absolute(Path::new(value)).map_err(|e| Error::new(E_INVALIDARG, e.to_string()))?;
            shell::folder(location.as_os_str())?
        }
        None => shell::known(&FOLDERID_Profile)?,
    };
    let hwnd = create_window()?;
    let result = (|| {
        let window = Window::new(hwnd)?;
        window.layout()?;
        window.primary.browser.open(&folder)?;
        WINDOW.set(Some(window));
        unsafe {
            let _ = ShowWindow(hwnd, if smoke { SW_SHOWNOACTIVATE } else { SW_SHOW });
        }
        pump(hwnd, smoke.then_some(&folder))
    })();
    // Unsubscribe from Explorer events, destroy the browser and release COM
    // objects before their host HWND and the STA are torn down.
    drop(WINDOW.take());
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
    result
}

fn main() -> ExitCode {
    let started = Instant::now();
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let shell_mode = args.first().is_some_and(|a| a == "--shell");
    if shell_mode {
        args.remove(0);
    }
    if args == ["--version"] {
        println!("Odyssey {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let (path, smoke) = match args.as_slice() {
        [] => (None, false),
        [switch, path] if switch == "--smoke-test" && !path.is_empty() => {
            (Some(path.as_os_str()), true)
        }
        [path] if path != "--smoke-test" && !path.is_empty() => (Some(path.as_os_str()), false),
        _ => {
            eprintln!("Usage: odyssey.exe [--shell] [--version | [--smoke-test] FOLDER]");
            return ExitCode::from(2);
        }
    };
    let result = if shell_mode {
        unsafe {
            OleInitialize(None).and_then(|_| {
                let r = run(path, smoke);
                OleUninitialize();
                r
            })
        }
    } else {
        desktop::run(path, smoke, started)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if smoke {
                eprintln!("{error}");
            } else {
                report(None, &error);
            }
            ExitCode::FAILURE
        }
    }
}
