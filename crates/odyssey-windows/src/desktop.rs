//! Odyssey's window. Only the current viewport has drawing and hit records.
//! The native Shell is still available via --shell, for namespace providers.
use crate::{
    draw::Canvas,
    model::{self, Folder, Sort},
    operations as ops,
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Instant,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{EM_SETLIMITTEXT, EM_SETSEL, WM_MOUSELEAVE},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::*,
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};
// Keep optional system libraries off the startup path. Each declaration
// pairs a named export with its Windows SDK ABI. The process keeps one
// reference per module so these function pointers cannot outlive it.
macro_rules! optional_windows_api {
    ($api:ident, $library:literal, { $($field:ident: $signature:ty => $name:literal),+ $(,)? }) => {
        struct $api { $( $field: $signature ),+ }
        impl $api {
            fn get() -> Option<&'static Self> {
                use std::sync::OnceLock;
                use windows::{Win32::System::LibraryLoader::*,core::{s,w}};
                static API: OnceLock<Option<$api>> = OnceLock::new();
                API.get_or_init(|| unsafe {
                    type Proc = unsafe extern "system" fn() -> isize;
                    let lib=LoadLibraryExW(w!($library),None,LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
                    Some(Self {
                        $($field: std::mem::transmute::<Proc,$signature>(
                            GetProcAddress(lib,s!($name))?
                        )),+
                    })
                }).as_ref()
            }
        }
    }
}

