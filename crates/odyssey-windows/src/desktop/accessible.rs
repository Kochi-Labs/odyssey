//! Shared MSAA and UI Automation data for the custom-drawn viewport. Expose simple child IDs over
//! the existing hit list. The provider lives in the window's COM apartment
//! and never keeps references into a folder or duplicates the listing.
use super::{
    A, APP, App, Area, Pane, TAGS, View, basename, fmt_bytes,
    locale::{status, translate},
};
use std::cell::Cell;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::ClientToScreen,
        System::{
            Com::*,
            Variant::{VARIANT, VT_I4},
        },
        UI::{
            Accessibility::*, Controls::STATE_SYSTEM_FOCUSABLE, Input::KeyboardAndMouse::GetFocus,
            WindowsAndMessaging::*,
        },
    },
    core::{BSTR, Error, GUID, Interface, PCWSTR, Result, implement},
};

#[path = "uia.rs"]
mod uia;

pub(super) const INVOKE: u32 = WM_APP + 39;

type FocusState = (usize, usize, u64, usize, i32);

#[derive(PartialEq)]
struct Request {
    action: A,
    generation: u64,
    window: usize,
    target: Option<std::path::PathBuf>,
    command: usize,
}

impl Request {
    fn new(a: &App, action: A, command: usize) -> Self {
        let target = match action {
            A::Item(side, i) => pane(a, side).map(|p| p.folder.item(i)),
            _ => None,
        };
        Self {
            action,
            generation: a.generation,
            window: a.hwnd.0 as usize,
            target,
            command,
        }
    }
}

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static LAST: Cell<Option<FocusState>> = const { Cell::new(None) };
    static REQUEST: Cell<Option<Request>> = const { Cell::new(None) };
}

fn pane(a: &App, side: usize) -> Option<&Pane> {
    match side {
        0 => Some(&a.tab().left),
        1 => a.tab().right.as_ref(),
        _ => None,
    }
}

// The grid keeps a small overscan margin. Only expose rectangles intersecting
// the viewport so scrolling updates hit tests as well as visual content.
fn children(a: &App) -> impl Iterator<Item = (Area, A)> + '_ {
    a.hits.iter().copied().filter_map(move |(mut r, act)| {
        if matches!(act, A::Body(_) | A::Empty | A::Drag | A::Scroll(_)) {
            return None;
        }
        if let A::Item(side, i) = act {
            let p = pane(a, side)?;
            if i >= p.folder.len() {
                return None;
            }
            let Area(x, y, w, h) = p.body;
            let left = x.max(r.0);
            let top = y.max(r.1);
            r = Area(
                left,
                top,
                (r.0 + r.2).min(x + w) - left,
                (r.1 + r.3).min(y + h) - top,
            );
        }
        (r.2 > 0 && r.3 > 0).then_some((r, act))
    })
}

fn focus(a: &App) -> i32 {
    if let Some(f) = a.finder.as_ref() {
        return children(a)
            .position(|(_, act)| act == A::Command(f.cursor))
            .map_or(0, |n| n as i32 + 1);
    }
    if a.editing.is_some() || unsafe { GetFocus() } != a.hwnd {
        return 0;
    }
    let Some(i) = a.pane().folder.focus else {
        return 0;
    };
    children(a)
        .position(|(_, action)| action == A::Item(a.tab().side, i))
        .map_or(0, |i| i as i32 + 1)
}

pub(super) fn announcement(a: &App) -> Option<impl FnOnce() + 'static + use<>> {
    if !ACTIVE.get() {
        return None;
    }
    let id = focus(a);
    let state = (
        a.tab,
        a.tab().side,
        a.generation,
        a.pane().folder.selected.len(),
        id,
    );
    if LAST.replace(Some(state)) == Some(state) {
        return None;
    }
    let hwnd = a.hwnd;
    let fire = uia::announcement(a, id as usize);
    Some(move || {
        fire();
        unsafe {
            if id > 0 {
                NotifyWinEvent(EVENT_OBJECT_FOCUS, hwnd, OBJID_CLIENT.0, id);
            }
            NotifyWinEvent(EVENT_OBJECT_SELECTIONWITHIN, hwnd, OBJID_CLIENT.0, 0);
        }
    })
}

