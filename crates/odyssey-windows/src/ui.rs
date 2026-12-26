use std::{cell::Cell, ffi::OsString, mem::size_of, os::windows::ffi::OsStringExt};

use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{EM_SETCUEBANNER, EM_SETLIMITTEXT, EM_SETSEL},
            HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi},
            Input::KeyboardAndMouse::*,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, Result, w},
};

use crate::shell::{self, Browser};

const BACK: usize = 1;
const FORWARD: usize = 2;
const UP: usize = 3;
const HOME: usize = 4;
const REFRESH: usize = 5;
const ADDRESS: usize = 6;
const GO: usize = 7;
const SPLIT: usize = 8;
const BUTTONS: [(usize, PCWSTR, i32); 7] = [
    (BACK, w!("Back"), 50),
    (FORWARD, w!("Forward"), 68),
    (UP, w!("Up"), 38),
    (HOME, w!("Home"), 54),
    (REFRESH, w!("Refresh"), 62),
    (GO, w!("Go"), 40),
    (SPLIT, w!("Split view"), 80),
];

// The five navigation buttons need 272 logical pixels plus gaps and margins.
pub const MIN_PANE_WIDTH: i32 = 300;

fn toolbar_bounds(bounds: RECT, dpi: u32, primary: bool) -> ([RECT; BUTTONS.len()], RECT, i32) {
    let px = |n: i32| n * dpi as i32 / 96;
    let margin = px(6);
    let gap = px(3);
    let height = px(30);
    let mut left = bounds.left + margin;
    let mut right = bounds.right - margin;
    let top = bounds.top + margin;
    // Wrap the path and its commands together. Moving the existing windows
    // keeps keyboard focus, the insertion point, and any unsubmitted edits.
    let wrap = bounds.right - bounds.left < px(620);
    let path_top = if wrap { top + height + gap } else { top };
    let mut buttons = [RECT::default(); BUTTONS.len()];
    for (rect, (id, _, size)) in buttons.iter_mut().zip(BUTTONS) {
        if id == SPLIT && !primary {
            continue;
        }
        let w = px(size);
        let (x, y) = if matches!(id, SPLIT | GO) {
            let x = right - w;
            right = x - gap;
            (x, path_top)
        } else {
            let x = left;
            left += w + gap;
            (x, top)
        };
        *rect = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + height,
        };
    }
    let address = RECT {
        left: if wrap { bounds.left + margin } else { left } + px(2),
        top: path_top + px(2),
        right: right - px(2),
        bottom: path_top + height - px(2),
    };
    (buttons, address, path_top + height + margin)
}

pub struct Pane {
    pub browser: Browser,
    host: HWND,
    address: HWND,
    buttons: Vec<HWND>,
    font: Cell<HFONT>,
    dpi: Cell<u32>,
    // Declared after Browser so the COM view is released before its HWND.
    _children: Children,
}

#[derive(Default)]
struct Children(Vec<HWND>);

impl Drop for Children {
    fn drop(&mut self) {
        for &hwnd in self.0.iter().rev() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

impl Children {
    fn add(
        &mut self,
        parent: HWND,
        class: PCWSTR,
        label: PCWSTR,
        flags: WINDOW_STYLE,
        id: usize,
    ) -> Result<HWND> {
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                label,
                flags | WS_CHILD | WS_VISIBLE,
                0,
                0,
                0,
                0,
                Some(parent),
                Some(HMENU(id as *mut _)),
                None,
                None,
            )?
        };
        self.0.push(hwnd);
        Ok(hwnd)
    }
}

