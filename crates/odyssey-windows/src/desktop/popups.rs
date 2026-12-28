//! Native popup menus keep Windows keyboard navigation, cancellation, submenus
//! and accessibility names. Only the row painting is custom. The window can
//! receive owner-draw messages while TrackPopupMenu holds the App borrow.
use super::*;
use windows::{
    Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_CHECKED, ODS_SELECTED, ODT_MENU},
    core::PWSTR,
};

const ROW_HEIGHT: i32 = 29;
const DIVIDER: i32 = 9;

struct Menu(HMENU);
impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

struct Background(HBRUSH);
impl Drop for Background {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

struct Row {
    caption: String,
    shortcut: String,
    width: i32,
    key_width: i32,
    muted: bool,
    swatch: Option<u32>,
    divide: bool,
}

impl Row {
    fn new(id: usize, caption: &str, divide: bool) -> Self {
        let (name, key) = caption.split_once('\t').unwrap_or((caption, ""));
        Self {
            caption: name.replace("&&", "&"),
            shortcut: key.to_owned(),
            width: 264,
            key_width: if key.is_empty() { 0 } else { 104 },
            muted: id == 0,
            swatch: id
                .checked_sub(60)
                .and_then(|i| TAGS.get(i))
                .map(|tag| tag.1),
            divide,
        }
    }

    fn height(&self) -> i32 {
        ROW_HEIGHT + if self.divide { DIVIDER } else { 0 }
    }

    fn measure(&mut self, canvas: &Canvas) {
        let width = canvas.text_width(&self.caption, 14, false);
        if !self.shortcut.is_empty() {
            self.key_width = (canvas.text_width(&self.shortcut, 13, false) + 12).clamp(48, 164);
        }
        let swatch = if self.swatch.is_some() { 20 } else { 0 };
        self.width = (width + self.key_width + swatch + 48).clamp(190, 432);
    }

    fn paint(&self, dpi: u32, colors: paint::Palette, item: &DRAWITEMSTRUCT) {
        let canvas = Canvas::new(item.hDC, dpi);
        let logical = |n: i32| (n * 96 + dpi as i32 / 2) / dpi as i32;
        let area = item.rcItem;
        let x = logical(area.left);
        let mut y = logical(area.top);
        let width = logical(area.right) - x;
        let height = logical(area.bottom) - y;
        let active = !self.muted && item.itemState.0 & ODS_SELECTED.0 != 0;
        let text = if self.muted { colors.soft } else { colors.fg };
        canvas.fill(x, y, width, height, colors.bar);
        if self.divide {
            canvas.fill(x + 12, y + DIVIDER / 2, width - 24, 1, colors.edge);
            y += DIVIDER;
        }
        if active {
            canvas.round(x + 4, y + 1, width - 8, ROW_HEIGHT - 2, 6, colors.hover);
        }
        if item.itemState.0 & ODS_CHECKED.0 != 0 {
            canvas.icon(x + 8, y + 7, 16, "check", colors.accent);
        }
        let mut left = 28;
        if let Some(tint) = self.swatch {
            canvas.round(x + left, y + 9, 11, 11, 6, tint);
            left += 20;
        }
        let key = self.key_width;
        canvas.text(
            x + left,
            y,
            width - left - key - 13,
            ROW_HEIGHT,
            &self.caption,
            14,
            false,
            false,
            text,
        );
        if key > 0 {
            canvas.text(
                x + width - key - 8,
                y,
                key,
                ROW_HEIGHT,
                &self.shortcut,
                13,
                false,
                true,
                colors.soft,
            );
        }
    }
}

// dwItemData is a one-based row index, never a user pointer. No permanent
// copies of labels or file names live in the window or menu callback.
struct Display {
    dpi: u32,
    colors: paint::Palette,
    rows: Vec<Row>,
}
thread_local! {
    static ACTIVE: RefCell<Option<Display>> = const { RefCell::new(None) };
}

/// Called only from the window procedure, with the original Windows message
/// and its associated MEASUREITEMSTRUCT or DRAWITEMSTRUCT.
pub(super) unsafe fn owner_message(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let handled = l.0 != 0
        && w.0 == 0
        && ACTIVE.with_borrow(|state| {
            let Some(display) = state else {
                return false;
            };
            let find = |index: usize| display.rows.get(index.wrapping_sub(1));
            match msg {
                WM_MEASUREITEM => {
                    let item = unsafe { &mut *(l.0 as *mut MEASUREITEMSTRUCT) };
                    if item.CtlType != ODT_MENU {
                        return false;
                    }
                    let Some(row) = find(item.itemData) else {
                        return false;
                    };
                    let px = |n: i32| (n as u32 * display.dpi + 48) / 96;
                    item.itemHeight = px(row.height());
                    item.itemWidth = px(row.width);
                    true
                }
                WM_DRAWITEM => {
                    let item = unsafe { &*(l.0 as *const DRAWITEMSTRUCT) };
                    if item.CtlType != ODT_MENU {
                        return false;
                    }
                    let Some(row) = find(item.itemData) else {
                        return false;
                    };
                    let saved = unsafe { SaveDC(item.hDC) };
                    row.paint(display.dpi, display.colors, item);
                    if saved != 0 {
                        unsafe {
                            let _ = RestoreDC(item.hDC, saved);
                        }
                    }
                    true
                }
                _ => false,
            }
        });
    if handled {
        LRESULT(1)
    } else {
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }
}

fn section(id: usize) -> &'static str {
    match id {
        30..=37 | 25 | 26 | 109 | 110 | 115 | 183 => "View",
        39..=41 | 85 | 118 => "Search",
        43 | 103 | 104 => "Network",
        27 | 42 | 105 | 106 | 112 | 114 => "Applications",
        70..=73 => "Theme",
        _ => "",
    }
}

