//! One network item at a time across panes, independent of the local worker.
//! All model changes happen on GTK's thread. Workers only own GIO handles.
mod copy;
mod download;
pub(crate) mod edit;
mod journal;
mod upload;
use crate::Directory;
use crate::transfer_ui::conflict::{Choice, Conflict, Policy, alternate};
use copy::Outcome;
pub(crate) use copy::revision;
use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::{gdk, gio, glib, prelude::*};
use journal::Journal;
use odyssey_core::backend::{Action, Backend};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Item {
    source: gio::File,
    target: gio::File,
    moving: bool,
    started: bool,
    version: Option<String>,
    reviewed_parent: Option<std::sync::Arc<std::fs::File>>,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum State {
    Waiting,
    Running,
    Pausing,
    Paused,
    Cancelling,
    Failed,
    Conflict,
    Cancelled,
    Finished,
}

struct Job {
    items: RefCell<VecDeque<Item>>,
    total: usize,
    skipped: Cell<usize>,
    retained: Cell<usize>,
    move_requested: bool,
    cut: RefCell<Option<(gdk::Clipboard, glib::WeakRef<gdk::ContentProvider>)>>,
    streamed: Cell<u64>,
    state: Cell<State>,
    cancel: RefCell<gio::Cancellable>,
    message: RefCell<String>,
    conflict: RefCell<Option<Rc<Conflict>>>,
    policy: Cell<Option<Policy>>,
    labels: RefCell<Vec<glib::WeakRef<gtk::Label>>>,
    journal: RefCell<Journal>,
}

thread_local! {
    static EDITS: RefCell<Vec<gio::File>> = const {RefCell::new(Vec::new())};
    static JOBS: RefCell<Vec<Rc<Job>>> = const { RefCell::new(Vec::new()) };
    static PANELS: RefCell<Vec<glib::WeakRef<gtk::Box>>> = const {RefCell::new(Vec::new())};
    static DIRECTORIES: RefCell<Vec<glib::WeakRef<Directory>>> = const {RefCell::new(Vec::new())};
    static RESTORED: Cell<bool> = const {Cell::new(false)};
}

pub(crate) fn watch(dir: &Directory) {
    DIRECTORIES.with_borrow_mut(|dirs| {
        dirs.retain(|d| d.upgrade().is_some());
        dirs.push(dir.downgrade());
    });
}

// A closed page is no longer a transfer refresh target or an open pane,
// even when GTK still retains its model for a frame or a pending callback.
pub(crate) fn unwatch(dir: &Directory) {
    DIRECTORIES.with_borrow_mut(|dirs| {
        dirs.retain(|entry| entry.upgrade().is_some_and(|live| live != *dir));
    });
}

// A sibling folder can share the drive even when its own listing is unchanged.
// Avoid stat calls on GTK to identify native mounts. Only visible panes read space.
pub(crate) fn refresh_local_space() {
    DIRECTORIES.with_borrow(|dirs| {
        for dir in dirs.iter().filter_map(glib::WeakRef::upgrade) {
            if dir.is_local() {
                dir.refresh_space();
            }
        }
    });
}

fn refresh_space_at(file: &gio::File) {
    if file.is_native() {
        return refresh_local_space();
    }
    let mount = crate::places::mount_key(file);
    DIRECTORIES.with_borrow(|dirs| {
        for dir in dirs.iter().filter_map(glib::WeakRef::upgrade) {
            if let Some(current) = dir.file()
                && !current.is_native()
                && crate::places::mount_key(&current) == mount
            {
                dir.refresh_space();
            }
        }
    });
}

fn refresh(folder: &gio::File) {
    refresh_space_at(folder);
    DIRECTORIES.with_borrow(|dirs| {
        for dir in dirs.iter().filter_map(glib::WeakRef::upgrade) {
            if dir.file().is_some_and(|f| f.equal(folder)) {
                dir.refresh_if_unmonitored();
            }
        }
    });
}

struct Editing(gio::File);

impl Editing {
    fn start(folder: &gio::File) -> Self {
        EDITS.with_borrow_mut(|folders| folders.push(folder.clone()));
        Self(folder.clone())
    }
}

impl Drop for Editing {
    fn drop(&mut self) {
        EDITS.with_borrow_mut(|folders| {
            if let Some(i) = folders.iter().position(|f| f.equal(&self.0)) {
                folders.swap_remove(i);
            }
        });
    }
}

pub(crate) fn editing(root: &gio::File) -> bool {
    EDITS.with_borrow(|folders| folders.iter().any(|f| f.equal(root) || f.has_prefix(root)))
}

// A paused, failed or conflicted transfer still needs its source. This
// differs from busy(), which allows disconnecting a stalled share.
pub(crate) fn needs_source(file: &gio::File) -> bool {
    JOBS.with_borrow(|jobs| {
        jobs.iter().any(|job| {
            job.items
                .borrow()
                .iter()
                .any(|item| item.source.equal(file))
        })
    })
}

pub(crate) fn busy(root: &gio::File) -> bool {
    editing(root)
        || JOBS.with_borrow(|jobs| {
            jobs.iter().any(|job| {
                matches!(
                    job.state.get(),
                    State::Waiting | State::Running | State::Pausing | State::Cancelling
                ) && job.items.borrow().iter().any(|item| {
                    [&item.source, &item.target]
                        .iter()
                        .any(|f| f.equal(root) || f.has_prefix(root))
                })
            })
        })
}

pub(crate) fn remote(dir: &Directory) -> bool {
    let access = dir.capabilities();
    access.backend == Backend::Remote && access.allows(Action::Copy)
}

pub(crate) fn writable(dir: &Directory) -> bool {
    let access = dir.capabilities();
    access.backend == Backend::Remote && access.allows(Action::Modify)
}

pub(crate) fn selection(dir: &Directory) -> Option<Vec<gio::File>> {
    let selected = dir.selection_model().selection();
    let (iter, first) = gtk::BitsetIter::init_first(&selected)?;
    std::iter::once(first)
        .chain(iter)
        .map(|pos| {
            if !dir.is_local() && (!dir.may_open(pos) || dir.is_symlink_at(pos)) {
                return None;
            }
            dir.file_at(pos)
        })
        .collect()
}

pub(crate) fn submit(
    window: &gtk::Window,
    sources: Vec<gio::File>,
    destination: gio::File,
    moving: bool,
) -> bool {
    submit_with_owner(window, sources, destination, moving, None)
}

pub(crate) fn submit_with_owner(
    window: &gtk::Window,
    sources: Vec<gio::File>,
    destination: gio::File,
    moving: bool,
    owner: Option<&gdk::ContentProvider>,
) -> bool {
    if !crate::places::backend(&destination)
        .capabilities()
        .allows(Action::Modify)
        || sources.is_empty()
    {
        return false;
    }
    let items: Option<VecDeque<_>> = sources
        .into_iter()
        .map(|source| {
            let name = source.basename()?;
            if !crate::places::backend(&source)
                .capabilities()
                .allows(Action::Copy)
                || !copy::valid_component(&name)
            {
                return None;
            }
            Some(Item {
                source,
                target: destination.child(name),
                moving,
                started: false,
                version: None,
                reviewed_parent: None,
            })
        })
        .collect();
    let Some(items) = items else { return false };
    let job = Job::new(items, Journal::new(), State::Waiting);
    if moving && let Some(owner) = owner {
        job.cut
            .replace(Some((window.clipboard(), owner.downgrade())));
    }
    JOBS.with_borrow_mut(|jobs| jobs.push(job));
    let _ = window.activate_action("win.operations", None);
    schedule();
    true
}

// Keep a transfer queued while the test drives GTK callbacks. A real SMB
// download may finish before the confirmation dialog receives its reply.
#[cfg(test)]
pub(crate) fn with_queued_transfer(source: gio::File, target: gio::File, check: impl FnOnce()) {
    let item = Item {
        source,
        target,
        moving: false,
        started: false,
        version: None,
        reviewed_parent: None,
    };
    let job = Job::new(VecDeque::from([item]), Journal::new(), State::Waiting);
    JOBS.with_borrow_mut(|jobs| jobs.push(job.clone()));
    check();
    JOBS.with_borrow_mut(|jobs| jobs.retain(|other| !Rc::ptr_eq(other, &job)));
}

fn alternate_target(item: &Item) -> gio::File {
    let name = alternate(item.source.basename().unwrap().as_os_str());
    item.target.parent().unwrap().child(name)
}

impl Job {
    fn new(items: VecDeque<Item>, journal: Journal, state: State) -> Rc<Self> {
        Rc::new(Self {
            total: items.len(),
            move_requested: items.front().is_some_and(|i| i.moving),
            cut: RefCell::default(),
            items: RefCell::new(items),
            journal: RefCell::new(journal),
            state: Cell::new(state),
            cancel: RefCell::default(),
            skipped: Cell::new(0),
            retained: Cell::new(0),
            streamed: Cell::new(0),
            message: RefCell::default(),
            conflict: RefCell::default(),
            policy: Cell::default(),
            labels: RefCell::default(),
        })
    }

    fn finish_cut(&self) {
        if let Some((clipboard, owner)) = self.cut.take()
            && self.skipped.get() == 0
            && self.retained.get() == 0
            && let Some(owner) = owner.upgrade()
            && clipboard.content().as_ref() == Some(&owner)
        {
            let _ = clipboard.set_content(gdk::ContentProvider::NONE);
        }
    }

    fn status(&self, progress: &str) -> String {
        let items = self.items.borrow();
        let count = self.total - items.len();
        let mut text = format!(
            "Network · {count}/{} processed · {} skipped",
            self.total,
            self.skipped.get()
        );
        if self.streamed.get() > 0 {
            text.push_str(&format!(
                " · {} streamed",
                glib::format_size(self.streamed.get())
            ));
        }
        if self.retained.get() > 0 {
            text.push_str(&format!(
                "\n{} copied, original retained. Compare both locations before removing anything.",
                self.retained.get()
            ));
        }
        if let Some(item) = items.front() {
            text.push_str(&format!("\n{}\n→ {}", item.source.uri(), item.target.uri()));
        }
        text.push('\n');
        if self.state.get() == State::Running {
            text.push_str(progress);
        }
        let saved = if matches!(self.state.get(), State::Paused | State::Failed) {
            self.journal.borrow().offset()
        } else {
            0
        };
        let upload = matches!(self.state.get(), State::Paused | State::Failed)
            && self.journal.borrow().upload().is_some();
        if saved > 0 {
            if upload {
                text.push_str(&format!("{saved} bytes sent before interruption. "));
            } else {
                text.push_str(&format!("{saved} bytes saved. "));
            }
        }
        text.push_str(match self.state.get() {
            State::Waiting => "Queued",
            State::Running => "\nSupported single-file transfers can resume after verification.",
            State::Pausing => "Pausing…",
            State::Cancelling => "Cancelling…",
            State::Paused | State::Failed if upload => {
                "Resume verifies the server copy. Restart Upload leaves the partial file on the server."
            }
            State::Paused | State::Failed if saved > 0 => {
                "Recovery checks the source and saved data first."
            }
            State::Paused => "Paused. Resume restarts this item from the beginning.",
            State::Failed => "Retry checks the source before restarting this item.",
            State::Conflict => "Choose how to resolve the conflict.",
            State::Cancelled => "Cancelled",
            State::Finished => "Finished",
        });
        if !self.message.borrow().is_empty() {
            text.push('\n');
            text.push_str(&self.message.borrow());
        }
        if let Some(review) = self.conflict.borrow().as_ref() {
            text.push('\n');
            text.push_str(&review.description);
        }
        text
    }

    fn row(self: &Rc<Self>) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let label = gtk::Label::builder()
            .label(self.status("Transferring…"))
            .xalign(0.)
            .max_width_chars(38)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .build();
        self.labels.borrow_mut().push(label.downgrade());
        row.append(&label);
        // A conflict can present five choices. Give each action its own
        // keyboard stop without forcing the popover to fit a single long row.
        let buttons = gtk::Grid::builder()
            .row_spacing(4)
            .column_spacing(4)
            .column_homogeneous(true)
            .build();
        let position = Cell::new(0);
        let append = |button: &gtk::Button| {
            let i = position.get();
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_wrap(true);
                label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            }
            buttons.attach(button, i % 2, i / 2, 1, 1);
            position.set(i + 1);
        };
        let add = |title: &str, act: fn(&Job)| {
            let button = gtk::Button::with_label(title);
            let job = self.clone();
            button.connect_clicked(move |_| {
                act(&job);
                schedule();
            });
            append(&button);
        };
        match self.state.get() {
            State::Waiting => add("Cancel", Self::discard),
            State::Running => {
                add("Pause", |j| {
                    j.state.set(State::Pausing);
                    j.cancel.borrow().cancel();
                });
                add("Cancel", |j| {
                    j.state.set(State::Cancelling);
                    j.cancel.borrow().cancel();
                });
            }
            State::Conflict | State::Failed | State::Paused => {
                if self.state.get() == State::Conflict {
                    let review = gtk::Button::with_label("Review…");
                    let job = self.clone();
                    review.connect_clicked(move |button| {
                        let Some(window) = button.root().and_downcast::<gtk::Window>() else {
                            return;
                        };
                        let Some(conflict) = job.conflict.borrow().clone() else {
                            return;
                        };
                        let job = job.clone();
                        glib::spawn_future_local(async move {
                            let (choice, policy) =
                                conflict.ask(&window, gio::Cancellable::new()).await;
                            // Another window may have already handled this collision.
                            if job.state.get() == State::Conflict
                                && job
                                    .conflict
                                    .borrow()
                                    .as_ref()
                                    .is_some_and(|c| Rc::ptr_eq(c, &conflict))
                            {
                                if policy.is_some() {
                                    job.policy.set(policy);
                                }
                                job.resolve(choice);
                                schedule();
                            }
                        });
                    });
                    append(&review);
                    if self
                        .items
                        .borrow()
                        .front()
                        .is_some_and(|i| i.version.is_some())
                    {
                        add("Keep Both", |j| j.resolve(Choice::KeepBoth));
                    }
                } else {
                    add(
                        if self.state.get() == State::Paused {
                            "Resume"
                        } else {
                            "Retry"
                        },
                        |j| j.state.set(State::Waiting),
                    );
                }
                if self.journal.borrow().upload().is_some() {
                    add("Restart Upload", Self::restart_upload);
                }
                add("Skip", |j| j.resolve(Choice::Skip));
                if self.state.get() == State::Conflict {
                    add("Cancel", Self::discard);
                } else {
                    add("Discard", Self::discard);
                }
            }
            State::Finished | State::Cancelled => add("Dismiss", Self::discard),
            _ => (),
        }
        row.append(&buttons);
        row
    }

    fn resolve(&self, choice: Choice) {
        if matches!(choice, Choice::Rename(_) | Choice::KeepBoth)
            && self
                .items
                .borrow()
                .front()
                .is_none_or(|i| i.version.is_none())
        {
            return;
        }
        self.conflict.take();
        match choice {
            Choice::Skip => {
                self.skipped.set(self.skipped.get() + 1);
                self.items.borrow_mut().pop_front();
                self.forget();
            }
            Choice::Cancel => return self.discard(),
            other => {
                let mut items = self.items.borrow_mut();
                let item = items.front_mut().unwrap();
                item.target = match other {
                    Choice::Rename(name) => item.target.parent().unwrap().child(name),
                    _ => alternate_target(item),
                };
            }
        }
        self.state.set(State::Waiting);
    }

    fn restart_upload(&self) {
        // Keep the original source identity and the no-overwrite check.
        // A fresh journal selects a new private server-side name.
        self.forget();
        self.state.set(State::Waiting);
    }

    fn forget(&self) {
        let record = self.journal.replace(Journal::new());
        drop(gio::spawn_blocking(move || record.discard()));
    }

    fn discard(&self) {
        self.conflict.take();
        self.forget();
        JOBS.with_borrow_mut(|jobs| jobs.retain(|job| !std::ptr::eq(job.as_ref(), self)));
    }
}

