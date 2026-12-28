//! One blocking native watch per visible pane. Acknowledgements bound queued
//! listings even while a menu, drag or modal dialog owns the UI thread.
use super::*;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::{Storage::FileSystem::*, System::Threading::*};

fn handle(h: &OwnedHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}
fn event(manual: bool) -> Result<Arc<OwnedHandle>> {
    unsafe {
        let e = CreateEventW(None, manual, false, None)?;
        Ok(Arc::new(OwnedHandle::from_raw_handle(e.0)))
    }
}
pub(super) struct Watch {
    path: PathBuf,
    stop: Arc<OwnedHandle>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(handle(&self.stop));
        }
    }
}
struct Notification(HANDLE);
impl Drop for Notification {
    fn drop(&mut self) {
        unsafe {
            let _ = FindCloseChangeNotification(self.0);
        }
    }
}
pub(super) struct Update {
    stop: Arc<OwnedHandle>,
    ack: Arc<OwnedHandle>,
    rows: Option<model::Listing>,
    space: Option<(u64, u64)>,
}
impl Drop for Update {
    fn drop(&mut self) {
        unsafe {
            let _ = SetEvent(handle(&self.ack));
        }
    }
}
impl Watch {
    fn start(hwnd: HWND, path: PathBuf, tx: mpsc::Sender<Reply>) -> Result<Self> {
        let stop = event(true)?;
        let ack = event(false)?;
        let watch = Self {
            path: path.clone(),
            stop: stop.clone(),
        };
        let window = hwnd.0 as usize;
        std::thread::spawn(move || unsafe {
            let mask = FILE_NOTIFY_CHANGE_DIR_NAME
                | FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_SIZE
                | FILE_NOTIFY_CHANGE_LAST_WRITE
                | FILE_NOTIFY_CHANGE_ATTRIBUTES;
            let Ok(change) =
                FindFirstChangeNotificationW(&HSTRING::from(path.as_os_str()), false, mask)
            else {
                return;
            };
            let change = Notification(change);
            let cancel = handle(&stop);
            let changed = [cancel, change.0];
            while WaitForMultipleObjects(&changed, false, INFINITE).0 == 1 {
                // Collapse a burst into one read, then rearm before enumeration.
                if WaitForSingleObject(cancel, 100) != WAIT_TIMEOUT
                    || FindNextChangeNotification(change.0).is_err()
                {
                    break;
                }
                let Ok(rows) = model::read(&path) else {
                    continue;
                };
                let update = Update {
                    stop: stop.clone(),
                    ack: ack.clone(),
                    rows: Some(rows),
                    space: model::space(&path),
                };
                if tx.send(Reply::Updated(update)).is_err()
                    || PostMessageW(Some(HWND(window as _)), READY, WPARAM(0), LPARAM(0)).is_err()
                    || WaitForMultipleObjects(&[cancel, handle(&ack)], false, INFINITE).0 != 1
                {
                    break;
                }
            }
        });
        Ok(watch)
    }
}
impl App {
    pub(super) fn sync_watches(&mut self) {
        let t = &self.tabs[self.tab];
        for (slot, pane) in self
            .watches
            .iter_mut()
            .zip([Some(&t.left), t.right.as_ref()])
        {
            let path = pane.filter(|p| p.title.is_none()).map(|p| &p.folder.path);
            if slot.as_ref().map(|w| &w.path) != path {
                *slot = path
                    .and_then(|path| Watch::start(self.hwnd, path.clone(), self.tx.clone()).ok());
            }
        }
    }
    pub(super) fn apply_update(&mut self, mut update: Update) {
        let Some(side) = self.watches.iter().position(|w| {
            w.as_ref()
                .is_some_and(|w| Arc::ptr_eq(&w.stop, &update.stop))
        }) else {
            return;
        };
        let path = &self.watches[side].as_ref().unwrap().path;
        let t = &mut self.tabs[self.tab];
        let Some(p) = (if side == 0 {
            Some(&mut t.left)
        } else {
            t.right.as_mut()
        }) else {
            return;
        };
        if p.title.is_some() || &p.folder.path != path {
            return;
        }
        self.tiles.clear();
        p.folder.apply(path.clone(), update.rows.take().unwrap());
        p.space = update.space;
        p.preview = None;
        self.load_preview();
        self.redraw();
    }
}
