use super::*;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::process::Command;

const BUTTONS: [(A, &str); 6] = [
    (A::New, "New folder"),
    (A::Share, "Share"),
    (A::Tag, "Tags"),
    (A::Sort, "Sort"),
    (A::Groups, "Group"),
    (A::Jobs, "File Operations"),
];
impl library::Preferences {
    pub(super) fn button_visible(&self, a: A) -> bool {
        self.toolbar_hidden == 0
            || BUTTONS
                .iter()
                .position(|e| e.0 == a)
                .is_none_or(|i| self.toolbar_hidden & (1 << i) == 0)
    }
}
fn copy_destination(hwnd: HWND) -> Result<Option<PathBuf>> {
    use windows::Win32::System::Com::*;
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_PICKFOLDERS
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR
                | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(w!("Choose a destination for the copy"))?;
        if let Err(e) = dialog.Show(Some(hwnd)) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(e);
        }
        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let dir = OsString::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(Some(PathBuf::from(dir)))
    }
}
pub(super) fn tracked_trash(
    paths: &[PathBuf],
    perform: impl FnOnce() -> Result<ops::Undo>,
) -> Result<ops::Undo> {
    let job = journal::Journal::begin("Trash", paths, None).map_err(io_error)?;
    let result = perform();
    if result.as_ref().is_ok_and(|b| b.warning().is_none())
        || result.as_ref().is_err_and(|e| e.code() == E_ABORT)
    {
        // A cleanup failure must never discard a valid Undo token.
        let _ = job.finish();
    }
    result
}
fn worker(
    operation: bool,
    hwnd: HWND,
    tx: mpsc::Sender<Reply>,
    task: impl FnOnce(HWND) -> Result<Reply> + Send + 'static,
) {
    let id = hwnd.0 as usize;
    std::thread::spawn(move || {
        let hwnd = HWND(id as _);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            OleInitialize(None)?;
            let r = task(hwnd);
            OleUninitialize();
            r
        }));
        let reply = match r {
            Ok(Ok(done)) => done,
            Ok(Err(e)) if e.code() == E_ABORT => Reply::Cancelled,
            Ok(Err(e)) => Reply::Failed(e.to_string()),
            Err(_) => Reply::Failed("The worker stopped. Review both locations.".into()),
        };
        let reply = match reply {
            Reply::Failed(e) if !operation => Reply::BackgroundFailure(e),
            Reply::Cancelled if !operation => Reply::BackgroundFailure("Cancelled".into()),
            other => other,
        };
        if tx.send(reply).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(hwnd), READY, WPARAM(0), LPARAM(0));
            }
        }
    });
}
impl App {
    pub(super) fn persist(&mut self) {
        if let Err(e) = self.prefs.save() {
            self.message = format!("Could not save settings · {e}")
        }
    }
    fn invalidate_navigation(&mut self) {
        self.reveal = None;
        self.tiles.clear();
        self.animation.clear();
        self.returning.clear();
        self.generation = self.generation.wrapping_add(1);
        if let Some(c) = self.cancel.take() {
            c.store(true, Ordering::Relaxed)
        }
        if !self.pending {
            self.message.clear()
        }
    }
    pub(super) fn go(&mut self, path: PathBuf) -> Result<()> {
        self.invalidate_navigation();
        let generation = self.generation;
        self.message = "Opening folder…".into();
        worker(false, self.hwnd, self.tx.clone(), move |_| {
            let entry = model::read(&path);
            Ok(Reply::Loaded(generation, path, entry))
        });
        Ok(())
    }
    fn remember(&mut self, path: PathBuf) {
        self.prefs.recents.retain(|p| p != &path);
        self.prefs.recents.insert(0, path);
        self.prefs.recents.truncate(30);
        self.persist();
    }
    pub(super) fn refresh(&mut self) {
        self.tiles.clear();
        self.watches = [None, None];
        for t in &mut self.tabs {
            for p in std::iter::once(&mut t.left).chain(t.right.iter_mut()) {
                if p.title.is_some() {
                    continue;
                }
                if let Err(e) = p.folder.refresh() {
                    self.message = e.to_string()
                }
                p.space = model::space(&p.folder.path);
                p.preview = None;
            }
        }
        self.load_preview()
    }
    fn open(&mut self, i: usize) -> Result<()> {
        let p = self.pane();
        let Some(e) = p.folder.get(i) else {
            return Ok(());
        };
        let path = p.folder.item(i);
        if e.dir {
            self.go(path)
        } else {
            ops::open(self.hwnd, &path)?;
            self.remember(path);
            Ok(())
        }
    }
    fn new_tab(&mut self, path: PathBuf) -> Result<()> {
        let mut folder = Folder::open(path).map_err(io_error)?;
        self.prefs.configure(&mut folder);
        let mut p = Pane::new(folder, self.pane().view);
        self.prefs.apply(&mut p);
        let tab = Tab::new(p);
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1);
        Ok(())
    }
    fn activate(&mut self, i: usize) {
        self.invalidate_navigation();
        self.tab = i.min(self.tabs.len() - 1);
        self.load_preview()
    }
    fn close_tab(&mut self, i: usize) {
        if self.tabs.len() == 1 {
            self.close()
        } else if i < self.tabs.len() {
            self.tabs.remove(i);
            self.activate(if self.tab > i { self.tab - 1 } else { self.tab })
        }
    }
    fn close(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    fn split(&mut self) -> Result<()> {
        self.invalidate_navigation();
        if self.tab().right.is_some() {
            let t = self.tab_mut();
            let r = t.right.take().unwrap();
            if t.side == 1 {
                t.left = r
            }
            t.side = 0;
        } else {
            let p = self.pane();
            let folder = if p.title.is_none() {
                p.folder.split_snapshot()
            } else {
                let mut actual = Folder::open(p.folder.path.clone()).map_err(io_error)?;
                self.prefs.configure(&mut actual);
                actual
            };
            let mut r = Pane::new(folder, p.view);
            r.zoom = p.zoom;
            self.tab_mut().right = Some(r)
        }
        Ok(())
    }
    pub(super) fn select_path(&mut self, path: &Path) {
        if let Some(i) = (0..self.pane().folder.len()).find(|i| self.pane().folder.item(*i) == path)
        {
            let z = self.zoom();
            self.p().folder.click(i, false, false);
            self.p().ensure(i, z);
            self.load_preview()
        }
    }
    pub(super) fn queue_tiles(&mut self) {
        if let Some((epoch, paths)) = self.tiles.start() {
            worker(false, self.hwnd, self.tx.clone(), move |_| {
                Ok(Reply::Tiles(
                    epoch,
                    paths.into_iter().map(preview::Tile::load).collect(),
                ))
            });
        }
    }
    pub(super) fn load_preview(&mut self) {
        let p = self.p();
        if !p.show_preview && p.view != View::Gallery {
            p.preview = None;
            return;
        }
        let Some(path) = p.selected() else {
            p.preview = None;
            return;
        };
        if p.preview.as_ref().is_some_and(|v| v.path == path) {
            return;
        }
        p.preview = None;
        if !self.preview_busy {
            self.preview_busy = true;
            worker(false, self.hwnd, self.tx.clone(), move |_| {
                Ok(Reply::Preview(Preview::load(&path)))
            })
        }
    }
    fn view(&mut self, v: View) {
        let z = self.zoom();
        let p = self.p();
        if v == View::Columns && p.view != View::Columns {
            p.before_columns = p.view;
        }
        if v != View::Columns {
            p.ancestors.clear();
        }
        p.view = v;
        p.scroll = 0;
        if let Some(i) = p.current() {
            p.ensure(i, z)
        }
        self.prefs.view = v;
        self.persist();
        self.load_preview()
    }
    fn sort(&mut self, s: Sort) {
        let p = self.p();
        p.folder.reverse = if p.folder.sort == s {
            !p.folder.reverse
        } else {
            s != Sort::Name
        };
        p.folder.sort = s;
        p.folder.rebuild();
        p.scroll = 0;
        let reverse = p.folder.reverse;
        self.prefs.sort = s;
        self.prefs.reverse = reverse;
        self.persist()
    }
    fn change_zoom(&mut self, delta: i32) {
        self.set_zoom(self.zoom() + delta);
        self.persist()
    }
    pub(super) fn flights(&mut self, paths: &[PathBuf], hits: &[(Area, A)], reverse: bool) {
        self.animation.clear();
        if !self.prefs.animations || paths.is_empty() {
            return;
        }
        let mut enabled = 1i32;
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&mut enabled as *mut i32).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        if enabled == 0 {
            return;
        }
        // A large batch animates at most eight visible icons. Resolve the
        // target against the latest sorted and scrolled frame on restore.
        let start = Instant::now();
        for (r, a) in hits {
            let A::Item(side, i) = *a else { continue };
            let pane = self.pane();
            if side != self.tab().side || r.3 < 10 || pane.folder.get(i).is_none() {
                continue;
            }
            let item = pane.folder.item(i);
            if !paths.iter().take(8).any(|p| p == &item) {
                continue;
            }
            let grid = matches!(pane.view, View::Grid | View::Gallery);
            let pos = if grid {
                (r.0 + r.2 / 2, r.1 + (self.zoom() / 2 + 5).min(r.3))
            } else {
                (r.0 + 19, r.1 + r.3 / 2)
            };
            let (from, to) = if reverse {
                (self.trash_pos, pos)
            } else {
                (pos, self.trash_pos)
            };
            self.animation.push(Flight {
                from,
                to,
                start,
                name: basename(&item),
                dir: pane.folder.get(i).is_some_and(|e| e.dir),
            });
            if self.animation.len() == 8 {
                break;
            }
        }
        if !self.animation.is_empty() {
            unsafe {
                SetTimer(Some(self.hwnd), TICK, 16, None);
            }
        }
    }
    fn center(&self, i: usize) -> Pos {
        let side = self.tab().side;
        self.hits
            .iter()
            .find(|(_, a)| *a == A::Item(side, i))
            .map(|(r, _)| (r.0 + r.2 / 2, r.1 + r.3 / 2))
            .unwrap_or_else(|| {
                let b = self.pane().body;
                (b.0 + b.2 / 2, b.1 + b.3 / 2)
            })
    }
    pub(super) fn submit(
        &mut self,
        label: &str,
        task: impl FnOnce(HWND) -> Result<Reply> + Send + 'static,
    ) {
        if self.pending {
            self.message = "An operation is running".into();
            return;
        }
        self.pending = true;
        self.message = label.into();
        worker(true, self.hwnd, self.tx.clone(), task)
    }
    fn trash(&mut self) {
        let p = self.pane();
        let paths = p.folder.selection();
        if paths.is_empty() {
            return;
        }
        let generation = self.generation;
        self.submit("Moving to Trash…", move |hwnd| {
            let receipt = tracked_trash(&paths, || ops::trash(hwnd, &paths))?;
            Ok(Reply::Deleted(receipt, generation))
        });
    }
    fn compare_panes(&mut self) {
        if self.pending {
            return;
        }
        let tab = self.tab();
        let Some(right) = &tab.right else { return };
        if tab.left.title.is_some() || right.title.is_some() {
            self.message = "Choose two folders to compare".into();
            return;
        }
        let src = tab.left.folder.path.clone();
        let dest = right.folder.path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job_cancel = Some(cancel.clone());
        self.submit("Comparing folders…", move |_| {
            let plan = compare::compare(&src, &dest, &cancel).map_err(io_error)?;
            Ok(Reply::Compared(plan, dest))
        })
    }
    fn review_comparison(&mut self, plan: compare::Comparison, dest: PathBuf) {
        self.job_cancel = None;
        self.pending = false;
        self.message.clear();
        let files = &plan.copy_right;
        let mut summary = plan.summary.clone();
        if files.is_empty() {
            unsafe {
                MessageBoxW(
                    Some(self.hwnd),
                    &HSTRING::from(summary),
                    w!("Folder comparison"),
                    MB_OK,
                );
            }
            return;
        }
        summary.push_str(&format!(
            "\n\nCopy {} missing files to {}? Existing files will be left alone.",
            files.len(),
            dest.display()
        ));
        if unsafe {
            MessageBoxW(
                Some(self.hwnd),
                &HSTRING::from(summary),
                w!("Folder comparison"),
                MB_YESNO | MB_DEFBUTTON2,
            )
        } != IDYES
        {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.job_cancel = Some(cancel.clone());
        self.submit("Copying missing files…", move |_| {
            let job = journal::Journal::begin("Copy missing files", &plan.copy_right, Some(&dest))
                .map_err(io_error)?;
            let n = compare::copy_missing(&plan, &dest, &cancel).map_err(io_error)?;
            job.finish().map_err(io_error)?;
            Ok(Reply::Done(format!("Copied {n} missing files")))
        });
    }
    fn transfer(&mut self, list: Vec<PathBuf>, dest: PathBuf, cut: bool) {
        self.enqueue(list, dest, cut, None)
    }
    fn clipboard(&mut self, cut: bool) -> Result<()> {
        let list = self.pane().folder.selection();
        if !list.is_empty() {
            ops::clipboard(self.hwnd, &list, cut)?;
            self.message = format!(
                "{} selected for {}",
                list.len(),
                if cut { "move" } else { "copy" }
            )
        }
        Ok(())
    }
    fn paste(&mut self) {
        let folder = self.pane().folder.path.clone();
        match ops::read_drop(self.hwnd) {
            Ok((files, cut, seq)) => self.enqueue(files, folder, cut, Some(seq)),
            Err(e) => self.message = e.to_string(),
        }
    }
    fn complete(&mut self, s: String) {
        self.pending = false;
        self.job_cancel = None;
        self.history.insert(0, s.clone());
        self.history.truncate(24);
        self.message = s;
        self.refresh()
    }
    fn virtual_view(&mut self, name: String, entries: Vec<model::Entry>) {
        let mut folder = Folder::from_entries(self.pane().folder.path.clone(), entries);
        self.prefs.configure(&mut folder);
        let mut p = Pane::new(folder, self.pane().view);
        p.zoom = self.zoom();
        p.title = Some(name);
        p.space = None;
        self.tabs.push(Tab::new(p));
        self.activate(self.tabs.len() - 1);
    }
    fn index_job(&mut self, remove: bool) {
        if self.pending {
            self.message = "An operation is running".into();
            return;
        }
        let root = self.pane().folder.path.clone();
        if self.pane().title.is_some() {
            self.message = "Choose a folder".into();
            return;
        }
        let hidden = self.prefs.hidden;
        let exclusions = self.prefs.exclusions.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job_cancel = Some(cancel.clone());
        self.submit(
            if remove {
                "Removing index…"
            } else {
                "Indexing names…   Ctrl+J to cancel"
            },
            move |_| {
                let note = if remove {
                    index::remove(&root).map_err(io_error)?;
                    "Index removed".into()
                } else {
                    let (n, skipped) =
                        index::rebuild(&root, &exclusions, hidden, &cancel).map_err(io_error)?;
                    format!("{n} names indexed · {skipped} skipped")
                };
                Ok(Reply::Notice(note))
            },
        )
    }
    pub(super) fn recursive(&mut self, mode: u8) {
        let query = self.pane().folder.query.clone();
        if mode == 3 && query.is_empty() {
            self.begin_edit(Edit::IndexQuery);
            return;
        }
        let filter = self.pane().folder.filter;
        if mode == 0
            && let Err(error) = filter.validate(&query)
        {
            self.message = error.to_string();
            return;
        }
        if mode != 2 && query.is_empty() && (mode != 0 || filter.kind == model::ItemKind::All) {
            self.begin_edit(Edit::Search);
            self.message = "Enter a search, then press Ctrl+Enter".into();
            return;
        }
        self.invalidate_navigation();
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let root = self.pane().folder.path.clone();
        let hidden = self.prefs.hidden;
        self.message = "Searching…   Esc to cancel".into();
        worker(false, self.hwnd, self.tx.clone(), move |_| {
            let r = if mode == 3 {
                index::query(&root, filter, &query, hidden, &cancel)
            } else if mode == 2 {
                search::duplicates(&root, hidden, &cancel)
            } else {
                search::search_filtered(&root, &query, filter, mode == 1, hidden, &cancel)
            };
            Ok(Reply::Found(
                generation,
                root,
                if mode == 3 {
                    format!("Indexed · {query}")
                } else if mode == 2 {
                    "Duplicates".into()
                } else {
                    format!("Search · {query}")
                },
                r,
            ))
        })
    }
    pub(super) fn receive(&mut self) {
        if self.drag.is_none() {
            for update in std::mem::take(&mut self.deferred) {
                self.apply_update(update)
            }
        }
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::BackgroundFailure(text) => {
                    self.message = text;
                    self.preview_busy = false;
                }
                Reply::Notice(text) => {
                    self.pending = false;
                    self.job_cancel = None;
                    self.message = text;
                }
                Reply::Compared(plan, dest) => self.review_comparison(plan, dest),
                Reply::Updated(update) => {
                    if self.drag.is_none() {
                        self.apply_update(update)
                    } else {
                        self.deferred.push(update)
                    }
                }
                Reply::Contents(title, names) => {
                    self.pending = false;
                    self.job_cancel = None;
                    self.message.clear();
                    if self.editing.is_none() {
                        self.browse_archive(title, names);
                    } else {
                        self.message = format!(
                            "{title} · {} entries. Finish editing and choose Show archive contents to browse.",
                            names.len()
                        );
                    }
                }
                Reply::Tiles(epoch, batch) => self.tiles.finish(epoch, batch),
                Reply::Preview(v) => {
                    self.preview_busy = false;
                    if self.pane().selected().as_ref() == Some(&v.path) {
                        self.p().preview = Some(v)
                    }
                    self.load_preview()
                }
                Reply::Loaded(g, path, r) => {
                    if g != self.generation {
                        continue;
                    }
                    match r {
                        Ok(rows) => {
                            self.p().enter(path.clone(), rows);
                            self.prefs.apply(self.tabs[self.tab].pane_mut());
                            self.message.clear();
                            if let Some(item) = self.reveal.take() {
                                self.select_path(&item);
                            }
                            self.remember(path)
                        }
                        Err(e) => self.message = format!("Cannot open {path:?} · {e}"),
                    }
                }
                Reply::Found(g, root, title, result) => {
                    if g != self.generation || self.pane().folder.path != root {
                        continue;
                    }
                    self.cancel = None;
                    match result {
                        Ok((entries, skipped)) => {
                            self.virtual_view(title, entries);
                            if skipped > 0 {
                                self.message = format!("{skipped} items skipped")
                            }
                        }
                        Err(e) => self.message = e.to_string(),
                    }
                }
                Reply::Deleted(batch, generation) => {
                    let n = batch.paths().len();
                    let warning = batch.warning().map(str::to_owned);
                    if warning.is_none() && generation == self.generation {
                        let hits = std::mem::take(&mut self.hits);
                        self.flights(batch.paths(), &hits, false);
                        self.hits = hits;
                    }
                    self.record(history::Entry::Trash(batch));
                    if let Some(msg) = warning {
                        self.complete(msg.clone());
                        unsafe {
                            MessageBoxW(
                                Some(self.hwnd),
                                &HSTRING::from(msg),
                                crate::TITLE,
                                MB_ICONWARNING | MB_OK,
                            );
                        }
                    } else {
                        self.complete(format!("Moved {n} to Trash · Ctrl+Z to undo"));
                    }
                }
                Reply::Restored(batch) => {
                    self.complete(format!("Restored {} items", batch.paths().len()));
                    if let Some(path) = batch.paths().first() {
                        self.select_path(path);
                        self.returning = batch.paths().iter().take(8).cloned().collect();
                    }
                    self.redo = Some(history::Entry::Trash(batch))
                }
                Reply::RestoreFailed(batch, e) => {
                    if !batch.paths().is_empty() {
                        self.undo.push(history::Entry::Trash(batch));
                    }
                    self.complete(e.clone());
                    unsafe {
                        MessageBoxW(
                            Some(self.hwnd),
                            &HSTRING::from(e),
                            crate::TITLE,
                            MB_ICONWARNING | MB_OK,
                        );
                    }
                }
                Reply::History(result) => {
                    let status = self.accept_history(*result);
                    self.complete(status)
                }
                Reply::Done(s) => {
                    self.redo = None;
                    self.complete(s)
                }
                Reply::Failed(e) => {
                    self.complete(e.clone());
                    unsafe {
                        MessageBoxW(
                            Some(self.hwnd),
                            &HSTRING::from(e),
                            crate::TITLE,
                            MB_ICONWARNING | MB_OK,
                        );
                    }
                }
                Reply::Cancelled => {
                    self.pending = false;
                    self.job_cancel = None;
                    self.message.clear()
                }
            }
            self.next_transfer();
        }
    }
    pub(super) fn drop_files(&mut self, drop: HDROP) -> Result<()> {
        unsafe {
            let mut point = POINT::default();
            let _ = DragQueryPoint(drop, &mut point);
            let count = DragQueryFileW(drop, u32::MAX, None);
            let mut paths = Vec::new();
            for i in 0..count {
                let n = DragQueryFileW(drop, i, None);
                let mut text = vec![0; n as usize + 1];
                if DragQueryFileW(drop, i, Some(&mut text)) == n && n != 0 {
                    paths.push(PathBuf::from(OsString::from_wide(&text[..n as usize])))
                }
            }
            DragFinish(drop);
            let xy = self.logical((point.x, point.y));
            let dest = self
                .destination(xy)
                .unwrap_or_else(|| self.pane().folder.path.clone());
            self.transfer(paths, dest, down(VK_SHIFT));
            Ok(())
        }
    }
    fn destination(&self, pos: Pos) -> Option<PathBuf> {
        match self.hit(pos) {
            A::Item(side, i) => {
                let p = if side == 1 {
                    self.tab().right.as_ref()?
                } else {
                    &self.tab().left
                };
                p.folder.get(i).filter(|e| e.dir).map(|_| p.folder.item(i))
            }
            A::Body(side) => Some(
                if side == 1 {
                    self.tab().right.as_ref()?
                } else {
                    &self.tab().left
                }
                .folder
                .path
                .clone(),
            ),
            A::Home => Some(self.home.clone()),
            A::Favorite(i) => self.prefs.pins.get(i).cloned(),
            A::Drive(i) => self.drives.get(i).cloned(),
            _ => None,
        }
    }
}