fn schedule() {
    let next = JOBS.with_borrow(|jobs| {
        if jobs.iter().any(|j| {
            matches!(
                j.state.get(),
                State::Running | State::Pausing | State::Cancelling
            )
        }) {
            return None;
        }
        jobs.iter()
            .find(|j| j.state.get() == State::Waiting)
            .cloned()
    });
    if let Some(job) = next {
        job.state.set(State::Running);
        job.cancel.replace(gio::Cancellable::new());
        job.message.take();
        glib::spawn_future_local(run(job));
    }
    redraw();
}

async fn run(job: Rc<Job>) {
    let _hold = gio::Application::default().map(|app| app.hold());
    let cancel = job.cancel.borrow().clone();
    // All items in a submission share a destination. Refresh it once on
    // completion or interruption, including a stop at a name conflict.
    let target = job.items.borrow().front().map(|item| item.target.clone());
    let mut destination = None;
    let mut moved_from = None;
    let mut buffer = Vec::new();
    let mut last = Instant::now();
    loop {
        if job.items.borrow().is_empty() {
            job.items.take();
            job.state.set(State::Finished);
            job.finish_cut();
            break;
        }
        let mut item = job.items.borrow().front().unwrap().clone();
        let worker_cancel = cancel.clone();
        let record = job.journal.borrow().clone();
        let (mut send, mut recv) = mpsc::channel(0);
        let mut streamed = job.streamed.get();
        let worker = gio::spawn_blocking(move || {
            let result = copy::transfer(
                &mut item,
                Some(&record),
                &mut buffer,
                &worker_cancel,
                &mut |n, total, delta| {
                    streamed = streamed.saturating_add(delta as u64);
                    if last.elapsed() >= Duration::from_millis(100) {
                        let _ = send.try_send((n, total, streamed));
                        last = Instant::now();
                    }
                },
            );
            if matches!(result, Ok(Outcome::Done | Outcome::Retained)) {
                record.discard();
            }
            (item, result, buffer, last, streamed)
        });
        while let Some((n, total, streamed)) = recv.next().await {
            job.streamed.set(streamed);
            if job.labels.borrow().is_empty() {
                continue;
            }
            let text = if total < 0 {
                job.status(&format!("Current file · {n} bytes"))
            } else {
                job.status(&format!("Current file · {n} / {total} bytes"))
            };
            job.labels.borrow_mut().retain(|l| {
                if let Some(label) = l.upgrade() {
                    label.set_label(&text);
                    true
                } else {
                    false
                }
            });
        }
        let Ok((item, result, returned, updated, streamed)) = worker.await else {
            job.state.set(State::Failed);
            job.message.replace("Network worker failed.".into());
            break;
        };
        job.streamed.set(streamed);
        buffer = returned;
        last = updated;
        if matches!(result, Ok(Outcome::Done | Outcome::Retained)) {
            if matches!(result, Ok(Outcome::Retained)) || (job.move_requested && !item.moving) {
                job.retained.set(job.retained.get() + 1);
            }
            if item.moving
                && matches!(result, Ok(Outcome::Done))
                && let Some(parent) = item.source.parent()
                && moved_from.as_ref().is_none_or(|prev| !parent.equal(prev))
                && let Some(prev) = moved_from.replace(parent)
            {
                refresh(&prev);
            }
            job.items.borrow_mut().pop_front();
            if destination.is_none() {
                destination = item.target.parent();
            }
            if job.items.borrow().is_empty() || !cancel.is_cancelled() {
                continue;
            }
        } else {
            *job.items.borrow_mut().front_mut().unwrap() = item;
        }
        if job.state.get() == State::Cancelling {
            job.forget();
            job.state.set(State::Cancelled);
            job.message.replace(match result {
                Err(e) if e.kind::<gio::IOErrorEnum>() != Some(gio::IOErrorEnum::Cancelled) => {
                    copy::diagnostic(&e)
                }
                _ => "Completed items were kept.".into(),
            });
            job.skipped
                .set(job.skipped.get() + job.items.borrow().len());
            job.items.take();
        } else if job.state.get() == State::Pausing {
            job.state.set(State::Paused);
            if let Err(e) = result {
                job.message.replace(copy::diagnostic(&e));
            }
        } else {
            match result {
                Ok(Outcome::Conflict(conflict)) => {
                    // Never keep generating alternatives for a colliding
                    // alternate name. Bring that case back for review.
                    let original = job
                        .items
                        .borrow()
                        .front()
                        .is_some_and(|i| i.source.basename() == i.target.basename());
                    if original && let Some(choice) = conflict.automatic(job.policy.get()) {
                        job.resolve(choice);
                        job.state.set(State::Running);
                        continue;
                    }
                    job.state.set(State::Conflict);
                    job.conflict.replace(Some(Rc::new(conflict)));
                }
                Err(e) => {
                    job.state.set(State::Failed);
                    job.message.replace(copy::diagnostic(&e));
                }
                _ => job.state.set(State::Finished),
            }
        }
        break;
    }
    // An interrupted first item may have written partial data even though
    // there is no published destination to reveal in the listing yet.
    if destination.is_none()
        && let Some(target) = target
    {
        refresh_space_at(&target);
    }
    for folder in destination.iter().chain(moved_from.iter()) {
        refresh(folder);
    }
    match job.state.get() {
        State::Failed | State::Conflict => crate::notifications::network(true),
        State::Finished => {
            crate::notifications::network(job.skipped.get() > 0 || job.retained.get() > 0)
        }
        _ => {}
    }
    schedule();
}

