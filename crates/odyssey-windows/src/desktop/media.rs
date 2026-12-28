//! Explicit playback through local Windows codecs. No decoder or player starts
//! during directory enumeration, selection or thumbnail rendering.
use super::*;
use windows::{
    Win32::Media::Multimedia::{MCI_NOTIFY_FAILURE, MCI_NOTIFY_SUCCESSFUL},
    core::{BOOL, PCWSTR, PWSTR},
};

optional_windows_api!(Playback, "winmm.dll", {
    send: unsafe extern "system" fn(PCWSTR, PWSTR, u32, HWND) -> u32 => "mciSendStringW",
    explain: unsafe extern "system" fn(u32, PWSTR, u32) -> BOOL => "mciGetErrorStringW",
    device_id: unsafe extern "system" fn(PCWSTR) -> u32 => "mciGetDeviceIDW",
});

fn playback() -> Result<&'static Playback> {
    Playback::get().ok_or_else(|| {
        Error::new(
            E_FAIL,
            "Windows media playback is unavailable. Try Open with…",
        )
    })
}

#[test]
fn system_media_entrypoints_are_available() {
    playback().unwrap();
}

#[derive(Default)]
pub(super) struct Player {
    device: u32,
    paused: bool,
}
pub(super) fn supported(path: &Path) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|s| {
        [
            "wav", "mp3", "wma", "avi", "mpg", "mpeg", "mp4", "wmv", "mov",
        ]
        .iter()
        .any(|x| s.eq_ignore_ascii_case(x))
    })
}
fn command(cmd: &str, window: Option<HWND>) -> Result<()> {
    let api = playback()?;
    let command = HSTRING::from(cmd);
    let code = unsafe {
        (api.send)(
            PCWSTR(command.as_ptr()),
            PWSTR::null(),
            0,
            window.unwrap_or_default(),
        )
    };
    if code == 0 {
        return Ok(());
    }
    let mut buf = [0; 256];
    unsafe {
        let _ = (api.explain)(code, PWSTR(buf.as_mut_ptr()), buf.len() as u32);
    }
    let detail =
        String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())]);
    Err(Error::new(
        E_FAIL,
        format!("Windows could not play this file. {detail} Try Open with…"),
    ))
}
impl Player {
    pub(super) fn active(&self) -> bool {
        self.device != 0
    }
    pub(super) fn action(&self) -> &'static str {
        if self.paused { "Resume" } else { "Pause" }
    }
    pub(super) fn play(&mut self, hwnd: HWND, path: &Path) -> Result<()> {
        if !supported(path)
            || !preview::local(path)
            || !preview::regular(&fs::symlink_metadata(path).map_err(io_error)?)
        {
            return Err(Error::new(
                E_INVALIDARG,
                "Select a locally available media file.",
            ));
        }
        let name = path
            .to_str()
            .filter(|s| !s.contains('"') && !s.chars().any(char::is_control))
            .ok_or_else(|| Error::new(E_INVALIDARG, "Unsupported media path"))?;
        self.stop();
        command(&format!("open \"{name}\" alias odysseyPlayer"), None)?;
        self.device = unsafe { (playback()?.device_id)(w!("odysseyPlayer")) };
        if !self.active() {
            let _ = command("close odysseyPlayer", None);
            return Err(Error::new(E_FAIL, "Player unavailable"));
        }
        if let Err(e) = command("play odysseyPlayer notify", Some(hwnd)) {
            self.stop();
            return Err(e);
        }
        Ok(())
    }
    pub(super) fn toggle(&mut self, hwnd: HWND) -> Result<()> {
        if self.paused {
            command("play odysseyPlayer notify", Some(hwnd))?
        } else {
            command("pause odysseyPlayer", None)?
        }
        self.paused = !self.paused;
        Ok(())
    }
    pub(super) fn notify(&mut self, code: u32, id: u32) {
        if self.device == id && matches!(code, MCI_NOTIFY_SUCCESSFUL | MCI_NOTIFY_FAILURE) {
            self.stop()
        }
    }
    pub(super) fn stop(&mut self) {
        if self.active() {
            self.device = 0;
            self.paused = false;
            let _ = command("close odysseyPlayer", None);
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.stop()
    }
}
#[test]
fn only_known_media_extensions() {
    assert!(supported(Path::new("Audio.WAV")));
    assert!(!supported(Path::new("audio.wav.lnk")));
}