#[derive(Default)]
struct Definition {
    rows: Vec<Row>,
    system_style: bool,
}

fn high_contrast() -> bool {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    let mut settings = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            settings.cbSize,
            Some((&raw mut settings).cast()),
            Default::default(),
        )
        .is_ok()
            && settings.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
    }
}

impl Definition {
    fn insert(
        &mut self,
        parent: HMENU,
        id: usize,
        caption: &str,
        checked: bool,
        submenu: Option<Menu>,
        divide: bool,
    ) -> Result<()> {
        let mut text: Vec<u16> = caption.encode_utf16().chain([0]).collect();
        let mut item = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE | MIIM_DATA | MIIM_STRING | MIIM_ID | MIIM_STATE,
            fType: if self.system_style {
                MFT_STRING
            } else {
                MFT_OWNERDRAW
            },
            fState: if id == 0 {
                MFS_GRAYED
            } else if checked {
                MFS_CHECKED
            } else {
                MFS_ENABLED
            },
            wID: id as u32,
            dwTypeData: PWSTR(text.as_mut_ptr()),
            cch: (text.len() - 1) as u32,
            dwItemData: self.rows.len() + 1,
            ..Default::default()
        };
        if let Some(sub) = &submenu {
            item.fMask |= MIIM_SUBMENU;
            item.hSubMenu = sub.0;
        }
        // User32 copies the string and adopts the submenu only on success.
        unsafe {
            InsertMenuItemW(parent, u32::MAX, true, &item)?;
        }
        if let Some(sub) = submenu {
            std::mem::forget(sub);
        }
        if !self.system_style {
            self.rows.push(Row::new(id, caption, divide));
        }
        Ok(())
    }

    fn build(&mut self, a: A, language: usize, commands: &[(usize, String, bool)]) -> Result<Menu> {
        let root = Menu(unsafe { CreatePopupMenu()? });
        let mut groups = std::collections::BTreeMap::new();
        for (id, name, on) in commands {
            let group = if a == A::More { section(*id) } else { "" };
            let parent = if group.is_empty() {
                root.0
            } else if let Some(&menu) = groups.get(group) {
                menu
            } else {
                let sub = Menu(unsafe { CreatePopupMenu()? });
                let handle = sub.0;
                let caption = locale::translate(language, group);
                let divide = !self.rows.is_empty() && matches!(group, "View" | "Search" | "Theme");
                self.insert(root.0, 1, caption, false, Some(sub), divide)?;
                groups.insert(group, handle);
                handle
            };
            let caption = if *id == 0 || *id >= 200 {
                name.as_str()
            } else {
                locale::translate(language, name)
            };
            let divide = !self.rows.is_empty()
                && matches!(
                    (a, *id),
                    (A::Empty, 7 | 18 | 50 | 27)
                        | (A::Decorate, 10 | 20)
                        | (A::Sort, 25 | 118)
                        | (A::FilterOptions, 158 | 162 | 164 | 170)
                        | (A::More, 34 | 38 | 109)
                        | (A::Tag, 67)
                        | (A::Jobs, 14)
                );
            self.insert(parent, *id, caption, *on, None, divide)?;
        }
        Ok(root)
    }
}

