//! Opt-in live keyboard regression test. Run on an isolated interactive
//! desktop with the path to a Windows release executable as the only argument.
use std::{env, fs, process::Command, thread::sleep, time::Duration};
use windows::Win32::{
    Foundation::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
fn main() {
    let dir = env::temp_dir().join(format!("Odyssey keyboard Ω {}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("sample.txt");
    fs::write(&file, b"Preview").unwrap();
    let mut child = Command::new(env::args_os().nth(1).expect("Path to Odyssey"))
        .arg(&dir)
        .spawn()
        .unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let mut window = HWND::default();
        for _ in 0..160 {
            let h = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == child.id() && IsWindowVisible(h).as_bool() {
                window = h;
                break;
            }
            sleep(Duration::from_millis(50))
        }
        assert!(!window.0.is_null(), "Odyssey must have focus");
        for k in [VK_HOME, VK_SPACE, VK_ESCAPE, VK_END] {
            PostMessageW(Some(window), WM_KEYDOWN, WPARAM(k.0 as usize), LPARAM(1)).unwrap();
            sleep(Duration::from_millis(250));
            assert!(
                child.try_wait().unwrap().is_none(),
                "Window closed on key {}",
                k.0
            );
        }
        PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        for _ in 0..80 {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                return;
            }
            sleep(Duration::from_millis(50))
        }
        panic!("Window did not respond to close")
    }));
    if child.try_wait().unwrap().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
    if let Err(e) = result {
        std::panic::resume_unwind(e)
    }
}