mod accessible;
mod actions;
mod appearance;
mod archives;
mod bulk;
mod commands;
mod compare;
mod filters;
mod history;
mod index;
mod integrations;
pub(crate) mod journal;
mod library;
mod locale;
mod media;
mod metrics;
mod network;
mod paint;
mod popups;
mod preview;
mod queue;
mod resume;
mod search;
mod terminal;
mod watch;
use library::Preferences;
use preview::Preview;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
const READY: u32 = WM_APP + 12;
const TIP: usize = 73;
const TICK: usize = 71;
const CHECK: usize = 72;
const STATUS: u32 = WM_APP + 14;
const CHANGE: u32 = WM_APP + 13;
const TAGS: [(&str, u32); 7] = [
    ("Red", 0xff5d55),
    ("Orange", 0xff9833),
    ("Yellow", 0xffcd38),
    ("Green", 0x42c764),
    ("Blue", 0x3098fa),
    ("Purple", 0xaf69dd),
    ("Gray", 0x959599),
];
type Pos = (i32, i32);
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Area(i32, i32, i32, i32);
impl Area {
    fn has(self, (x, y): Pos) -> bool {
        x >= self.0 && x < self.0 + self.2 && y >= self.1 && y < self.1 + self.3
    }
    fn clips(self, other: Self) -> bool {
        self.0 < other.0 + other.2
            && other.0 < self.0 + self.2
            && self.1 < other.1 + other.3
            && other.1 < self.1 + self.3
    }
    fn between((x, y): Pos, (u, v): Pos) -> Self {
        Self(x.min(u), y.min(v), (x - u).abs() + 1, (y - v).abs() + 1)
    }
}
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum View {
    #[default]
    Grid,
    List,
    Columns,
    Gallery,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Edit {
    Commands,
    Address,
    Search,
    IndexQuery,
    Exclusions,
    Bulk,
    Rename,
    New,
    Connect,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Command(usize),
    Close,
    Min,
    Max,
    Sidebar,
    Back,
    Forward,
    Up,
    Home,
    Refresh,
    Path,
    View(View),
    New,
    Share,
    Tag,
    Sort,
    Groups,
    Index,
    Language,
    Jobs,
    More,
    Toolbar,
    Decorate,
    Search,
    Split,
    NewTab,
    Tab(usize),
    CloseTab(usize),
    Preview,
    Zoom(i32),
    Select,
    Down,
    Pin,
    TrashBin,
    Connect,
    Drive(usize),
    Favorite(usize),
    Label(usize),
    Places(usize),
    Crumb(usize),
    Item(usize, usize),
    Body(usize),
    Parent(usize, usize, usize),
    Header(usize, usize),
    Scroll(usize),
    Drag,
    FilterOptions,
    ClearFilter,
    CancelEdit,
    Restore,
    PreviewClose,
    Empty,
}
use Action as A;
struct Column {
    folder: Folder,
    scroll: i32,
    max: i32,
    body: Area,
}
struct Pane {
    folder: Folder,
    view: View,
    grouped: bool,
    scroll: i32,
    cols: usize,
    max: i32,
    body: Area,
    space: Option<(u64, u64)>,
    title: Option<String>,
    saved_filters: Vec<(model::Filter, String)>,
    ancestors: Vec<Column>,
    before_columns: View,
    zoom: i32,
    preview: Option<Preview>,
    show_preview: bool,
}
impl Pane {
    fn new(folder: Folder, view: View) -> Self {
        let space = model::space(&folder.path);
        Self {
            folder,
            view,
            grouped: false,
            scroll: 0,
            cols: 1,
            max: 0,
            body: Area::default(),
            space,
            title: None,
            saved_filters: vec![],
            ancestors: vec![],
            before_columns: View::List,
            zoom: 76,
            preview: None,
            show_preview: false,
        }
    }
    fn name(&self) -> String {
        self.title
            .clone()
            .unwrap_or_else(|| basename(&self.folder.path))
    }
    fn update(&mut self) {
        self.scroll = 0;
        self.title = None;
        self.preview = None;
        // Back, Up and sibling jumps retain only the branch still in use.
        while self
            .ancestors
            .last()
            .is_some_and(|c| Some(c.folder.path.as_path()) != self.folder.path.parent())
        {
            let last = self.ancestors.pop().unwrap();
            if last.folder.path == self.folder.path {
                self.scroll = last.scroll;
            }
        }
        self.space = model::space(&self.folder.path);
    }
    fn current(&self) -> Option<usize> {
        self.folder
            .focus
            .filter(|i| self.folder.selected.contains(i))
            .or_else(|| self.folder.selected.first().copied())
    }
    fn selected(&self) -> Option<PathBuf> {
        self.current().map(|i| self.folder.item(i))
    }
    fn enter(&mut self, path: PathBuf, listing: model::Listing) {
        if self.view == View::Columns
            && self.title.is_none()
            && path.parent() == Some(&self.folder.path)
        {
            // Share packed listings without cloning selection or triggering disk reads.
            // Charge even shared storage to this pane to keep deep paths bounded.
            const CAP: usize = 4 * 1024 * 1024;
            let bytes = self.folder.snapshot_bytes();
            while !self.ancestors.is_empty()
                && (self.ancestors.len() >= 6
                    || self
                        .ancestors
                        .iter()
                        .map(|c| c.folder.snapshot_bytes())
                        .sum::<usize>()
                        + bytes
                        > CAP)
            {
                self.ancestors.remove(0);
            }
            if bytes <= CAP {
                self.ancestors.push(Column {
                    folder: self.folder.split_snapshot(),
                    scroll: self.scroll,
                    body: Area::default(),
                    max: 0,
                });
            }
        }
        self.folder.apply(path, listing);
        self.update();
    }
    fn zoom_index(zoom: i32) -> usize {
        ((zoom.clamp(68, 108) - 68 + 4) / 8) as usize
    }
    fn row(&self, zoom: i32) -> i32 {
        match self.view {
            View::Grid => zoom + 70,
            View::Gallery => zoom + 62,
            _ => [16, 20, 24, 32, 48, 64][Self::zoom_index(zoom)] + 14,
        }
    }
    fn ensure(&mut self, i: usize, zoom: i32) {
        let row = self.row(zoom);
        let span = if self.view == View::Gallery {
            self.body.2
        } else {
            self.body.3
        };
        let top = i32::try_from(i / self.cols.max(1))
            .unwrap_or(i32::MAX)
            .saturating_mul(row)
            .saturating_add(match self.view {
                View::Gallery => 0,
                View::Grid => 6,
                _ => 4,
            });
        if top < self.scroll {
            self.scroll = top
        }
        if top.saturating_add(row) > self.scroll.saturating_add(span) {
            self.scroll = (top.saturating_add(row) - span.max(0)).max(0)
        }
    }
}
struct Tab {
    terminal: Option<Box<terminal::Panel>>,
    left: Pane,
    right: Option<Pane>,
    side: usize,
}
impl Tab {
    fn new(p: Pane) -> Self {
        Self {
            terminal: None,
            left: p,
            right: None,
            side: 0,
        }
    }
    fn pane(&self) -> &Pane {
        if self.side == 1 {
            self.right.as_ref().unwrap_or(&self.left)
        } else {
            &self.left
        }
    }
    fn pane_mut(&mut self) -> &mut Pane {
        if self.side == 1 {
            self.right.as_mut().unwrap_or(&mut self.left)
        } else {
            &mut self.left
        }
    }
}
struct Flight {
    start: Instant,
    from: Pos,
    to: Pos,
    name: String,
    dir: bool,
}
struct Drag {
    start: Pos,
    at: Pos,
    base: BTreeSet<usize>,
    scroll: bool,
    files: bool,
}
struct App {
    hwnd: HWND,
    dpi: u32,
    edit: HWND,
    player: media::Player,
    bulk_paths: Vec<PathBuf>,
    font: HFONT,
    editing: Option<Edit>,
    finder: Option<Box<commands::Finder>>,
    edit_target: Option<PathBuf>,
    prefs: Preferences,
    home: PathBuf,
    drives: Vec<PathBuf>,
    tabs: Vec<Tab>,
    tab: usize,
    hits: Vec<(Area, A)>,
    hover: Pos,
    drag: Option<Drag>,
    rail_offset: i32,
    rail_max: i32,
    rail_bounds: Area,
    sidebar_override: bool,
    zoom_drag: bool,
    tooltip: bool,
    trash_pos: Pos,
    animation: Vec<Flight>,
    returning: Vec<PathBuf>,
    undo: Vec<history::Entry>,
    history: Vec<String>,
    message: String,
    painted: bool,
    paint_count: u32,
    pending: bool,
    queue: std::collections::VecDeque<queue::Transfer>,
    job_cancel: Option<Arc<AtomicBool>>,
    smoke_stage: usize,
    watches: [Option<watch::Watch>; 2],
    deferred: Vec<watch::Update>,
    redo: Option<history::Entry>,
    tiles: preview::Tiles,
    reveal: Option<PathBuf>,
    preview_busy: bool,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    tx: mpsc::Sender<Reply>,
    rx: mpsc::Receiver<Reply>,
}
enum Reply {
    History(Box<history::Outcome>),
    Notice(String),
    BackgroundFailure(String),
    Compared(compare::Comparison, PathBuf),
    Updated(watch::Update),
    Contents(String, Vec<String>),
    Preview(Preview),
    Tiles(u64, Vec<preview::Tile>),
    Found(u64, PathBuf, String, io::Result<(Vec<model::Entry>, usize)>),
    Loaded(u64, PathBuf, io::Result<model::Listing>),
    Done(String),
    Deleted(ops::Undo, u64),
    Restored(ops::Undo),
    RestoreFailed(ops::Undo, String),
    Failed(String),
    Cancelled,
}
fn basename(p: &Path) -> String {
    p.file_name()
        .unwrap_or(p.as_os_str())
        .to_string_lossy()
        .into_owned()
}
fn io_error(e: io::Error) -> Error {
    Error::new(E_FAIL, e.to_string())
}
fn fmt_bytes(n: u64) -> String {
    let units = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    let mut x = n as f64;
    let mut i = 0;
    while x >= 1000. && i < units.len() - 1 {
        x /= 1000.;
        i += 1
    }
    if i == 0 {
        format!("{n} bytes")
    } else {
        format!("{x:.1} {}", units[i])
    }
}
fn down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

fn unpack(lp: LPARAM) -> Pos {
    (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32)
}
impl App {
    fn tab(&self) -> &Tab {
        &self.tabs[self.tab]
    }
    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.tab]
    }
    fn pane(&self) -> &Pane {
        self.tab().pane()
    }
    fn p(&mut self) -> &mut Pane {
        self.tab_mut().pane_mut()
    }
    fn side(&mut self, i: usize) {
        let t = self.tab_mut();
        t.side = if t.right.is_some() { i.min(1) } else { 0 }
    }
    fn auto_hide_rail(&self, w: i32) -> bool {
        w < 820 || self.tab().right.is_some() || self.pane().view == View::Columns
    }
    fn show_rail(&self, w: i32) -> bool {
        if self.auto_hide_rail(w) {
            self.sidebar_override && w >= 600
        } else {
            self.prefs.sidebar
        }
    }
    fn tab_height(&self) -> i32 {
        if self.tabs.len() > 1 { 41 } else { 0 }
    }
    fn zoom(&self) -> i32 {
        self.pane().zoom
    }
    fn px(&self, n: i32) -> i32 {
        n * self.dpi as i32 / 96
    }
    fn logical(&self, (x, y): Pos) -> Pos {
        (x * 96 / self.dpi as i32, y * 96 / self.dpi as i32)
    }
    fn size(&self) -> Pos {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        self.logical((r.right, r.bottom))
    }
    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    fn hit(&self, pos: Pos) -> A {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r.has(pos))
            .map_or(A::Empty, |h| h.1)
    }
    fn new(hwnd: HWND, folder: Folder, prefs: Preferences) -> Result<Self> {
        let home = library::home();
        let drives = model::drives();
        let mut first = Pane::new(folder, prefs.view);
        prefs.apply(&mut first);
        let tabs = vec![Tab::new(first)];
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let edit = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                None,
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                0,
                0,
                0,
                0,
                Some(hwnd),
                None,
                None,
                None,
            )?
        };
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            hwnd,
            dpi,
            edit,
            player: media::Player::default(),
            bulk_paths: vec![],
            font: HFONT::default(),
            editing: None,
            finder: None,
            edit_target: None,
            home,
            drives,
            tabs,
            tab: 0,
            prefs,
            hits: Vec::new(),
            hover: (-1, -1),
            drag: None,
            rail_offset: 0,
            rail_max: 0,
            rail_bounds: Area::default(),
            sidebar_override: false,
            zoom_drag: false,
            tooltip: false,
            trash_pos: (20, 300),
            animation: vec![],
            returning: vec![],
            undo: vec![],
            history: vec![],
            message: String::new(),
            painted: false,
            paint_count: 0,
            pending: false,
            queue: std::collections::VecDeque::new(),
            job_cancel: None,
            smoke_stage: 0,
            watches: [None, None],
            deferred: vec![],
            redo: None,
            tiles: preview::Tiles::default(),
            reveal: None,
            preview_busy: false,
            generation: 0,
            cancel: None,
            tx,
            rx,
        };
        app.update_font();
        Ok(app)
    }
    fn update_font(&mut self) {
        unsafe {
            let f = CreateFontW(
                -self.px(14),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                if ops::wine() {
                    w!("Adwaita Sans")
                } else {
                    w!("Segoe UI")
                },
            );
            SendMessageW(
                self.edit,
                WM_SETFONT,
                Some(WPARAM(f.0 as usize)),
                Some(LPARAM(1)),
            );
            SendMessageW(self.edit, EM_SETLIMITTEXT, Some(WPARAM(32767)), None);
            if !self.font.0.is_null() {
                let _ = DeleteObject(self.font.into());
            }
            self.font = f;
        }
    }
    fn edit_left(&self, w: i32) -> i32 {
        if self.show_rail(w) { 220 } else { 102 }
    }
    fn resize_edit(&self) {
        let (w, _) = self.size();
        let x = self.edit_left(w) + 37;
        unsafe {
            let _ = MoveWindow(
                self.edit,
                self.px(x),
                self.px(20 + self.tab_height()),
                self.px((w
                    - x
                    - if self.editing == Some(Edit::Search) {
                        85
                    } else {
                        49
                    })
                .max(30)),
                self.px(20),
                true,
            );
        }
    }
    fn begin_edit(&mut self, kind: Edit) {
        let kind = if kind == Edit::Rename && self.pane().folder.selected.len() > 1 {
            Edit::Bulk
        } else {
            kind
        };
        if kind == Edit::Bulk {
            self.bulk_paths = self.pane().folder.selection();
        }
        self.edit_target = match kind {
            Edit::New => Some(self.pane().folder.path.clone()),
            Edit::Rename => self.pane().selected(),
            _ => None,
        };
        let initial = match kind {
            Edit::Commands => String::new(),
            Edit::Search | Edit::IndexQuery => self.pane().folder.query.clone(),
            Edit::Exclusions => self.prefs.exclusions.clone(),
            Edit::Rename => {
                let Some(p) = self.pane().selected() else {
                    return;
                };
                basename(&p)
            }
            Edit::Bulk => "Item".into(),
            Edit::New => "New Folder".into(),
            Edit::Address => self.pane().folder.path.display().to_string(),
            Edit::Connect => r"\\".into(),
        };
        EDIT_THEME.set(self.prefs.theme);
        self.editing = Some(kind);
        self.resize_edit();
        unsafe {
            let _ = SetWindowTextW(self.edit, &HSTRING::from(initial));
            let _ = ShowWindow(self.edit, SW_SHOW);
            let _ = SetFocus(Some(self.edit));
            SendMessageW(self.edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
        self.redraw();
    }
    fn edit_text(&self) -> String {
        let n = unsafe { GetWindowTextLengthW(self.edit) }.clamp(0, 32767);
        let mut s = vec![0u16; n as usize + 1];
        let len = unsafe { GetWindowTextW(self.edit, &mut s) };
        String::from_utf16_lossy(&s[..len as usize])
    }
    fn finish_edit(&mut self, commit: bool) -> Result<()> {
        let Some(kind) = self.editing.take() else {
            return Ok(());
        };
        if kind == Edit::Commands {
            self.finder = None;
        }
        let text = self.edit_text();
        let target = self.edit_target.take();
        unsafe {
            let _ = ShowWindow(self.edit, SW_HIDE);
            let _ = SetFocus(Some(self.hwnd));
        }
        self.redraw();
        if !commit {
            self.bulk_paths.clear();
            if kind == Edit::Search {
                self.reset_search()
            }
            return Ok(());
        }
        match kind {
            Edit::Bulk => {
                let paths = std::mem::take(&mut self.bulk_paths);
                if paths != self.pane().folder.selection() {
                    return Err(Error::new(E_FAIL, "Selection changed. Try again."));
                }
                self.submit("Renaming…", move |hwnd| bulk::rename(hwnd, paths, text))
            }
            Edit::Connect => self.go(network::address(&text)?)?,
            Edit::Address => {
                let mut path = PathBuf::from(text.trim_matches('"'));
                if path.is_relative() {
                    path = self.pane().folder.path.join(path);
                }
                self.go(path)?
            }
            Edit::New | Edit::Rename => {
                let Some(target) = target else { return Ok(()) };
                let path = match kind {
                    Edit::New if target == self.pane().folder.path => {
                        self.create_recorded(&target, &text)?
                    }
                    Edit::Rename if self.pane().selected().as_ref() == Some(&target) => {
                        self.rename_recorded(&target, &text)?
                    }
                    _ => return Err(Error::new(E_FAIL, "Selection changed. Please try again.")),
                };
                self.refresh();
                self.select_path(&path);
            }
            Edit::Commands => {}
            Edit::Search => self.search(text),
            Edit::IndexQuery => {
                self.search(text);
                self.recursive(3)
            }
            Edit::Exclusions => {
                if text.len() > 4096 || text.contains(['\r', '\n', '\t']) {
                    return Err(Error::new(
                        E_INVALIDARG,
                        "Enter up to 4096 bytes of names separated by semicolons.",
                    ));
                }
                self.prefs.exclusions = text;
                self.persist();
                self.message = "Exclusions saved. Rebuild the index to apply them.".into();
            }
        }
        Ok(())
    }
    fn search(&mut self, text: String) {
        let p = self.p();
        p.folder.query = text;
        p.folder.rebuild();
        p.scroll = 0;
        p.preview = None;
        self.redraw()
    }
}
thread_local! {
    static APP:RefCell<Option<App>>=const{RefCell::new(None)};
    // Native edit controls can request their brush while App is borrowed.
    static EDIT_THEME:std::cell::Cell<usize>=const{std::cell::Cell::new(0)};
}
fn with_app(f: impl FnOnce(&mut App) -> Result<()>) {
    let result = APP.with(|c| {
        if let Ok(mut slot) = c.try_borrow_mut()
            && let Some(a) = slot.as_mut()
        {
            let r = f(a);
            // Native menus can dispatch READY while the handler still owns App.
            a.receive();
            a.redraw();
            r
        } else {
            Ok(())
        }
    });
    if let Err(e) = result
        && e.code() != E_ABORT
    {
        crate::report(None, &e)
    }
}
fn resize_edge(r: RECT, (x, y): Pos, edge: i32) -> u32 {
    let horizontal = (x < r.left + edge, x >= r.right - edge);
    let vertical = (y < r.top + edge, y >= r.bottom - edge);
    match (horizontal, vertical) {
        ((true, _), (true, _)) => HTTOPLEFT,
        ((_, true), (true, _)) => HTTOPRIGHT,
        ((true, _), (_, true)) => HTBOTTOMLEFT,
        ((_, true), (_, true)) => HTBOTTOMRIGHT,
        ((true, _), _) => HTLEFT,
        ((_, true), _) => HTRIGHT,
        (_, (true, _)) => HTTOP,
        (_, (_, true)) => HTBOTTOM,
        _ => HTCLIENT,
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            windows::Win32::Media::MM_MCINOTIFY => with_app(|a| {
                a.player.notify(w.0 as u32, l.0 as u32);
                Ok(())
            }),
            WM_DRAWITEM | WM_MEASUREITEM => return popups::owner_message(hwnd, msg, w, l),
            WM_DEVICECHANGE => with_app(|a| {
                a.drives = model::drives();
                Ok(())
            }),
            // Wine's UIA bridge can fault on selection changes. Use its MSAA
            // bridge there, keeping both native providers available on Windows.
            WM_GETOBJECT if l.0 as i32 == -4 || (l.0 as i32 == -25 && !ops::wine()) => {
                return accessible::object(hwnd, w, l);
            }
            accessible::INVOKE => with_app(|a| accessible::invoke(a, w, l)),
            WM_CLOSE => {
                let busy = APP.with(|c| {
                    c.try_borrow()
                        .ok()
                        .is_none_or(|a| a.as_ref().is_some_and(|a| a.pending))
                });
                if !busy {
                    PostQuitMessage(0)
                }
            }
            terminal::OUTPUT => with_app(|a| {
                a.terminal_output();
                Ok(())
            }),
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
                let c = paint::palette(EDIT_THEME.get());
                let dc = HDC(w.0 as _);
                let bg = COLORREF(c.bg.swap_bytes() >> 8);
                SetTextColor(dc, COLORREF(c.fg.swap_bytes() >> 8));
                SetBkColor(dc, bg);
                SetDCBrushColor(dc, bg);
                return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
            }
            // Draw right up to the frame on restored windows. Keep Windows'
            // normal work-area calculation while maximized.
            WM_NCCALCSIZE if !IsZoomed(hwnd).as_bool() => return LRESULT(0),
            WM_NCHITTEST if !IsZoomed(hwnd).as_bool() => {
                let (x, y) = unpack(l);
                let mut bounds = RECT::default();
                if GetWindowRect(hwnd, &mut bounds).is_ok() {
                    let edge = (GetDpiForWindow(hwnd).max(96) * 5 / 96) as i32;
                    let hit = resize_edge(bounds, (x, y), edge);
                    return LRESULT(hit as isize);
                }
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_GETMINMAXINFO => {
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = {
                    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                    POINT {
                        x: 360 * dpi / 96,
                        y: 350 * dpi / 96,
                    }
                };
            }
            WM_DPICHANGED => {
                let b = &*(l.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    b.left,
                    b.top,
                    b.right - b.left,
                    b.bottom - b.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                with_app(|a| {
                    a.dpi = GetDpiForWindow(hwnd).max(96);
                    a.update_font();
                    a.resize_edit();
                    Ok(())
                })
            }
            WM_SIZE => with_app(|a| {
                if a.editing.is_some() {
                    a.resize_edit()
                }
                Ok(())
            }),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let announce = APP.with(|c| {
                    let mut slot = c.try_borrow_mut().ok()?;
                    let a = slot.as_mut()?;
                    a.draw(dc);
                    accessible::announcement(a)
                });
                let _ = EndPaint(hwnd, &ps);
                // Screen readers can call the provider synchronously.
                if let Some(notify) = announce {
                    notify()
                }
            }
            WM_COMMAND if l.0 != 0 && w.0 >> 16 == EN_CHANGE as usize => {
                let _ = PostMessageW(Some(hwnd), CHANGE, WPARAM(0), LPARAM(0));
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONUP => {
                with_app(|a| a.press(a.logical(unpack(l)), msg))
            }
            WM_MOUSEMOVE => APP.with(|c| {
                if let Ok(mut slot) = c.try_borrow_mut()
                    && let Some(a) = slot.as_mut()
                {
                    a.motion(a.logical(unpack(l)))
                }
            }),
            WM_LBUTTONUP => with_app(|a| a.release(a.logical(unpack(l)))),
            WM_CAPTURECHANGED => with_app(|a| {
                a.drag = None;
                a.zoom_drag = false;
                Ok(())
            }),
            WM_MOUSELEAVE => with_app(|a| {
                a.hover = (-1, -1);
                a.tooltip = false;
                Ok(())
            }),
            WM_TIMER if w.0 == TIP => with_app(|a| {
                let _ = KillTimer(Some(hwnd), TIP);
                a.tooltip = a.drag.is_none() && a.editing.is_none() && !a.zoom_drag;
                Ok(())
            }),
            WM_MOUSEWHEEL => with_app(|a| {
                let amount = (w.0 >> 16) as i16 as i32;
                a.wheel(amount);
                Ok(())
            }),
            WM_TIMER if w.0 == TICK => with_app(|a| {
                if a.animation
                    .last()
                    .is_none_or(|f| f.start.elapsed().as_millis() > 360)
                {
                    a.animation.clear();
                    let _ = KillTimer(Some(hwnd), TICK);
                }
                Ok(())
            }),
            READY => with_app(|_| Ok(())),
            STATUS => with_app(|a| {
                a.prefs.status = Preferences::load().status;
                Ok(())
            }),
            CHANGE => with_app(|a| {
                if a.editing == Some(Edit::Commands) {
                    a.filter_commands();
                }
                if a.editing == Some(Edit::Search) {
                    a.search(a.edit_text())
                }
                Ok(())
            }),
            WM_DROPFILES => with_app(|a| a.drop_files(HDROP(w.0 as _))),
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        LRESULT(0)
    }
}
pub fn run(path: Option<&OsStr>, smoke: bool, started: Instant) -> Result<()> {
    let path = match path {
        Some(p) => std::path::absolute(p).map_err(io_error)?,
        None => library::home(),
    };
    // Overlap the initial enumeration with COM and window creation. The
    // first frame still contains the complete, sorted result.
    let initial_path = path.clone();
    let initial = std::thread::spawn(move || -> io::Result<_> {
        let mut prefs = Preferences::load();
        if smoke {
            prefs.layouts.clear();
        }
        let mut folder = Folder::open(initial_path)?;
        prefs.configure(&mut folder);
        Ok((folder, prefs))
    });
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { OleUninitialize() }
        }
    }
    unsafe {
        OleInitialize(None)?;
        let _apartment = Apartment;
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(instance), PCWSTR(101 as *const u16))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))?,
            hInstance: instance,
            lpszClassName: w!("Odyssey.Files"),
            lpfnWndProc: Some(proc),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_thread());
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            crate::TITLE,
            WS_POPUP
                | WS_THICKFRAME
                | WS_SYSMENU
                | WS_MINIMIZEBOX
                | WS_MAXIMIZEBOX
                | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1140,
            720,
            None,
            None,
            Some(instance),
            None,
        )?;
        let (folder, prefs) = initial
            .join()
            .map_err(|_| Error::new(E_FAIL, "Folder load stopped"))?
            .map_err(io_error)?;
        let app = App::new(hwnd, folder, prefs)?;
        APP.with_borrow_mut(|slot| *slot = Some(app));
        DragAcceptFiles(hwnd, true);
        let _ = ShowWindow(hwnd, if smoke { SW_SHOWNOACTIVATE } else { SW_SHOW });
        let _ = UpdateWindow(hwnd);
        let first = APP.with_borrow(|s| {
            s.as_ref()
                .filter(|a| a.painted)
                .map(|a| a.pane().folder.len())
        });
        if let Some(count) = first {
            metrics::record(started, count);
        }
        if smoke {
            SetTimer(Some(hwnd), CHECK, 150, None);
        }
        if !smoke {
            APP.with_borrow_mut(|s| {
                let a = s.as_mut().unwrap();
                if let Ok(items) = journal::pending()
                    && !items.is_empty()
                {
                    a.message =
                        format!("{} interrupted operations · Ctrl+J to review", items.len());
                    a.redraw()
                }
            });
        }
        let mut m = MSG::default();
        let result = loop {
            match GetMessageW(&mut m, None, 0, 0).0 {
                -1 => break Err(Error::from_thread()),
                0 => {
                    break if smoke {
                        Err(Error::new(E_ABORT, "Closed during checks"))
                    } else {
                        Ok(())
                    };
                }
                _ => {}
            }
            if smoke && m.message == WM_TIMER && m.wParam.0 == CHECK {
                let stage = APP.with_borrow_mut(|slot| slot.as_mut().unwrap().check(&path));
                match stage {
                    Ok(false) => continue,
                    Ok(true) => break Ok(()),
                    Err(e) => break Err(e),
                }
            }
            if matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                let consumed = APP.with_borrow_mut(|s| {
                    let a = s.as_mut().unwrap();
                    let r = a.key(&m);
                    a.receive();
                    r
                });
                if matches!(consumed, Ok(true)) {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                match consumed {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(e) => {
                        crate::report(Some(hwnd), &e);
                        continue;
                    }
                }
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        };
        APP.with_borrow_mut(|slot| {
            if let Some(a) = slot.take() {
                let _ = DestroyWindow(a.edit);
                let _ = DeleteObject(a.font.into());
            }
        });
        let _ = DestroyWindow(hwnd);
        result
    }
}