pub(super) fn object(hwnd: HWND, w: WPARAM, l: LPARAM) -> LRESULT {
    ACTIVE.set(true);
    if l.0 as i32 == UiaRootObjectId {
        return uia::object(hwnd, w, l);
    }
    let client: IAccessible = Client {
        window: hwnd.0 as usize,
    }
    .into();
    unsafe { LresultFromObject(&IAccessible::IID, w, &client) }
}

fn node(a: &App, id: usize) -> Result<(Area, A)> {
    if id == 0 {
        let (w, h) = a.size();
        return Ok((Area(0, 0, w, h), A::Empty));
    }
    children(a).nth(id - 1).ok_or_else(|| E_INVALIDARG.into())
}

pub(super) fn name(a: &App, action: A) -> String {
    let language = a.prefs.language;
    let label = match action {
        A::Command(i) => {
            return a
                .finder
                .as_ref()
                .and_then(|f| f.label(i))
                .map(str::to_owned)
                .unwrap_or_default();
        }
        A::Item(s, i) => {
            return pane(a, s)
                .and_then(|p| p.folder.get(i))
                .map(|e| {
                    let title = e.display(true);
                    if e.dir {
                        format!("{title}, {}", translate(language, "folder"))
                    } else {
                        format!("{title}, {}", fmt_bytes(e.size))
                    }
                })
                .unwrap_or_default();
        }
        A::Crumb(i) => {
            return a
                .pane()
                .folder
                .path
                .ancestors()
                .nth(i)
                .map(basename)
                .unwrap_or_default();
        }
        A::Parent(s, depth, i) => {
            return pane(a, s)
                .and_then(|p| p.ancestors.get(depth)?.folder.get(i))
                .map(|e| e.display(true).into_owned())
                .unwrap_or_default();
        }
        A::Header(_, i) => ["Name", "Size", "Type", "Modified"]
            .get(i)
            .copied()
            .unwrap_or("Sort"),
        A::Tab(i) => return a.tabs.get(i).map(|t| t.pane().name()).unwrap_or_default(),
        A::Favorite(i) => return a.prefs.pins.get(i).map(|p| basename(p)).unwrap_or_default(),
        A::Drive(i) => {
            return a
                .drives
                .get(i)
                .map(|p| p.display().to_string())
                .unwrap_or_default();
        }
        A::Label(i) => TAGS.get(i).map_or("Starred", |v| v.0),
        A::Places(0) => "Recents",
        A::Places(1) => "Shared",
        A::Places(_) => "Applications",
        A::Close => "Close window",
        A::Min => "Minimize",
        A::Max => "Maximize or restore",
        A::Sidebar => "Toggle sidebar",
        A::Back => "Back",
        A::Forward => "Forward",
        A::Up => "Parent folder",
        A::Home => "Home",
        A::Refresh => "Refresh",
        A::Path => "Edit folder path",
        A::View(View::Grid) => "Grid view",
        A::View(View::List) => "List view",
        A::View(View::Columns) => "Columns view",
        A::View(View::Gallery) => "Gallery view",
        A::New => "New folder",
        A::Share => "Share",
        A::Tag => "Tags",
        A::Sort => "Sort",
        A::Groups => "Group",
        A::Index => "Search index",
        A::Language => "Language",
        A::Jobs => "File operations",
        A::Decorate => "Customize folders…",
        A::Toolbar => "Customize toolbar…",
        A::More => "More options",
        A::Search => "Search",
        A::Split => "Toggle split view",
        A::NewTab => "New tab",
        A::CloseTab(_) => "Close tab",
        A::Preview => "Toggle preview",
        A::PreviewClose => "Close preview",
        A::Zoom(-1) => "Zoom out",
        A::Zoom(1) => "Zoom in",
        A::Zoom(_) => "Reset zoom",
        A::Select => "Selection",
        A::Down => "Open selected folder",
        A::Pin => "Pin folder",
        A::TrashBin => "Recycle Bin",
        A::Connect => "Connect to server",
        A::FilterOptions => "Search options",
        A::ClearFilter => "Clear filter",
        A::CancelEdit => "Cancel",
        A::Restore => "Undo",
        _ => {
            let folder = &a.pane().folder;
            let summary = status(language, folder.len(), folder.selected.len(), None);
            return format!("Odyssey, {}, {summary}", a.pane().name());
        }
    };
    translate(language, label).to_owned()
}