impl Pane {
    pub fn new(parent: HWND, secondary: bool) -> Result<Self> {
        let offset = if secondary { 100 } else { 0 };
        let mut children = Children::default();
        let address = children.add(
            parent,
            w!("EDIT"),
            w!(""),
            WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            offset + ADDRESS,
        )?;
        unsafe {
            SendMessageW(address, EM_SETLIMITTEXT, Some(WPARAM(32767)), None);
            SendMessageW(
                address,
                EM_SETCUEBANNER,
                None,
                Some(LPARAM(w!("Folder path").0 as isize)),
            );
        }
        let buttons = BUTTONS
            .iter()
            .filter(|(id, _, _)| !secondary || *id != SPLIT)
            .map(|(id, text, _)| children.add(parent, w!("BUTTON"), *text, WS_TABSTOP, offset + id))
            .collect::<Result<_>>()?;
        let host = children.add(parent, w!("STATIC"), w!(""), WS_CLIPCHILDREN, offset + 10)?;
        let browser = Browser::new(host, address)?;
        Ok(Self {
            host,
            address,
            browser,
            buttons,
            font: Cell::default(),
            dpi: Cell::default(),
            _children: children,
        })
    }

    pub fn owns(&self, focus: HWND) -> bool {
        focus == self.address
            || self.buttons.contains(&focus)
            || unsafe { IsChild(self.host, focus).as_bool() }
    }