impl App {
    pub(super) fn press(&mut self, pos: Pos, msg: u32) -> Result<()> {
        if self.editing == Some(Edit::Commands) {
            if let A::Command(i) = self.hit(pos) {
                return self.run_command(i);
            }
            if self.hit(pos) != A::CancelEdit && pos.1 < self.tab_height() + 58 {
                return Ok(());
            }
            return self.finish_edit(false);
        }
        if self.terminal_press(pos) {
            return Ok(());
        }
        self.tooltip = false;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIP);
        }
        if self.editing == Some(Edit::Search) && self.hit(pos) == A::FilterOptions {
            self.finish_edit(true)?;
            self.filter_menu(pos)?;
            if self.editing.is_none() {
                self.begin_edit(Edit::Search);
            }
            return Ok(());
        }
        if self.editing == Some(Edit::Search) && self.hit(pos) == A::ClearFilter {
            return self.finish_edit(false);
        }
        if self.editing.is_some() && self.hit(pos) == A::CancelEdit {
            return self.finish_edit(false);
        }
        if self.editing.is_some() {
            self.finish_edit(self.editing == Some(Edit::Search))?
        }
        if !self.pending && self.cancel.is_none() {
            self.message.clear()
        }
        let hit = self.hit(pos);
        let ctrl = down(VK_CONTROL);
        let shift = down(VK_SHIFT);
        if let A::Item(side, _) | A::Body(side) | A::Header(side, _) | A::Scroll(side) = hit
            && self.tab().side != side
        {
            self.invalidate_navigation();
            self.side(side)
        }
        if msg == WM_RBUTTONUP {
            if matches!(hit, A::Parent(..)) {
                return Ok(());
            }
            if let A::Item(_, i) = hit {
                if !self.pane().folder.selected.contains(&i) {
                    self.p().folder.click(i, false, false);
                    self.load_preview()
                }
            } else if let A::Body(_) = hit {
                self.p().folder.clear()
            }
            return self.menu(A::Empty, pos);
        }
        match hit {
            A::Parent(side, depth, i) => {
                self.side(side);
                if let Some(parent) = self.pane().ancestors.get(depth)
                    && let Some(entry) = parent.folder.get(i)
                {
                    if entry.dir && msg != WM_LBUTTONDBLCLK {
                        self.go(parent.folder.item(i))?;
                    } else if !entry.dir && msg != WM_LBUTTONDBLCLK {
                        let file = parent.folder.item(i);
                        let root = parent.folder.path.clone();
                        self.p().folder.clear();
                        self.go(root)?;
                        self.reveal = Some(file);
                    }
                }
            }
            A::Zoom(0) => {
                self.zoom_drag = true;
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.track_zoom(pos.0);
            }
            A::Item(_, i) => {
                if msg == WM_LBUTTONDBLCLK {
                    if self.pane().view == View::Columns
                        && (self.pane().current() != Some(i)
                            || self.pane().folder.get(i).is_none_or(|e| e.dir))
                    {
                        return Ok(());
                    }
                    return self.open(i);
                }
                if ctrl || shift || !self.pane().folder.selected.contains(&i) {
                    self.p().folder.click(i, ctrl, shift)
                }
                self.load_preview();
                if !ctrl && !shift {
                    self.start_drag(pos, false, true)
                }
            }
            A::Body(_) => {
                if !ctrl && !shift {
                    self.p().folder.clear();
                    self.load_preview()
                }
                self.start_drag(pos, false, false)
            }
            A::Scroll(_) => {
                self.start_drag(pos, true, false);
                self.motion(pos)
            }
            A::Drag => unsafe {
                if msg == WM_LBUTTONDBLCLK {
                    return self.act(A::Max, pos);
                }
                let _ = ReleaseCapture();
                let _ = PostMessageW(
                    Some(self.hwnd),
                    WM_NCLBUTTONDOWN,
                    WPARAM(HTCAPTION as usize),
                    LPARAM(0),
                );
            },
            _ => self.act(hit, pos)?,
        }
        Ok(())
    }
    fn start_drag(&mut self, pos: Pos, scroll: bool, files: bool) {
        let base = if !files && !scroll {
            self.pane().folder.selected.clone()
        } else {
            BTreeSet::new()
        };
        self.drag = Some(Drag {
            start: pos,
            at: pos,
            base,
            scroll,
            files,
        });
        unsafe {
            SetCapture(self.hwnd);
        }
    }
    fn set_zoom(&mut self, value: i32) {
        let zoom = 68 + 8 * Pane::zoom_index(value) as i32;
        if zoom == self.zoom() {
            return;
        }
        self.prefs.zoom = zoom;
        let p = self.p();
        let old = p.row(p.zoom);
        p.zoom = zoom;
        let new = p.row(zoom);
        let scale = |amount: i32| {
            (i64::from(amount) * i64::from(new) / i64::from(old)).min(i64::from(i32::MAX)) as i32
        };
        p.scroll = scale(p.scroll);
        for col in &mut p.ancestors {
            col.scroll = scale(col.scroll)
        }
        if let Some(i) = p.current() {
            p.ensure(i, zoom)
        }
        self.redraw();
    }
    fn track_zoom(&mut self, x: i32) {
        let offset = (x - self.size().0 + 128).clamp(0, 82);
        self.set_zoom(68 + (offset * 40 + 41) / 82);
    }
    pub(super) fn motion(&mut self, pos: Pos) {
        let prev = self.hover;
        self.hover = pos;
        if self.zoom_drag {
            self.track_zoom(pos.0);
            return;
        }
        let Some(d) = &mut self.drag else {
            if self.hit(prev) != self.hit(pos) {
                self.tooltip = false;
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIP);
                    if !matches!(
                        self.hit(pos),
                        A::Body(_)
                            | A::Empty
                            | A::Drag
                            | A::Item(..)
                            | A::Scroll(_)
                            | A::Parent(..)
                    ) {
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.hwnd,
                            ..Default::default()
                        };
                        let _ = TrackMouseEvent(&mut track);
                        SetTimer(Some(self.hwnd), TIP, 550, None);
                    }
                }
                self.redraw()
            }
            return;
        };
        d.at = pos;
        let p = self.tabs[self.tab].pane_mut();
        if d.scroll {
            let (delta, length) = if p.view == View::Gallery {
                (pos.0 - p.body.0, p.body.2)
            } else {
                (pos.1 - p.body.1, p.body.3)
            };
            p.scroll =
                (delta as f64 / length.max(1) as f64 * p.max as f64).clamp(0., p.max as f64) as i32
        } else if !d.files {
            let r = Area::between(d.start, pos);
            let side = self.tabs[self.tab].side;
            let indices = self.hits.iter().filter_map(|(rect, a)| match a {
                A::Item(s, i) if *s == side && rect.clips(r) => Some(*i),
                _ => None,
            });
            self.tabs[self.tab]
                .pane_mut()
                .folder
                .marquee(indices, &d.base);
        }
        self.redraw()
    }
    pub(super) fn release(&mut self, pos: Pos) -> Result<()> {
        if std::mem::take(&mut self.zoom_drag) {
            unsafe {
                let _ = ReleaseCapture();
            }
            self.persist();
            return Ok(());
        }
        let Some(d) = self.drag.take() else {
            return Ok(());
        };
        unsafe {
            let _ = ReleaseCapture();
        }
        if d.files {
            if (pos.0 - d.start.0).abs() + (pos.1 - d.start.1).abs() < 6 {
                if let A::Item(_, i) = self.hit(pos) {
                    self.p().folder.click(i, false, false);
                    if self.pane().view == View::Columns
                        && self.pane().folder.get(i).is_some_and(|e| e.dir)
                    {
                        return self.open(i);
                    }
                }
            } else if self.hit(pos) == A::TrashBin {
                self.trash()
            } else if let Some(dest) = self.destination(pos)
                && dest != self.pane().folder.path
            {
                let list = self.pane().folder.selection();
                self.transfer(list, dest, down(VK_SHIFT))
            }
        }
        self.load_preview();
        Ok(())
    }
    pub(super) fn wheel(&mut self, amount: i32) {
        if let Some(finder) = self.finder.as_mut() {
            finder.step(-amount.signum() * 3);
            return;
        }
        if down(VK_CONTROL) {
            self.change_zoom(amount.signum() * 8);
            return;
        }
        if self.rail_bounds.has(self.hover) {
            self.rail_offset = (self.rail_offset - amount * 4 / 5).clamp(0, self.rail_max);
            return;
        }
        if let A::Item(s, _) | A::Body(s) | A::Scroll(s) | A::Parent(s, ..) = self.hit(self.hover) {
            self.side(s)
        }
        let mouse = self.hover;
        let p = self.p();
        if p.view == View::Columns
            && let Some(column) = p.ancestors.iter_mut().find(|c| c.body.has(mouse))
        {
            column.scroll = (column.scroll - amount * 4 / 5).clamp(0, column.max);
            return;
        }
        p.scroll = (p.scroll - amount * 4 / 5).clamp(0, p.max)
    }
    fn label(&mut self, idx: usize) {
        let list = self.pane().folder.selection();
        for path in list {
            if let Some(i) = self
                .prefs
                .tags
                .iter()
                .position(|(p, t)| *p == path && *t == idx)
            {
                self.prefs.tags.remove(i);
            } else {
                self.prefs.tags.push((path, idx))
            }
        }
        self.persist()
    }
    fn show_tag(&mut self, idx: usize) {
        let entries = Preferences::entries(
            self.prefs
                .tags
                .iter()
                .filter(|(_, t)| *t == idx)
                .map(|(p, _)| p.clone()),
        );
        self.virtual_view(TAGS.get(idx).map_or("Starred", |t| t.0).into(), entries)
    }
    pub(super) fn act(&mut self, a: A, pos: Pos) -> Result<()> {
        if let A::Command(i) = a {
            return self.run_command(i);
        }
        match a {
            A::Close => self.close(),
            A::Min => unsafe {
                let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
            },
            A::Max => unsafe {
                let _ = ShowWindow(
                    self.hwnd,
                    if IsZoomed(self.hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    },
                );
            },
            A::Sidebar => {
                let w = self.size().0;
                if w < 600 {
                    self.menu(A::Sidebar, pos)?;
                } else if self.auto_hide_rail(w) {
                    self.sidebar_override = !self.sidebar_override;
                } else {
                    self.prefs.sidebar = !self.prefs.sidebar;
                    self.persist()
                }
            }
            A::Back | A::Forward | A::Up => {
                self.invalidate_navigation();
                if self.pane().title.is_some() {
                    self.close_tab(self.tab);
                    return Ok(());
                }
                let p = self.p();
                match a {
                    A::Back => p.folder.back(),
                    A::Forward => p.folder.forward(),
                    _ => p.folder.up(),
                }
                .map_err(io_error)?;
                p.update();
                self.prefs.apply(self.tabs[self.tab].pane_mut());
            }
            A::Down => {
                if let Some(i) = self.pane().current()
                    && self.pane().folder.get(i).is_some_and(|e| e.dir)
                {
                    self.open(i)?
                }
            }
            A::Home => self.go(self.home.clone())?,
            A::Refresh => {
                self.invalidate_navigation();
                self.refresh()
            }
            A::Path => self.begin_edit(Edit::Address),
            A::New => self.begin_edit(Edit::New),
            A::View(v) => self.view(v),
            A::Split => self.split()?,
            A::More | A::Sort | A::Tag | A::Share | A::Groups | A::Jobs | A::Select => {
                self.menu(a, pos)?
            }
            A::NewTab => self.new_tab(self.pane().folder.path.clone())?,
            A::CloseTab(i) => self.close_tab(i),
            A::Tab(i) => self.activate(i),
            A::Preview | A::PreviewClose => {
                let p = self.p();
                p.show_preview = !p.show_preview;
                self.load_preview()
            }
            A::Zoom(0) => {
                self.set_zoom(76);
                self.persist()
            }
            A::Zoom(i) => self.change_zoom(i * 8),
            A::Search => self.begin_edit(Edit::Search),
            A::ClearFilter => self.reset_search(),
            A::FilterOptions => self.filter_menu(pos)?,
            A::CancelEdit => self.finish_edit(false)?,
            A::Connect => self.begin_edit(Edit::Connect),
            A::Pin => {
                let path = self.pane().folder.path.clone();
                if let Some(i) = self.prefs.pins.iter().position(|p| *p == path) {
                    self.prefs.pins.remove(i);
                } else {
                    self.prefs.pins.push(path)
                }
                self.persist()
            }
            A::TrashBin => {
                if let Some(path) = ops::local_trash() {
                    fs::create_dir_all(&path).map_err(io_error)?;
                    self.go(path)?
                } else {
                    ops::show_trash(self.hwnd)?
                }
            }
            A::Label(i) => self.show_tag(i),
            A::Favorite(i) => {
                if let Some(path) = self.prefs.pins.get(i) {
                    self.go(path.clone())?
                }
            }
            A::Drive(i) => {
                if let Some(path) = self.drives.get(i) {
                    self.go(path.clone())?
                }
            }
            A::Places(0) => {
                let e = Preferences::entries(self.prefs.recents.iter().cloned());
                self.virtual_view("Recents".into(), e)
            }
            A::Places(1) => self.begin_edit(Edit::Connect),
            A::Places(_) => self.go(std::env::var_os("ProgramFiles")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("C:\\Program Files")))?,
            A::Parent(s, depth, i) => {
                self.side(s);
                if let Some(parent) = self.pane().ancestors.get(depth).map(|c| &c.folder)
                    && let Some(entry) = parent.get(i)
                {
                    let path = parent.item(i);
                    if entry.dir {
                        self.go(path)?
                    } else {
                        ops::open(self.hwnd, &path)?;
                    }
                }
            }
            A::Crumb(0) => self.begin_edit(Edit::Address),
            A::Crumb(i) => {
                if let Some(p) = self.pane().folder.path.ancestors().nth(i) {
                    self.go(p.into())?
                }
            }
            A::Header(_, n) => self.sort([Sort::Name, Sort::Size, Sort::Type, Sort::Modified][n]),
            A::Restore => self.undo(),
            _ => {}
        }
        Ok(())
    }
    fn menu(&mut self, a: A, pos: Pos) -> Result<()> {
        let p = self.pane();
        let paths = if matches!(a, A::Empty | A::Share | A::Tag) {
            p.folder.selection()
        } else {
            vec![]
        };
        let some = !paths.is_empty();
        let mut commands: Vec<(usize, String, bool)> = vec![];
        let mut add = |id, text: &str, on| commands.push((id, text.into(), on));
        match a {
            A::Sidebar => {
                add(120, "Home", false);
                add(121, "Recents", false);
                add(122, "Trash", false);
                add(123, "Connect to Server", false);
                for (i, d) in self.drives.iter().enumerate() {
                    add(300 + i, &d.display().to_string(), p.folder.path == *d)
                }
                for (i, d) in self.prefs.pins.iter().enumerate() {
                    add(
                        400 + i,
                        &basename(d).replace('&', "&&"),
                        p.folder.path == *d,
                    )
                }
            }
            A::Jobs => {
                add(
                    0,
                    if self.pending {
                        "Operation in progress…"
                    } else {
                        "File Operations"
                    },
                    false,
                );
                add(45, "Review interrupted operations…", false);
                for (i, task) in self.queue.iter().enumerate() {
                    add(
                        200 + i,
                        &format!("Cancel queued · {}", task.label().replace('&', "&&")),
                        false,
                    )
                }
                if self.job_cancel.is_some() {
                    add(46, "Cancel operation", false)
                }
                if !self.undo.is_empty() {
                    add(14, "Undo\tCtrl+Z", false)
                }
                if self.redo.is_some() {
                    add(15, "Redo\tCtrl+Y", false)
                }
                if self.history.is_empty() {
                    add(0, "No recent operations", false)
                }
                for s in self.history.iter().take(10) {
                    add(0, &s.replace('&', "&&"), false)
                }
            }
            A::Toolbar => {
                for (i, (act, name)) in BUTTONS.iter().enumerate() {
                    add(140 + i, name, self.prefs.button_visible(*act))
                }
                add(146, "Restore defaults", false)
            }
            A::Language => {
                for (i, label) in ["English", "Deutsch", "Français", "Español", "മലയാളം"]
                    .iter()
                    .enumerate()
                {
                    add(92 + i, label, self.prefs.language == i);
                }
            }
            A::Index => {
                add(0, "Rebuild to include new names", false);
                add(86, "Search indexed names…", false);
                add(87, "Build or rebuild this folder’s index", false);
                add(88, "Exclude names (separate with ;)…", false);
                add(89, "Remove this folder’s index", false);
            }
            A::Groups => {
                add(80, "No grouping", !p.grouped);
                for (i, (sort, name)) in [
                    (Sort::Name, "Initial"),
                    (Sort::Size, "Size"),
                    (Sort::Type, "Kind"),
                    (Sort::Modified, "Date modified"),
                ]
                .into_iter()
                .enumerate()
                {
                    add(81 + i, name, p.grouped && p.folder.sort == sort);
                }
            }
            A::Sort => {
                for (i, (s, name)) in [
                    (Sort::Name, "Name"),
                    (Sort::Size, "Size"),
                    (Sort::Type, "Kind"),
                    (Sort::Modified, "Date Modified"),
                ]
                .into_iter()
                .enumerate()
                {
                    add(i + 20, name, p.folder.sort == s)
                }
                add(24, "Reverse order", p.folder.reverse);
                add(118, "Search options", p.folder.has_filter());
                if p.folder.has_filter() {
                    add(119, "Clear filters", false);
                }
                add(25, "Show hidden files\tCtrl+H", p.folder.hidden);
                add(26, "Show file extensions", p.folder.extensions)
            }
            A::Tag => {
                for (i, (name, _)) in TAGS.iter().enumerate() {
                    add(
                        60 + i,
                        name,
                        paths
                            .first()
                            .is_some_and(|p| self.prefs.tags.contains(&(p.clone(), i))),
                    )
                }
                add(67, "Starred", false);
                if !some {
                    add(0, "Choose a tag to browse", false)
                }
            }
            A::Select => {
                add(1, "Select all\tCtrl+A", false);
                add(2, "Clear selection\tEsc", false);
                add(3, "Invert selection", false)
            }
            A::Share => {
                if some {
                    add(7, "Copy files", false);
                    add(50, "Compress to ZIP", false);
                    add(53, "Compress to TAR", false);
                    add(54, "Compress to TAR.GZ", false);
                    add(55, "Compress to TAR.XZ", false);
                }
                add(
                    48,
                    if some {
                        "Copy paths"
                    } else {
                        "Copy folder path"
                    },
                    false,
                );
                if some && self.tab().right.is_some() {
                    add(16, "Copy to other pane", false);
                }
            }
            A::Empty => {
                if paths.len() > 1 {
                    add(100, "Rename selected items…", false);
                }
                if some {
                    add(4, "Open\tEnter", false);
                    if paths.len() <= 1024
                        && p.folder
                            .selected
                            .iter()
                            .all(|i| p.folder.get(*i).is_some_and(|e| e.dir))
                    {
                        add(182, "Customize folders…", false);
                    }
                    add(5, "Open folder in new tab", false);
                    add(6, "Preview\tSpace", false);
                    add(7, "Copy\tCtrl+C", false);
                    add(8, "Cut\tCtrl+X", false);
                    add(9, "Duplicate\tCtrl+D", false);
                    if paths.len() == 1 {
                        if !paths[0].is_dir() {
                            add(49, "Open with…", false);
                            if !self.pending {
                                add(117, "Copy or resume to…", false);
                            }
                            add(101, "Open in custom app…", false);
                            if media::supported(&paths[0]) {
                                add(102, "Play media", false)
                            }
                        }
                        if ops::local_trash()
                            .is_some_and(|root| paths[0].parent() == Some(root.as_path()))
                        {
                            add(90, "Restore from Trash…", false)
                        }
                        add(48, "Copy path", false);
                        add(10, "Rename\tF2", false);
                        add(11, "Properties\tAlt+Enter", false)
                    }
                    if paths.len() <= 64 {
                        add(116, "Custom actions…", false);
                    }
                    add(12, "Tags…", false);
                    add(13, "Move to Trash\tDelete", false);
                    if self.tab().right.is_some() {
                        add(16, "Copy to other pane", false);
                        add(17, "Move to other pane", false)
                    }
                }
                add(18, "Paste\tCtrl+V", false);
                add(19, "New folder\tCtrl+Shift+N", false);
                if !self.undo.is_empty() {
                    add(14, "Undo\tCtrl+Z", false);
                }
                if self.redo.is_some() {
                    add(15, "Redo\tCtrl+Y", false);
                }
                if some {
                    add(50, "Compress to ZIP", false);
                    add(53, "Compress to TAR", false);
                    add(54, "Compress to TAR.GZ", false);
                    add(55, "Compress to TAR.XZ", false);
                    if paths.len() == 1 && archives::supported(&paths[0]) {
                        add(51, "Extract archive here", false);
                        add(52, "Show archive contents", false)
                    }
                }
                add(27, "Open in Windows Shell", false);
            }
            _ => {
                add(111, "Find a command…\tCtrl+Shift+P", false);
                add(28, "New tab\tCtrl+T", false);
                add(29, "Split view\tF3", self.tab().right.is_some());
                if self.tab().right.is_some() {
                    add(47, "Compare folders…", false)
                }
                for (i, (v, n)) in [
                    (View::Grid, "Icons\tCtrl+1"),
                    (View::List, "List\tCtrl+2"),
                    (View::Columns, "Columns\tCtrl+3"),
                    (View::Gallery, "Gallery\tCtrl+4"),
                ]
                .into_iter()
                .enumerate()
                {
                    add(30 + i, n, p.view == v)
                }
                add(6, "Preview\tSpace", p.show_preview);
                add(34, "Show sidebar", self.show_rail(self.size().0));
                add(35, "Show status bar", self.prefs.status);
                add(36, "Trash animations", self.prefs.animations);
                add(115, "Customize toolbar…", false);
                if p.title.is_none() {
                    add(183, "Customize this folder…", false);
                }
                add(25, "Show hidden files\tCtrl+H", p.folder.hidden);
                add(26, "Show file extensions", p.folder.extensions);
                add(37, "Sort and filter…", false);
                if p.title.is_none() {
                    add(109, "Save view and filter for this folder", false);
                    if self.prefs.layouts.iter().any(|l| l.path == p.folder.path) {
                        add(110, "Forget saved view and filter", false);
                    }
                }
                add(38, "File Operations\tCtrl+J", false);
                add(19, "New folder", false);
                add(118, "Search options", p.folder.has_filter());
                add(39, "Search subfolders\tCtrl+Enter", false);
                add(40, "Search file contents\tCtrl+Shift+Enter", false);
                add(41, "Find duplicates", false);
                add(91, "Language…", false);
                add(85, "Search index…", false);
                add(42, "Open terminal here\tCtrl+Shift+O", false);
                add(112, "Terminal panel\tCtrl+`", self.tab().terminal.is_some());
                add(43, "Connect to server", false);
                add(103, "Map network drive…", false);
                add(104, "Disconnect network drive…", false);
                add(105, "Choose custom app…", false);
                add(106, "Manage custom app…", false);
                add(114, "Manage action packs…", false);
                if self.player.active() {
                    add(107, self.player.action(), false);
                    add(108, "Stop", false);
                }
                add(44, "Trash", false);
                add(27, "Open in Windows Shell", false);
                for (i, n) in ["Dark", "Light", "Ice Blue", "Burgundy"].iter().enumerate() {
                    add(70 + i, n, self.prefs.theme == i)
                }
            }
        }
        let chosen = popups::show(self, a, pos, &commands)?;
        self.dispatch(chosen, pos, paths)
    }
    pub(super) fn dispatch(&mut self, chosen: usize, pos: Pos, paths: Vec<PathBuf>) -> Result<()> {
        let some = !paths.is_empty();
        let p = self.pane();
        match chosen {
            118 => self.filter_menu(pos)?,
            119 => self.reset_search(),
            130 => self.act(A::Path, pos)?,
            131 => self.act(A::Search, pos)?,
            132 => self.act(A::Refresh, pos)?,
            133 => self.act(A::Up, pos)?,
            134 => self.change_zoom(8),
            135 => self.change_zoom(-8),
            136 => self.act(A::Zoom(0), pos)?,
            137 => self.menu(A::Groups, pos)?,
            120..=123 => self.act(
                [A::Home, A::Places(0), A::TrashBin, A::Connect][chosen - 120],
                pos,
            )?,
            300..=399 => self.act(A::Drive(chosen - 300), pos)?,
            400.. => self.act(A::Favorite(chosen - 400), pos)?,
            1 => self.p().folder.select_all(),
            2 => self.p().folder.clear(),
            3 => {
                let p = self.p();
                p.folder.selected = (0..p.folder.len())
                    .filter(|i| !p.folder.selected.contains(i))
                    .collect()
            }
            4 => {
                if let Some(i) = p.current() {
                    self.open(i)?
                }
            }
            5 => {
                if let Some(path) = paths.first() {
                    self.new_tab(if path.is_dir() {
                        path.clone()
                    } else {
                        path.parent().unwrap_or(&p.folder.path).into()
                    })?
                }
            }
            6 => self.act(A::Preview, pos)?,
            7 | 8 => self.clipboard(chosen == 8)?,
            9 => self.transfer(paths, p.folder.path.clone(), false),
            10 => self.begin_edit(Edit::Rename),
            11 => {
                if let Some(path) = paths.first() {
                    ops::properties(self.hwnd, path)?
                }
            }
            12 => self.menu(A::Tag, pos)?,
            13 => self.trash(),
            14 => self.undo(),
            15 => self.redo(),
            16 | 17 => {
                let t = self.tab();
                let target = if t.side == 1 {
                    &t.left
                } else {
                    t.right.as_ref().unwrap_or(&t.left)
                };
                self.transfer(paths, target.folder.path.clone(), chosen == 17)
            }
            18 => self.paste(),
            19 => self.begin_edit(Edit::New),
            20..=23 => self.sort([Sort::Name, Sort::Size, Sort::Type, Sort::Modified][chosen - 20]),
            24 => self.sort(p.folder.sort),
            25 => self.hidden(),
            26 => {
                self.prefs.extensions = !self.prefs.extensions;
                self.p().folder.extensions = self.prefs.extensions;
                self.persist()
            }
            27 => {
                Command::new(std::env::current_exe().map_err(io_error)?)
                    .arg("--shell")
                    .arg(&p.folder.path)
                    .spawn()
                    .map_err(io_error)?;
            }
            28 => self.act(A::NewTab, pos)?,
            29 => self.split()?,
            30..=33 => {
                self.view([View::Grid, View::List, View::Columns, View::Gallery][chosen - 30])
            }
            34 => self.act(A::Sidebar, pos)?,
            35 => {
                self.prefs.status = !self.prefs.status;
                self.persist();
                // Notify Odyssey windows only. Receivers read the saved value.
                unsafe {
                    let mut after = None;
                    while let Ok(h) = FindWindowExW(None, after, w!("Odyssey.Files"), None) {
                        if h != self.hwnd {
                            let _ = PostMessageW(Some(h), STATUS, WPARAM(0), LPARAM(0));
                        }
                        after = Some(h);
                    }
                }
            }
            36 => {
                self.prefs.animations = !self.prefs.animations;
                if !self.prefs.animations {
                    self.animation.clear();
                    self.returning.clear()
                }
                self.persist()
            }
            37 => self.menu(A::Sort, pos)?,
            38 => self.menu(A::Jobs, pos)?,
            39..=41 => self.recursive((chosen - 39) as u8),
            42 => self.external_terminal()?,
            111 => self.open_commands(false),
            112 => self.toggle_terminal()?,
            43 => self.begin_edit(Edit::Connect),
            44 => self.act(A::TrashBin, pos)?,
            45 => {
                let reviews = journal::reviews().map_err(io_error)?;
                if reviews.is_empty() {
                    self.message = "No interrupted operations found.".into()
                }
                for review in reviews {
                    let question = format!(
                        "{}\n\nAfter checking both locations, mark this record as reviewed? No files will be changed.",
                        review.summary()
                    );
                    match unsafe {
                        MessageBoxW(
                            Some(self.hwnd),
                            &HSTRING::from(question),
                            w!("Review interrupted operation"),
                            MB_YESNOCANCEL | MB_DEFBUTTON2,
                        )
                    } {
                        IDYES => review.resolve().map_err(io_error)?,
                        IDNO => (),
                        _ => break,
                    }
                }
            }
            46 => {
                if let Some(cancel) = &self.job_cancel {
                    cancel.store(true, Ordering::Relaxed)
                }
            }
            200..=211 => {
                self.queue.remove(chosen - 200);
                self.message = format!("{} waiting", self.queue.len());
            }
            109 | 110 => {
                let Some(snapshot) = library::Layout::capture(p) else {
                    return Err(Error::new(
                        E_INVALIDARG,
                        "Choose a folder and a shorter filter.",
                    ));
                };
                self.prefs.layouts.retain(|l| l.path != snapshot.path);
                if chosen == 109 {
                    if self.prefs.layouts.len() >= 64 {
                        return Err(Error::new(
                            E_FAIL,
                            "64 views already saved. Forget a saved view first.",
                        ));
                    }
                    self.prefs.layouts.push(snapshot);
                }
                self.persist()
            }
            100 => self.begin_edit(Edit::Bulk),
            101 => {
                if let Some(path) = paths.first() {
                    integrations::invoke(self.hwnd, path)?
                }
            }
            102 => {
                if let Some(path) = paths.first() {
                    self.player.play(self.hwnd, path)?;
                    self.message = format!("Playing {}", basename(path))
                }
            }
            103 | 104 => {
                network::map_dialog(self.hwnd, chosen == 104)?;
                self.drives = model::drives()
            }
            105 => integrations::choose(self.hwnd)?,
            106 => integrations::manage(self.hwnd)?,
            114 => integrations::manage_packs(self, pos)?,
            115 => self.menu(A::Toolbar, pos)?,
            182 => self.decorate(&paths, pos)?,
            183 => {
                let folder = p.folder.path.clone();
                self.decorate(&[folder], pos)?;
            }
            116 => integrations::run_pack(self, pos, &paths)?,
            117 if !self.pending => {
                if let [source] = paths.as_slice()
                    && let Some(dest) = copy_destination(self.hwnd)?
                {
                    let source = source.clone();
                    let cancel = Arc::new(AtomicBool::new(false));
                    self.job_cancel = Some(cancel.clone());
                    self.submit("Copying…", move |_| resume::copy(&source, &dest, &cancel));
                }
            }
            140..=146 => {
                if chosen == 146 {
                    self.prefs.toolbar_hidden = 0;
                } else {
                    self.prefs.toolbar_hidden ^= 1 << (chosen - 140);
                }
                self.persist();
            }
            107 => self.player.toggle(self.hwnd)?,
            108 => self.player.stop(),
            47 => self.compare_panes(),
            48 => {
                let list = if paths.is_empty() {
                    std::slice::from_ref(&p.folder.path)
                } else {
                    &paths
                };
                ops::copy_paths(self.hwnd, list)?;
                self.message = "Paths copied".into();
            }
            49 => {
                if let Some(file) = paths.first() {
                    ops::open_with(self.hwnd, file)?;
                }
            }
            91 => self.menu(A::Language, pos)?,
            92..=96 => {
                self.prefs.language = chosen - 92;
                self.persist();
            }
            90 => {
                if let Some(path) = paths.first().cloned() {
                    self.submit("Restoring…", move |hwnd| {
                        let restored = ops::restore_trashed(hwnd, &path)?;
                        Ok(Reply::Done(format!("Restored {}", restored.display())))
                    })
                }
            }
            85 => self.menu(A::Index, pos)?,
            86 => self.begin_edit(Edit::IndexQuery),
            87 => self.index_job(false),
            88 => self.begin_edit(Edit::Exclusions),
            89 => self.index_job(true),
            80 => self.p().grouped = false,
            81..=84 => {
                let sort = [Sort::Name, Sort::Size, Sort::Type, Sort::Modified][chosen - 81];
                if p.folder.sort != sort {
                    self.sort(sort);
                }
                self.p().grouped = true;
                self.view(View::List);
            }
            50..=55 => self.archive(chosen, paths)?,
            60..=67 => {
                if some {
                    self.label(chosen - 60)
                } else {
                    self.show_tag(chosen - 60)
                }
            }
            70..=73 => {
                self.prefs.theme = chosen - 70;
                self.persist()
            }
            _ => {}
        }
        Ok(())
    }
    fn hidden(&mut self) {
        self.prefs.hidden = !self.prefs.hidden;
        self.p().folder.hidden = self.prefs.hidden;
        self.p().folder.rebuild();
        self.persist()
    }
}