fn role(act: A) -> u32 {
    match act {
        A::Item(..) => ROLE_SYSTEM_LISTITEM,
        A::Tab(_) => ROLE_SYSTEM_PAGETAB,
        A::Header(..) => ROLE_SYSTEM_COLUMNHEADER,
        A::Empty => ROLE_SYSTEM_LIST,
        _ => ROLE_SYSTEM_PUSHBUTTON,
    }
}

fn selected(a: &App, act: A) -> bool {
    match act {
        A::Item(s, i) => pane(a, s).is_some_and(|p| p.folder.selected.contains(&i)),
        A::Tab(i) => a.tab == i,
        A::View(v) => a.pane().view == v,
        A::Preview => a.pane().show_preview,
        A::Split => a.tab().right.is_some(),
        _ => false,
    }
}

// Defer invocation until the accessibility call returns. Reject the request
// if the hit list was repainted or navigation started in the meantime.
pub(super) fn invoke(a: &mut App, w: WPARAM, l: LPARAM) -> Result<()> {
    let Some(request) = REQUEST.take() else {
        return Ok(());
    };
    if a.paint_count as isize != l.0 || (a.editing.is_some() && a.finder.is_none()) {
        return Ok(());
    }
    let Ok((r, act)) = node(a, w.0 >> 1) else {
        return Ok(());
    };
    let pos = (r.0 + r.2 / 2, r.1 + r.3 / 2);
    if a.hit(pos) != act || act == A::Empty || request != Request::new(a, act, w.0) {
        return Ok(());
    }
    if let A::Item(..) = act {
        a.press(pos, WM_LBUTTONDOWN)?;
        a.release(pos)?;
        if w.0 & 1 != 0 {
            a.press(pos, WM_LBUTTONDBLCLK)?;
            a.release(pos)?;
        }
        Ok(())
    } else if w.0 & 1 != 0 {
        a.act(act, pos)
    } else {
        Ok(())
    }
}

#[implement(IAccessible)]
struct Client {
    window: usize,
}

fn missing<T>() -> Result<T> {
    Err(Error::from_hresult(S_FALSE))
}
fn unsupported<T>() -> Result<T> {
    Err(E_NOTIMPL.into())
}
fn read_app<T>(window: usize, run: impl FnOnce(&App) -> Result<T>) -> Result<T> {
    APP.with(|slot| {
        let slot = slot
            .try_borrow()
            .map_err(|_| Error::from(RPC_E_SERVERCALL_RETRYLATER))?;
        let app = slot
            .as_ref()
            .filter(|a| a.hwnd.0 as usize == window)
            .ok_or_else(|| Error::from(E_FAIL))?;
        run(app)
    })
}

fn queue(a: &App, id: usize, act: A, activate: bool) -> Result<()> {
    if id == 0 || (!activate && !matches!(act, A::Item(..))) {
        return unsupported();
    }
    if let Some(existing) = REQUEST.take() {
        REQUEST.set(Some(existing));
        return Err(RPC_E_SERVERCALL_RETRYLATER.into());
    }
    let command = (id << 1) | usize::from(activate);
    let request = Request::new(a, act, command);
    unsafe {
        PostMessageW(
            Some(a.hwnd),
            INVOKE,
            WPARAM(command),
            LPARAM(a.paint_count as isize),
        )?;
    }
    REQUEST.set(Some(request));
    Ok(())
}

fn hit_test(a: &App, x: i32, y: i32) -> Result<usize> {
    let mut point = POINT { x, y };
    unsafe {
        windows::Win32::Graphics::Gdi::ScreenToClient(a.hwnd, &mut point).ok()?;
    }
    let pos = a.logical((point.x, point.y));
    if !node(a, 0)?.0.has(pos) {
        return missing();
    }
    let id = children(a)
        .enumerate()
        .filter(|(_, (r, _))| r.has(pos))
        .map(|(i, _)| i + 1)
        .last()
        .unwrap_or(0);
    Ok(id)
}