    fn controls(&self) -> impl Iterator<Item = HWND> + '_ {
        self.buttons.iter().copied().chain([self.address])
    }

    fn update_font(&self, dpi: u32) {
        if self.dpi.get() == dpi {
            return;
        }
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        unsafe {
            if SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                metrics.cbSize,
                Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),
                0,
                dpi,
            )
            .is_ok()
            {
                let font = CreateFontIndirectW(&metrics.lfMessageFont);
                if !font.is_invalid() {
                    for control in self.controls() {
                        SendMessageW(
                            control,
                            WM_SETFONT,
                            Some(WPARAM(font.0 as usize)),
                            Some(LPARAM(1)),
                        );
                    }
                    self.dpi.set(dpi);
                    let old = self.font.replace(font);
                    if !old.is_invalid() {
                        let _ = DeleteObject(old.into());
                    }
                }
            }
        }
    }

    pub fn layout(&self, bounds: RECT, dpi: u32, split: bool) -> Result<()> {
        self.update_font(dpi);
        let width = bounds.right - bounds.left;
        let (buttons, address, top) =
            toolbar_bounds(bounds, dpi, self.buttons.len() == BUTTONS.len());
        let h = (bounds.bottom - top).max(1);
        unsafe {
            for ((&button, (id, _, _)), rect) in self.buttons.iter().zip(BUTTONS).zip(buttons) {
                if id == SPLIT {
                    SetWindowTextW(
                        button,
                        if split {
                            w!("Single view")
                        } else {
                            w!("Split view")
                        },
                    )?;
                }
                MoveWindow(
                    button,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    true,
                )?;
            }
            MoveWindow(
                self.address,
                address.left,
                address.top,
                (address.right - address.left).max(1),
                address.bottom - address.top,
                true,
            )?;
            MoveWindow(self.host, bounds.left, top, width, h, true)?;
        }
        self.browser.resize(RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: h,
        })
    }

    fn go(&self) -> Result<()> {
        unsafe {
            let mut text = vec![0; GetWindowTextLengthW(self.address) as usize + 1];
            let len = GetWindowTextW(self.address, &mut text);
            let path = OsString::from_wide(&text[..len as usize]);
            self.browser.open(&shell::folder(&path)?)
        }
    }

    fn edit(&self) {
        unsafe {
            let _ = SetFocus(Some(self.address));
            SendMessageW(self.address, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
    }

    fn navigate(&self, id: usize) -> Result<()> {
        match id {
            BACK | FORWARD | UP => {
                let direction = match id {
                    BACK => SBSP_NAVIGATEBACK,
                    FORWARD => SBSP_NAVIGATEFORWARD,
                    _ => SBSP_PARENT,
                };
                // Empty history and the top-level folder have no target.
                let _ = self.browser.travel(direction);
            }
            HOME => self.browser.open(&shell::known(&FOLDERID_Profile)?)?,
            REFRESH => self.browser.refresh()?,
            GO => self.go()?,
            _ => return Ok(()),
        }
        let _ = self.browser.focus();
        Ok(())
    }

    fn escape(&self) -> Result<()> {
        self.browser.restore_address(self.address)?;
        self.browser.focus()
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        if !self.font.get().is_invalid() {
            unsafe {
                for control in self.controls() {
                    SendMessageW(control, WM_SETFONT, None, None);
                }
                let _ = DeleteObject(self.font.get().into());
            }
        }
    }
}

pub struct Window {
    pub handle: HWND,
    pub primary: Pane,
    secondary: Option<Pane>,
}

fn split_bounds(mut area: RECT, dpi: u32) -> (RECT, RECT) {
    let mut second = area;
    // Short windows lose most of each Shell view to stacked toolbars.
    // Prefer columns there if both wrapped toolbars still fit.
    let px = |n: i32| n * dpi as i32 / 96;
    if area.right >= px(900)
        || (area.bottom < px(450) && area.right >= 2 * (px(MIN_PANE_WIDTH) + 2))
    {
        area.right /= 2;
        second.left = area.right + 2;
    } else {
        area.bottom /= 2;
        second.top = area.bottom + 2;
    }
    (area, second)
}

impl Window {
    pub fn new(handle: HWND) -> Result<Self> {
        let primary = Pane::new(handle, false)?;
        Ok(Self {
            handle,
            primary,
            secondary: None,
        })
    }

    fn other(&self) -> Option<&Pane> {
        self.secondary.as_ref()
    }

    pub fn layout(&self) -> Result<()> {
        let mut area = RECT::default();
        let dpi = unsafe {
            GetClientRect(self.handle, &mut area)?;
            GetDpiForWindow(self.handle).max(96)
        };
        if area.right == 0 || area.bottom == 0 {
            return Ok(());
        }
        if let Some(other) = self.other() {
            let (first, second) = split_bounds(area, dpi);
            other.layout(second, dpi, true)?;
            area = first;
        }
        self.primary.layout(area, dpi, self.secondary.is_some())
    }

    // Shell navigation completes asynchronously. Wait for each visible pane
    // to reach the requested directory, then exercise the ordinary close path.
    pub fn check_panes(&mut self, folder: &IShellItem) -> Result<bool> {
        if !self.primary.browser.is_showing(folder) {
            return Ok(false);
        }
        if let Some(other) = self.other() {
            if !other.browser.is_showing(folder) {
                return Ok(false);
            }
            self.toggle_split()?;
            return Ok(true);
        }
        self.toggle_split()?;
        Ok(false)
    }

    fn toggle_split(&mut self) -> Result<()> {
        if self.secondary.is_none() {
            let here = self.primary.browser.current()?;
            let other = Pane::new(self.handle, true)?;
            other.browser.open(&here)?;
            self.secondary = Some(other);
        } else {
            self.secondary = None;
        }
        self.layout()?;
        let _ = self.other().unwrap_or(&self.primary).browser.focus();
        Ok(())
    }

    pub fn command(&mut self, id: usize) -> Result<()> {
        match id {
            SPLIT => self.toggle_split(),
            n if n >= 100 => self.other().map_or(Ok(()), |p| p.navigate(n - 100)),
            _ => self.primary.navigate(id),
        }
    }

    pub fn key(&mut self, msg: &MSG) -> Result<bool> {
        let focus = unsafe { GetFocus() };
        let pane = self
            .other()
            .filter(|p| p.owns(focus))
            .unwrap_or(&self.primary);
        let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(key.0.into()) < 0 };
        let key = VIRTUAL_KEY(msg.wParam.0 as u16);
        if down(VK_CONTROL) && key == VK_L {
            pane.edit();
        } else if down(VK_CONTROL) && down(VK_MENU) && key == VK_RETURN {
            self.toggle_split()?;
        } else if key == VK_F6 {
            if let Some(other) = self.other() {
                let next = if other.owns(focus) {
                    &self.primary
                } else {
                    other
                };
                next.browser.focus()?;
            } else if focus == pane.address {
                pane.browser.focus()?;
            } else {
                pane.edit();
            }
        } else if key == VK_F5 {
            pane.navigate(REFRESH)?;
        } else if down(VK_MENU) && matches!(key, VK_LEFT | VK_RIGHT | VK_UP | VK_HOME) {
            pane.navigate(match key {
                VK_LEFT => BACK,
                VK_RIGHT => FORWARD,
                VK_UP => UP,
                _ => HOME,
            })?;
        } else if focus == pane.address && key == VK_RETURN {
            pane.navigate(GO)?;
        } else if focus == pane.address && key == VK_ESCAPE {
            pane.escape()?;
        } else if unsafe { IsChild(pane.host, focus).as_bool() } {
            return Ok(pane.browser.accelerator(msg));
        } else if matches!(key, VK_TAB | VK_RETURN) {
            return Ok(unsafe { IsDialogMessageW(self.handle, msg).as_bool() });
        } else {
            return Ok(false);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_fits_the_pane_at_each_wrap_boundary() {
        for dpi in [96, 120, 144, 168, 192, 240, 288] {
            let px = |n: i32| n * dpi as i32 / 96;
            for width in [px(MIN_PANE_WIDTH), px(460), px(620) - 1, px(620), px(1100)] {
                for primary in [true, false] {
                    let area = RECT {
                        left: 11,
                        top: 7,
                        right: 11 + width,
                        bottom: px(340),
                    };
                    let (buttons, path, content_top) = toolbar_bounds(area, dpi, primary);
                    let mut controls = buttons.to_vec();
                    if !primary {
                        controls.pop(); // Split view belongs to the primary pane only.
                    }
                    assert!(path.right - path.left >= px(156));
                    assert_eq!(path.top > buttons[0].bottom, width < px(620));
                    controls.push(path);
                    for (i, a) in controls.iter().enumerate() {
                        assert!(a.left >= area.left && a.right <= area.right && a.left < a.right);
                        assert!(a.top >= area.top && a.bottom < content_top && a.top < a.bottom);
                        for b in &controls[..i] {
                            assert!(
                                a.right <= b.left
                                    || a.left >= b.right
                                    || a.bottom <= b.top
                                    || a.top >= b.bottom
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn short_windows_use_columns_only_when_both_wrapped_toolbars_fit() {
        for dpi in [96, 120, 144, 192] {
            let px = |n: i32| n * dpi as i32 / 96;
            for width in [MIN_PANE_WIDTH, 600, 640, 800, 900] {
                let area = RECT {
                    right: px(width),
                    bottom: px(340),
                    ..Default::default()
                };
                let (a, b) = split_bounds(area, dpi);
                assert_eq!(a.bottom == area.bottom, width >= 640);
                for (pane, primary) in [(a, true), (b, false)] {
                    assert!(pane.right - pane.left >= px(MIN_PANE_WIDTH));
                    let (_, _, top) = toolbar_bounds(pane, dpi, primary);
                    assert!(pane.bottom - top >= px(90));
                }
            }
        }
    }

    #[test]
    fn wide_split_preserves_a_gutter_without_losing_the_last_pixel() {
        let area = RECT {
            left: 0,
            top: 0,
            right: 1101,
            bottom: 705,
        };
        let (first, second) = split_bounds(area, 96);
        assert_eq!((first.right, second.left, second.right), (550, 552, 1101));
        assert_eq!((first.bottom, second.bottom), (705, 705));
    }

    #[test]
    fn high_dpi_or_narrow_windows_stack_panes() {
        for (width, dpi) in [(1101, 144), (860, 96)] {
            let area = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: 705,
            };
            let (first, second) = split_bounds(area, dpi);
            assert_eq!((first.bottom, second.top, second.bottom), (352, 354, 705));
            assert_eq!((first.right, second.right), (width, width));
        }
    }
}
