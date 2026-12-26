//! Each pane owns a Windows Shell view. Explorer handles selection, thumbnails,
//! context menus, drag-and-drop, and ordinary file operations in-process.
use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};

use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, HWND, RECT, S_OK},
        System::{Com::*, SystemServices::SFGAO_FOLDER},
        UI::{
            Shell::{Common::ITEMIDLIST, *},
            WindowsAndMessaging::*,
        },
    },
    core::{Error, GUID, PCWSTR, Ref, Result, implement},
};

#[implement(IExplorerBrowserEvents)]
struct Navigation {
    address: HWND,
}

impl IExplorerBrowserEvents_Impl for Navigation_Impl {
    fn OnNavigationPending(&self, _: *const ITEMIDLIST) -> Result<()> {
        Ok(())
    }

    fn OnViewCreated(&self, _: Ref<IShellView>) -> Result<()> {
        Ok(())
    }

    fn OnNavigationComplete(&self, location: *const ITEMIDLIST) -> Result<()> {
        // The shell owns this PIDL and lends it only during the callback.
        unsafe { set_address(self.address, location) }
    }

    fn OnNavigationFailed(&self, _: *const ITEMIDLIST) -> Result<()> {
        // Never leave a failed target displayed as the active directory.
        unsafe { SetWindowTextW(self.address, PCWSTR::null()) }
    }
}

unsafe fn set_address(address: HWND, location: *const ITEMIDLIST) -> Result<()> {
    unsafe {
        let text = SHGetNameFromIDList(location, SIGDN_FILESYSPATH)
            .or_else(|_| SHGetNameFromIDList(location, SIGDN_DESKTOPABSOLUTEPARSING))?;
        let result = SetWindowTextW(address, text);
        CoTaskMemFree(Some(text.0.cast()));
        result
    }
}

pub fn folder(path: &OsStr) -> Result<IShellItem> {
    let text: Vec<u16> = path.encode_wide().chain([0]).collect();
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(text.as_ptr()), None)?;
        if !item.GetAttributes(SFGAO_FOLDER)?.contains(SFGAO_FOLDER) {
            return Err(Error::new(E_INVALIDARG, "Choose a folder to browse."));
        }
        Ok(item)
    }
}

pub fn known(id: &GUID) -> Result<IShellItem> {
    unsafe { SHGetKnownFolderItem(id, KF_FLAG_DEFAULT, None) }
}

pub struct Browser {
    shell: IExplorerBrowser,
    subscription: Option<u32>,
}

impl Browser {
    pub fn new(parent: HWND, address: HWND) -> Result<Self> {
        unsafe {
            let shell: IExplorerBrowser =
                CoCreateInstance(&ExplorerBrowser, None, CLSCTX_INPROC_SERVER)?;
            let bounds = RECT {
                left: 0,
                top: 0,
                right: 600,
                bottom: 400,
            };
            shell.Initialize(parent, &bounds, None)?;
            let mut pane = Self {
                shell,
                subscription: None,
            };
            pane.shell.SetOptions(EBO_SHOWFRAMES | EBO_NOBORDER)?;
            let events: IExplorerBrowserEvents = Navigation { address }.into();
            pane.subscription = Some(pane.shell.Advise(&events)?);
            Ok(pane)
        }
    }

    pub fn resize(&self, rect: RECT) -> Result<()> {
        unsafe { self.shell.SetRect(None, rect) }
    }

    pub fn open(&self, item: &IShellItem) -> Result<()> {
        unsafe { self.shell.BrowseToObject(item, SBSP_ABSOLUTE) }
    }

    pub fn travel(&self, direction: u32) -> Result<()> {
        unsafe { self.shell.BrowseToIDList(ptr::null(), direction) }
    }

    pub fn current(&self) -> Result<IShellItem> {
        unsafe {
            let view: IFolderView = self.shell.GetCurrentView()?;
            let folder: IPersistFolder2 = view.GetFolder()?;
            let location = folder.GetCurFolder()?;
            let item = SHCreateItemFromIDList(location);
            CoTaskMemFree(Some(location.cast()));
            item
        }
    }

    pub fn is_showing(&self, expected: &IShellItem) -> bool {
        unsafe {
            self.current()
                .and_then(|item| item.Compare(expected, SICHINT_CANONICAL.0 as u32))
                .is_ok_and(|order| order == 0)
        }
    }

    pub fn restore_address(&self, address: HWND) -> Result<()> {
        unsafe {
            let location = SHGetIDListFromObject(&self.current()?)?;
            let result = set_address(address, location);
            CoTaskMemFree(Some(location.cast()));
            result
        }
    }

    fn view(&self) -> Result<IShellView> {
        unsafe { self.shell.GetCurrentView() }
    }

    pub fn focus(&self) -> Result<()> {
        unsafe { self.view()?.UIActivate(SVUIA_ACTIVATE_FOCUS.0 as u32) }
    }

    pub fn refresh(&self) -> Result<()> {
        unsafe { self.view()?.Refresh() }
    }

    pub fn accelerator(&self, msg: &MSG) -> bool {
        // S_FALSE means the view did not consume the key.
        unsafe {
            self.view()
                .is_ok_and(|v| v.TranslateAccelerator(msg) == S_OK)
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        unsafe {
            if let Some(cookie) = self.subscription {
                let _ = self.shell.Unadvise(cookie);
            }
            let _ = self.shell.Destroy();
        }
    }
}