#[cfg(test)]
mod layout_tests {
    #[test]
    fn columns_prune_siblings_and_bound_deep_paths() {
        let root = PathBuf::from(r"C:\");
        let mut p = Pane::new(
            Folder::from_entries(root.clone(), model::Listing::default()),
            View::Columns,
        );
        for n in 0..9 {
            let path = p.folder.path.join(format!("level{n}"));
            p.enter(path, model::Listing::default());
        }
        assert_eq!(p.ancestors.len(), 6);
        let branch = p.ancestors[2].folder.path.join("sibling");
        p.enter(branch.clone(), model::Listing::default());
        assert_eq!(p.ancestors.len(), 3);
        assert_eq!(
            Some(p.ancestors.last().unwrap().folder.path.as_path()),
            branch.parent()
        );
        p.enter(root, model::Listing::default());
        assert!(p.ancestors.is_empty());
    }
    use super::*;
    #[test]
    fn borders_resize_and_leave_controls_available() {
        let r = RECT {
            left: -500,
            top: 60,
            right: 300,
            bottom: 660,
        };
        for (p, e) in [
            ((-500, 60), HTTOPLEFT),
            ((299, 659), HTBOTTOMRIGHT),
            ((-499, 400), HTLEFT),
            ((10, 61), HTTOP),
            ((-470, 90), HTCLIENT),
            ((250, 645), HTCLIENT),
        ] {
            assert_eq!(resize_edge(r, p, 5), e);
        }
    }
    #[test]
    fn gallery_focus_scrolls_on_width_instead_of_height() {
        let mut p = Pane::new(Folder::default(), View::Gallery);
        p.body = Area(10, 10, 500, 152);
        p.ensure(2, 76);
        assert_eq!(p.scroll, 0);
        p.ensure(5, 76);
        assert_eq!(p.scroll, 328);
        p.ensure(0, 76);
        assert_eq!(p.scroll, 0);
    }
    #[test]
    fn list_zoom_uses_the_six_linux_sizes() {
        let mut p = Pane::new(Folder::default(), View::List);
        for (i, icon) in [16, 20, 24, 32, 48, 64].into_iter().enumerate() {
            assert_eq!(p.row(68 + i as i32 * 8), icon + 14);
        }
        p.view = View::Grid;
        assert_eq!(p.row(76), 146);
    }
}