impl App {
    fn archive(&mut self, kind: usize, paths: Vec<PathBuf>) -> Result<()> {
        let Some(file) = paths.first().cloned() else {
            return Ok(());
        };
        let dest = file
            .parent()
            .ok_or_else(|| Error::new(E_INVALIDARG, "Select a file or folder"))?;
        if self.pending {
            self.message = "An operation is running".into();
            return Ok(());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.job_cancel = Some(cancel.clone());
        if kind == 52 {
            self.submit("Reading archive…", move |_| {
                let entries = match archives::list_with(&file, &cancel) {
                    Ok(entries) => entries,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                        return Ok(Reply::Cancelled);
                    }
                    Err(e) => return Err(io_error(e)),
                };
                Ok(Reply::Contents(basename(&file), entries))
            })
        } else if matches!(kind, 50 | 53..=55) {
            let extension = match kind {
                53 => "tar",
                54 => "tar.gz",
                55 => "tar.xz",
                _ => "zip",
            };
            let target = dest.join(format!("{}.{extension}", basename(&file)));
            self.submit("Compressing…", move |_| {
                let job =
                    journal::Journal::begin("Compress", &paths, Some(&target)).map_err(io_error)?;
                if let Err(e) = archives::compress_with(&paths, &target, &cancel) {
                    if e.kind() == io::ErrorKind::Interrupted {
                        job.finish().map_err(io_error)?;
                        return Ok(Reply::Cancelled);
                    }
                    return Err(io_error(e));
                }
                job.finish().map_err(io_error)?;
                Ok(Reply::Done(format!("Created {}", basename(&target))))
            })
        } else {
            let target = dest.join(archives::stem(&file));
            self.submit("Extracting…", move |_| {
                let job =
                    journal::Journal::begin("Extract", std::slice::from_ref(&file), Some(&target))
                        .map_err(io_error)?;
                if let Err(e) = archives::extract_with(&file, &target, &cancel) {
                    if e.kind() == io::ErrorKind::Interrupted {
                        job.finish().map_err(io_error)?;
                        return Ok(Reply::Cancelled);
                    }
                    return Err(io_error(e));
                }
                job.finish().map_err(io_error)?;
                Ok(Reply::Done(format!("Extracted {}", basename(&target))))
            })
        }
        Ok(())
    }
    pub(super) fn key(&mut self, m: &MSG) -> Result<bool> {
        if let Some(handled) = self.terminal_key(m)? {
            return Ok(handled);
        }
        let k = VIRTUAL_KEY(m.wParam.0 as u16);
        let ctrl = down(VK_CONTROL);
        let alt = down(VK_MENU);
        let shift = down(VK_SHIFT);
        if self.editing == Some(Edit::Commands) {
            return self.command_key(k);
        }
        if k == VK_DOWN && alt && self.editing == Some(Edit::Search) {
            self.finish_edit(true)?;
            self.filter_menu((self.size().0 - 86, self.tab_height() + 54))?;
            if self.editing.is_none() {
                self.begin_edit(Edit::Search);
            }
            return Ok(true);
        }
        if let Some(kind) = self.editing {
            if k == VK_ESCAPE {
                self.finish_edit(false)?
            } else if k == VK_RETURN {
                self.finish_edit(true)?;
                if kind == Edit::Search && ctrl {
                    self.recursive(shift as u8)
                }
            } else {
                return Ok(false);
            }
            return Ok(true);
        }
        if (ctrl && shift && k == VK_P) || k == VK_F1 {
            self.open_commands(k == VK_F1);
            return Ok(true);
        }
        if ctrl && alt && k == VK_RETURN {
            if let Some(i) = self.pane().current()
                && self.pane().folder.get(i).is_some_and(|e| e.dir)
            {
                let path = self.pane().folder.item(i);
                if self.tab().right.is_none() {
                    self.split()?;
                }
                self.side(1 - self.tab().side);
                self.go(path)?;
            }
        } else if alt {
            match k {
                _ if (VK_1.0..=VK_9.0).contains(&k.0) => {
                    let idx = if k == VK_9 {
                        self.tabs.len() - 1
                    } else {
                        (k.0 - VK_1.0) as usize
                    };
                    if idx < self.tabs.len() {
                        self.activate(idx)
                    }
                }
                VK_LEFT => self.act(A::Back, (0, 0))?,
                VK_RIGHT => self.act(A::Forward, (0, 0))?,
                VK_UP => self.act(A::Up, (0, 0))?,
                VK_HOME => self.act(A::Home, (0, 0))?,
                VK_RETURN => {
                    if let Some(path) = self.pane().selected() {
                        ops::properties(self.hwnd, &path)?
                    }
                }
                _ => return Ok(false),
            }
        } else if ctrl {
            match k {
                VK_R => self.act(A::Refresh, (0, 0))?,
                VK_T => self.act(A::NewTab, (0, 0))?,
                VK_W => self.close_tab(self.tab),
                VK_TAB => {
                    let n = self.tabs.len();
                    self.activate((self.tab + if shift { n - 1 } else { 1 }) % n)
                }
                VK_L => self.begin_edit(Edit::Address),
                VK_F if shift => self.recursive(0),
                VK_F => self.begin_edit(Edit::Search),
                VK_H => self.hidden(),
                VK_N if shift => self.begin_edit(Edit::New),
                VK_N => {
                    Command::new(std::env::current_exe().map_err(io_error)?)
                        .arg(&self.pane().folder.path)
                        .spawn()
                        .map_err(io_error)?;
                }
                VK_A => {
                    self.p().folder.select_all();
                    self.load_preview()
                }
                VK_C | VK_X => self.clipboard(k == VK_X)?,
                VK_V => self.paste(),
                VK_D => self.transfer(
                    self.pane().folder.selection(),
                    self.pane().folder.path.clone(),
                    false,
                ),
                VK_Z if !shift => self.undo(),
                VK_Y | VK_Z => self.redo(),
                VK_I if shift => self.index_job(false),
                VK_I => self.begin_edit(Edit::IndexQuery),
                VK_J => self.menu(A::Jobs, (self.size().0 - 130, 52))?,
                VK_1 | VK_2 | VK_3 | VK_4 => self.view(
                    [View::Grid, View::List, View::Columns, View::Gallery][(k.0 - VK_1.0) as usize],
                ),
                VK_OEM_PLUS | VK_ADD => self.change_zoom(8),
                VK_OEM_MINUS | VK_SUBTRACT => self.change_zoom(-8),
                VK_0 => {
                    self.set_zoom(76);
                    self.persist()
                }
                VK_RETURN => self.recursive(shift as u8),
                VK_B => self.act(A::Sidebar, (0, 0))?,
                _ => return Ok(false),
            }
        } else {
            match k {
                VK_SPACE => self.act(A::Preview, (0, 0))?,
                VK_F2 => self.begin_edit(Edit::Rename),
                VK_F3 => self.act(A::Split, (0, 0))?,
                VK_F4 => self.view(if self.pane().view == View::Columns {
                    self.pane().before_columns
                } else {
                    View::Columns
                }),
                VK_F9 => self.act(A::Sidebar, (105, self.tab_height() + 48))?,
                VK_F5 => self.act(A::Refresh, (0, 0))?,
                VK_F6 | VK_TAB if self.tab().right.is_some() => {
                    self.invalidate_navigation();
                    self.side(1 - self.tab().side);
                    self.load_preview()
                }
                VK_F10 | VK_APPS => self.menu(
                    if shift || k == VK_APPS {
                        A::Empty
                    } else {
                        A::More
                    },
                    self.center(self.pane().current().unwrap_or(0)),
                )?,
                VK_DELETE if !shift => self.trash(),
                VK_ESCAPE => {
                    self.invalidate_navigation();
                    if self.pane().folder.has_filter() {
                        self.reset_search()
                    } else if self.pane().show_preview {
                        self.p().show_preview = false;
                        self.load_preview()
                    } else {
                        self.p().folder.clear();
                        self.load_preview()
                    }
                }
                VK_BACK => self.act(A::Up, (0, 0))?,
                VK_RETURN => {
                    if let Some(i) = self.pane().current() {
                        self.open(i)?
                    }
                }
                VK_LEFT if self.pane().view == View::Columns => self.act(A::Up, (0, 0))?,
                VK_RIGHT if self.pane().view == View::Columns => self.act(A::Down, (0, 0))?,
                VK_HOME | VK_END | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                    let z = self.zoom();
                    let p = self.p();
                    if p.folder.is_empty() {
                        return Ok(true);
                    }
                    let n = p.folder.len();
                    let cols = p.cols.max(1);
                    let i = p.folder.focus.unwrap_or(0);
                    let span = if p.view == View::Gallery {
                        p.body.2
                    } else {
                        p.body.3
                    };
                    let page = (span / p.row(z)).max(1) as usize * cols;
                    let next = if p.folder.focus.is_none() && k != VK_END {
                        0
                    } else {
                        match k {
                            VK_HOME => 0,
                            VK_END => n - 1,
                            VK_LEFT => i.saturating_sub(1),
                            VK_RIGHT => i + 1,
                            VK_UP => i.saturating_sub(cols),
                            VK_DOWN => i + cols,
                            VK_PRIOR => i.saturating_sub(page),
                            _ => i + page,
                        }
                        .min(n - 1)
                    };
                    p.folder.click(next, false, shift);
                    p.ensure(next, z);
                    self.load_preview()
                }
                _ if (VK_A.0..=VK_Z.0).contains(&k.0) => {
                    let key = (k.0 as u8 as char).to_ascii_lowercase();
                    let z = self.zoom();
                    let p = self.p();
                    let n = p.folder.len();
                    let start = p.folder.focus.map_or(0, |i| i + 1);
                    if let Some(i) = (0..n).map(|i| (start + i) % n).find(|i| {
                        p.folder
                            .get(*i)
                            .is_some_and(|e| e.display(true).to_ascii_lowercase().starts_with(key))
                    }) {
                        p.folder.click(i, false, false);
                        p.ensure(i, z);
                        self.load_preview()
                    }
                }
                _ => return Ok(false),
            }
        }
        Ok(true)
    }
    pub(super) fn check(&mut self, path: &Path) -> Result<bool> {
        if !self.painted || self.pane().folder.path != path || self.pane().folder.is_empty() {
            return Err(Error::new(
                E_FAIL,
                "Initial view did not paint the requested folder",
            ));
        }
        if self.tab().right.is_none() {
            self.split()?;
            self.side(1);
            self.p().view = View::List;
            self.p().folder.click(0, false, false);
            self.redraw();
            return Ok(false);
        }
        if self.tab().left.folder.path != path
            || self.pane().folder.selected.len() != 1
            || self.paint_count < 2
            || self.pane().body.2 <= 0
            || !self.hits.iter().any(|(_, a)| *a == A::Item(1, 0))
        {
            return Err(Error::new(
                E_FAIL,
                "Split view did not display both folders",
            ));
        }
        let widths = [360, 640, 960, 1440];
        if self.smoke_stage > 0 {
            let (width, height) = self.size();
            // Include the resize border in the requested outer width.
            if (width - widths[self.smoke_stage - 1]).abs() > 32
                || ![A::More, A::Search, A::Item(0, 0), A::Item(1, 0)]
                    .into_iter()
                    .all(|target| {
                        self.hits.iter().any(|(r, a)| {
                            *a == target
                                && r.0 >= 0
                                && r.1 >= 0
                                && r.2 > 0
                                && r.3 > 0
                                && r.0 + r.2 <= width
                                && r.1 + r.3 <= height
                                && self.hit((r.0 + r.2 / 2, r.1 + r.3 / 2)) == target
                        })
                    })
            {
                return Err(Error::new(
                    E_FAIL,
                    format!("Controls clipped or overlapped at {width}×{height}"),
                ));
            }
        }
        if self.smoke_stage < widths.len() {
            let width = widths[self.smoke_stage];
            self.smoke_stage += 1;
            self.painted = false;
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    self.px(width),
                    self.px(580),
                    SWP_NOZORDER | SWP_NOMOVE | SWP_NOACTIVATE,
                )?;
            }
            self.redraw();
            return Ok(false);
        }
        self.split()?;
        Ok(true)
    }
}