impl Client_Impl {
    fn read<T>(&self, run: impl FnOnce(&App) -> Result<T>) -> Result<T> {
        read_app(self.window, run)
    }
    fn lookup<T>(
        &self,
        child: &VARIANT,
        run: impl FnOnce(&App, usize, Area, A) -> Result<T>,
    ) -> Result<T> {
        if child.vt() != VT_I4 {
            return Err(E_INVALIDARG.into());
        }
        // VT_I4 selects lVal. Avoid coercion through Shell helpers, which
        // can be unavailable on compatibility layers.
        let value = unsafe { child.Anonymous.Anonymous.Anonymous.lVal };
        let id = usize::try_from(value).map_err(|_| Error::from(E_INVALIDARG))?;
        self.read(|a| {
            let (r, action) = node(a, id)?;
            run(a, id, r, action)
        })
    }
    fn dispatch(&self, child: &VARIANT, activate: bool) -> Result<()> {
        self.lookup(child, |a, id, _, act| queue(a, id, act, activate))
    }
}

impl IDispatch_Impl for Client_Impl {
    fn GetTypeInfoCount(&self) -> Result<u32> {
        Ok(0)
    }
    fn GetTypeInfo(&self, _: u32, _: u32) -> Result<ITypeInfo> {
        unsupported()
    }
    fn GetIDsOfNames(
        &self,
        _: *const GUID,
        _: *const PCWSTR,
        _: u32,
        _: u32,
        _: *mut i32,
    ) -> Result<()> {
        unsupported()
    }
    fn Invoke(
        &self,
        _: i32,
        _: *const GUID,
        _: u32,
        _: DISPATCH_FLAGS,
        _: *const DISPPARAMS,
        _: *mut VARIANT,
        _: *mut EXCEPINFO,
        _: *mut u32,
    ) -> Result<()> {
        unsupported()
    }
}