pub(super) fn show(app: &App, a: A, pos: Pos, commands: &[(usize, String, bool)]) -> Result<usize> {
    let colors = paint::palette(app.prefs.theme);
    // Declare the brush first so the attached menu is destroyed before it.
    let background =
        Background(unsafe { CreateSolidBrush(COLORREF(colors.bar.swap_bytes() >> 8)) });
    let mut definition = Definition {
        system_style: high_contrast(),
        ..Default::default()
    };
    let menu = definition.build(a, app.prefs.language, commands)?;
    let mut rows = definition.rows;
    let mut point = POINT {
        x: app.px(pos.0),
        y: app.px(pos.1),
    };
    let mut flags = TPM_RETURNCMD | TPM_RIGHTBUTTON;
    if a != A::Empty && pos.1 < 58 {
        point.x = app.px((pos.0 + 16).min(app.size().0 - 4));
        point.y = app.px(49);
        flags |= TPM_RIGHTALIGN;
    } else if a == A::Select {
        flags |= TPM_RIGHTALIGN | TPM_BOTTOMALIGN;
    }
    unsafe {
        let _ = ClientToScreen(app.hwnd, &mut point);
        if definition.system_style {
            return Ok(
                TrackPopupMenu(menu.0, flags, point.x, point.y, None, app.hwnd, None).0 as usize,
            );
        }
        if !background.0.is_invalid() {
            let _ = SetMenuInfo(
                menu.0,
                &MENUINFO {
                    cbSize: size_of::<MENUINFO>() as u32,
                    fMask: MIM_BACKGROUND | MIM_APPLYTOSUBMENUS,
                    hbrBack: background.0,
                    ..Default::default()
                },
            );
        }
    }
    let dpi = app.dpi.max(1);
    let dc = unsafe { GetDC(Some(app.hwnd)) };
    if !dc.is_invalid() {
        {
            let canvas = Canvas::new(dc, dpi);
            for row in &mut rows {
                row.measure(&canvas);
            }
        }
        unsafe {
            let _ = ReleaseDC(Some(app.hwnd), dc);
        }
    }
    let previous = ACTIVE.replace(Some(Display { dpi, colors, rows }));
    let choice = unsafe { TrackPopupMenu(menu.0, flags, point.x, point.y, None, app.hwnd, None) }.0;
    ACTIVE.set(previous);
    Ok(choice as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouped_items_keep_windows_labels_and_command_state() -> Result<()> {
        let mut definition = Definition::default();
        let menu = definition.build(
            A::More,
            0,
            &[
                (28, "New tab\tCtrl+T".into(), false),
                (30, "Icons\tCtrl+1".into(), true),
                (31, "List\tCtrl+2".into(), false),
                (0, "Not available".into(), false),
            ],
        )?;
        let rows = definition.rows;
        assert_eq!(rows[0].caption, "New tab");
        assert_eq!(rows[0].shortcut, "Ctrl+T");
        assert_eq!(rows[1].caption, "View");
        assert_eq!(rows[2].caption, "Icons");
        assert!(rows[4].muted);
        unsafe {
            assert_eq!(GetMenuItemCount(Some(menu.0)), 3);
            let views = GetSubMenu(menu.0, 1);
            assert_eq!(GetMenuItemCount(Some(views)), 2);
            let mut item = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID | MIIM_STATE | MIIM_DATA | MIIM_FTYPE,
                ..Default::default()
            };
            GetMenuItemInfoW(views, 0, true, &mut item)?;
            assert_eq!(item.dwItemData, 3);
            assert_eq!(item.wID, 30);
            assert!(item.fState.0 & MFS_CHECKED.0 != 0);
            assert!(item.fType.0 & MFT_OWNERDRAW.0 != 0);
        }
        Ok(())
    }

    #[test]
    fn high_contrast_uses_windows_measurement_and_paint() -> Result<()> {
        let mut definition = Definition {
            system_style: true,
            ..Default::default()
        };
        let menu = definition.build(A::Select, 0, &[(1, "Select all\tCtrl+A".into(), false)])?;
        assert!(definition.rows.is_empty());
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE,
            ..Default::default()
        };
        unsafe {
            GetMenuItemInfoW(menu.0, 0, true, &mut info)?;
        }
        assert!(info.fType.0 & MFT_OWNERDRAW.0 == 0);
        Ok(())
    }

    #[test]
    fn labels_do_not_display_mnemonic_escape_or_drop_shortcut() {
        let row = Row::new(201, "Copy Music && Videos\tCtrl+C", false);
        assert_eq!(row.caption, "Copy Music & Videos");
        assert_eq!(row.shortcut, "Ctrl+C");
        assert_eq!(Row::new(60, "Red", false).swatch, Some(TAGS[0].1));
        assert!(row.swatch.is_none());
    }
}