fn redraw() {
    PANELS.with_borrow_mut(|panels| {
        panels.retain(|weak| {
            let Some(panel) = weak.upgrade() else {
                return false;
            };
            while let Some(row) = panel.first_child() {
                panel.remove(&row);
            }
            if panel.is_mapped() {
                JOBS.with_borrow(|jobs| {
                    // Keep active transfers and decisions ahead of old receipts.
                    let mut ordered: Vec<_> = jobs.iter().collect();
                    ordered.sort_by_key(|job| match job.state.get() {
                        State::Running | State::Pausing | State::Cancelling => 0,
                        State::Paused | State::Conflict | State::Failed => 1,
                        State::Waiting => 2,
                        State::Finished | State::Cancelled => 3,
                    });
                    for job in ordered {
                        job.labels.borrow_mut().retain(|l| l.upgrade().is_some());
                        panel.append(&job.row());
                    }
                });
            }
            true
        })
    });
}

pub(crate) fn panel() -> gtk::Box {
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 10);
    PANELS.with_borrow_mut(|panels| panels.push(panel.downgrade()));
    panel.connect_map(|_| {
        redraw();
        if !RESTORED.replace(true) {
            glib::spawn_future_local(async {
                if let Ok(saved) = gio::spawn_blocking(journal::load).await {
                    JOBS.with_borrow_mut(|jobs| {
                        for (record, item) in saved {
                            if !jobs.iter().any(|j| j.journal.borrow().path == record.path) {
                                jobs.push(Job::new(VecDeque::from([item]), record, State::Paused));
                            }
                        }
                    });
                    redraw();
                }
            });
        }
    });
    panel
}

// Keep only weak identities across a disconnect confirmation. A tab can
// close while another one opens, leaving the same count but different users.
pub(crate) fn panes_on(root: &gio::File) -> Vec<glib::WeakRef<Directory>> {
    DIRECTORIES.with_borrow(|dirs| {
        dirs.iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|d| {
                d.file()
                    .is_some_and(|f| f.equal(root) || f.has_prefix(root))
            })
            .map(|dir| dir.downgrade())
            .collect()
    })
}

#[cfg(test)]
pub(crate) mod tests;

pub(crate) fn bind(directory: &Directory, group: &gio::SimpleActionGroup) {
    let update = glib::clone!(
        #[weak]
        group,
        move |dir: &Directory| {
            let access = dir.capabilities();
            for name in group.list_actions() {
                if let Some(action) = group
                    .lookup_action(&name)
                    .and_downcast::<gio::SimpleAction>()
                {
                    action.set_enabled(access.allows(if name == "copy" {
                        Action::Copy
                    } else {
                        Action::Modify
                    }));
                }
            }
        }
    );
    directory.watch_folder(update.clone());
    directory.connect_read_only_notify(update.clone());
    directory.connect_status_notify(update);
}