impl IAccessible_Impl for Client_Impl {
    fn accParent(&self) -> Result<IDispatch> {
        let mut parent = std::ptr::null_mut();
        let hwnd = HWND(self.window as _);
        unsafe {
            AccessibleObjectFromWindow(hwnd, OBJID_WINDOW.0 as u32, &IDispatch::IID, &mut parent)?;
            if parent.is_null() {
                return missing();
            }
            Ok(IDispatch::from_raw(parent))
        }
    }
    fn accChildCount(&self) -> Result<i32> {
        self.read(|a| Ok(children(a).count() as i32))
    }
    fn get_accChild(&self, _: &VARIANT) -> Result<IDispatch> {
        missing()
    }
    fn get_accName(&self, child: &VARIANT) -> Result<BSTR> {
        self.lookup(child, |a, _, _, act| Ok(BSTR::from(name(a, act).as_str())))
    }
    fn get_accValue(&self, child: &VARIANT) -> Result<BSTR> {
        self.lookup(child, |a, _, _, act| {
            if matches!(act, A::Path | A::Empty) {
                Ok(BSTR::from(a.pane().folder.path.to_string_lossy().as_ref()))
            } else {
                missing()
            }
        })
    }
    fn get_accRole(&self, child: &VARIANT) -> Result<VARIANT> {
        self.lookup(child, |_, _, _, act| Ok(VARIANT::from(role(act) as i32)))
    }
    fn get_accState(&self, child: &VARIANT) -> Result<VARIANT> {
        self.lookup(child, |a, id, _, act| {
            let mut state = if matches!(act, A::Item(..)) {
                STATE_SYSTEM_SELECTABLE | STATE_SYSTEM_FOCUSABLE.0 | STATE_SYSTEM_MULTISELECTABLE
            } else {
                0
            };
            if selected(a, act) {
                state |= STATE_SYSTEM_SELECTED
            }
            if focus(a) == id as i32 && unsafe { GetFocus() } == a.hwnd {
                state |= STATE_SYSTEM_FOCUSED;
            }
            Ok(VARIANT::from(state as i32))
        })
    }
    fn get_accDescription(&self, child: &VARIANT) -> Result<BSTR> {
        self.lookup(child, |a, id, _, _| {
            if id == 0 && !a.message.is_empty() {
                Ok(BSTR::from(a.message.as_str()))
            } else {
                missing()
            }
        })
    }
    fn get_accHelp(&self, _: &VARIANT) -> Result<BSTR> {
        missing()
    }
    fn get_accHelpTopic(&self, _: *mut BSTR, _: &VARIANT) -> Result<i32> {
        unsupported()
    }
    fn get_accKeyboardShortcut(&self, child: &VARIANT) -> Result<BSTR> {
        self.lookup(child, |_, _, _, act| match uia::shortcut(act) {
            "" => missing(),
            key => Ok(BSTR::from(key)),
        })
    }
    fn accFocus(&self) -> Result<VARIANT> {
        self.read(|a| {
            Ok(if unsafe { GetFocus() } == a.hwnd {
                VARIANT::from(focus(a))
            } else {
                VARIANT::default()
            })
        })
    }
    fn accSelection(&self) -> Result<VARIANT> {
        self.read(|a| {
            Ok(children(a)
                .position(|(_, act)| {
                    matches!(act,A::Item(side,_) if side==a.tab().side) && selected(a, act)
                })
                .map_or_else(VARIANT::default, |id| VARIANT::from(id as i32 + 1)))
        })
    }
    fn get_accDefaultAction(&self, child: &VARIANT) -> Result<BSTR> {
        self.lookup(child, |a, _, _, act| match act {
            A::Empty => missing(),
            A::Item(..) => Ok(BSTR::from(translate(a.prefs.language, "Open"))),
            _ => Ok(BSTR::from(translate(a.prefs.language, "Press"))),
        })
    }
    fn accSelect(&self, flags: i32, child: &VARIANT) -> Result<()> {
        if flags == 0 || flags as u32 & !(SELFLAG_TAKEFOCUS | SELFLAG_TAKESELECTION) != 0 {
            return unsupported();
        }
        self.dispatch(child, false)
    }
    fn accLocation(
        &self,
        left: *mut i32,
        top: *mut i32,
        width: *mut i32,
        height: *mut i32,
        child: &VARIANT,
    ) -> Result<()> {
        if [left, top, width, height].iter().any(|p| p.is_null()) {
            return Err(E_POINTER.into());
        }
        self.lookup(child, |a, _, r, _| {
            let mut origin = POINT {
                x: a.px(r.0),
                y: a.px(r.1),
            };
            // All four out-parameters are borrowed for this COM call.
            unsafe {
                ClientToScreen(a.hwnd, &mut origin).ok()?;
                *left = origin.x;
                *top = origin.y;
                *width = a.px(r.2);
                *height = a.px(r.3);
            }
            Ok(())
        })
    }
    fn accNavigate(&self, dir: i32, child: &VARIANT) -> Result<VARIANT> {
        self.lookup(child, |a, id, _, _| {
            let count = children(a).count();
            match dir as u32 {
                NAVDIR_FIRSTCHILD if id == 0 && count > 0 => Ok(VARIANT::from(1)),
                NAVDIR_LASTCHILD if id == 0 && count > 0 => Ok(VARIANT::from(count as i32)),
                NAVDIR_NEXT if id > 0 && id < count => Ok(VARIANT::from(id as i32 + 1)),
                NAVDIR_PREVIOUS if id > 1 => Ok(VARIANT::from(id as i32 - 1)),
                _ => missing(),
            }
        })
    }
    fn accHitTest(&self, x: i32, y: i32) -> Result<VARIANT> {
        self.read(|a| {
            let id = hit_test(a, x, y)?;
            Ok(VARIANT::from(id as i32))
        })
    }
    fn accDoDefaultAction(&self, child: &VARIANT) -> Result<()> {
        self.dispatch(child, true)
    }
    fn put_accName(&self, _: &VARIANT, _: &BSTR) -> Result<()> {
        unsupported()
    }
    fn put_accValue(&self, _: &VARIANT, _: &BSTR) -> Result<()> {
        unsupported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_and_toolbar_roles_and_detached_client() {
        assert_eq!(role(A::Item(0, 42)), ROLE_SYSTEM_LISTITEM);
        assert_eq!(role(A::View(View::List)), ROLE_SYSTEM_PUSHBUTTON);
        assert_eq!(role(A::Header(0, 0)), ROLE_SYSTEM_COLUMNHEADER);
        let client: IAccessible = Client { window: 0 }.into();
        unsafe {
            assert!(client.accChildCount().is_err());
            assert!(client.get_accName(&VARIANT::from(-1)).is_err());
        }
    }
}
