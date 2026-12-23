use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    io,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use gtk::{gdk, gio, glib, prelude::*};

const WORKERS: usize = 2;
const CACHE_LIMIT: usize = 96;
const QUEUE_LIMIT: usize = 256;

pub(crate) enum Handle {
    Cached,
    Requested(Rc<Ticket>),
}

// A tile can be recycled while another tile still needs the same decode.
// Only the last departing subscriber cancels the worker's GIO request.
pub(crate) struct Ticket {
    icon: glib::WeakRef<gtk::Image>,
    cancelled: Cell<bool>,
    request: Weak<Request>,
}

impl Ticket {
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Self::Requested(ticket) = self {
            ticket.cancelled.set(true);
            if let Some(work) = ticket.request.upgrade() {
                let mut tickets = work.tickets.borrow_mut();
                if let Some(index) = tickets.iter().position(|t| Rc::ptr_eq(t, ticket)) {
                    tickets.swap_remove(index);
                    work.unregister(1, tickets.is_empty());
                    if tickets.is_empty() {
                        work.cancel.cancel();
                    }
                }
            }
        }
    }
}

struct Request {
    epoch: u64,
    kind: Option<crate::inspect::ThumbnailKind>,
    queued: Instant,
    info: gio::FileInfo,
    file: gio::File,
    cancel: gio::Cancellable,
    tickets: RefCell<Vec<Rc<Ticket>>>,
    registry: Rc<Registry>,
}

impl Request {
    fn subscribe(self: &Rc<Self>, icon: &gtk::Image) -> Handle {
        let ticket = Rc::new(Ticket {
            icon: icon.downgrade(),
            cancelled: Cell::new(false),
            request: Rc::downgrade(self),
        });
        self.registry.pending.set(self.registry.pending.get() + 1);
        self.tickets.borrow_mut().push(ticket.clone());
        Handle::Requested(ticket)
    }

    fn unregister(&self, count: usize, last: bool) {
        let pending = &self.registry.pending;
        pending.set(pending.get() - count);
        if last && self.file.is_native() {
            self.registry.local.borrow_mut().remove(&self.info);
        }
    }
}

struct WaitingGrid {
    tiles: Weak<super::Tiles>,
    grid: glib::WeakRef<gtk::GridView>,
}

// A local FileInfo identifies one revision. Both successful decodes and
// deterministic rejections expire on eviction, refresh or monitor replacement.
// 96 RGBA textures of at most 128 × 128 pixels hold at most 6 MiB of pixels.
#[derive(Default)]
struct Cache(VecDeque<(gio::FileInfo, Option<gdk::Texture>)>);

impl Cache {
    fn get(&mut self, info: &gio::FileInfo) -> Option<Option<gdk::Texture>> {
        let index = self.0.iter().rposition(|(key, _)| key == info)?;
        if index + 1 != self.0.len() {
            let hit = self.0.remove(index).unwrap();
            self.0.push_back(hit);
        }
        Some(self.0.back().unwrap().1.clone())
    }

    fn remember(&mut self, info: &gio::FileInfo, result: &io::Result<gdk::Texture>) {
        let texture = match result {
            Ok(texture) => Some(texture.clone()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData
                        | io::ErrorKind::Unsupported
                        | io::ErrorKind::FileTooLarge
                ) =>
            {
                None
            }
            Err(_) => return,
        };
        if self.0.len() == CACHE_LIMIT {
            self.0.pop_front();
        }
        self.0.push_back((info.clone(), texture));
    }
}

// All windows share two decoder slots. Bound the number of live subscribers
// as well as queued jobs, even if every tile asks for the same file.
#[derive(Default)]
struct Registry {
    local: RefCell<HashMap<gio::FileInfo, Weak<Request>>>,
    pending: Cell<usize>,
}

#[derive(Default)]
struct Pool {
    cache: RefCell<Cache>,
    registry: Rc<Registry>,
    queue: RefCell<VecDeque<Rc<Request>>>,
    active: Cell<usize>,
    rendering: Cell<bool>,
    wake_pending: Cell<bool>,
    waiting: RefCell<Vec<WaitingGrid>>,
}

thread_local! { static POOL: Pool = Pool::default(); }

pub(crate) fn request(
    info: &gio::FileInfo,
    file: &gio::File,
    icon: &gtk::Image,
    kind: Option<crate::inspect::ThumbnailKind>,
) -> Option<Handle> {
    POOL.with(|pool| {
        let local = file.is_native();
        if local {
            let cached = pool.cache.borrow_mut().get(info);
            if let Some(texture) = cached {
                if let Some(texture) = texture {
                    icon.set_paintable(Some(&texture));
                }
                return Some(Handle::Cached);
            }
        }
        if pool.registry.pending.get() >= QUEUE_LIMIT {
            return None;
        }
        if local
            && let Some(work) = pool
                .registry
                .local
                .borrow()
                .get(info)
                .and_then(Weak::upgrade)
        {
            return Some(work.subscribe(icon));
        }
        let work = Rc::new(Request {
            epoch: crate::inspect::thumbnail_epoch(),
            kind,
            queued: Instant::now(),
            info: info.clone(),
            file: file.clone(),
            cancel: gio::Cancellable::new(),
            tickets: RefCell::default(),
            registry: pool.registry.clone(),
        });
        if local {
            pool.registry
                .local
                .borrow_mut()
                .insert(info.clone(), Rc::downgrade(&work));
        }
        let handle = work.subscribe(icon);
        let mut queue = pool.queue.borrow_mut();
        if queue.len() >= QUEUE_LIMIT {
            queue.retain(|work| !work.cancel.is_cancelled());
        }
        queue.push_back(work);
        drop(queue);
        pool.dispatch();
        Some(handle)
    })
}

// A large viewport or several windows may fill the shared queue. Wake each
// affected grid once when a batch drains, even if every image failed to load.
pub(super) fn when_available(tiles: &Rc<super::Tiles>, grid: &gtk::GridView) {
    POOL.with(|pool| {
        let mut waiting = pool.waiting.borrow_mut();
        let tiles = Rc::downgrade(tiles);
        if !waiting.iter().any(|other| other.tiles.ptr_eq(&tiles)) {
            waiting.push(WaitingGrid {
                tiles,
                grid: grid.downgrade(),
            });
        }
    });
}

impl Pool {
    fn finish(&self, work: &Request, result: Option<io::Result<gdk::Texture>>) {
        // A cancelled job already unregistered when its last subscriber left.
        // The same FileInfo may now belong to a new request.
        if work.cancel.is_cancelled() {
            return;
        }
        // Release the borrow before setting paintables. GTK notifications
        // can immediately unbind another tile from this same group.
        let tickets = work.tickets.take();
        work.unregister(tickets.len(), true);
        if work.file.is_native()
            && let Some(result) = &result
        {
            self.cache.borrow_mut().remember(&work.info, result);
        }
        if let Some(Ok(texture)) = result {
            for ticket in tickets {
                if !ticket.is_cancelled()
                    && let Some(icon) = ticket.icon.upgrade()
                {
                    icon.set_paintable(Some(&texture));
                }
            }
        }
    }

    fn next(&self) -> Option<Rc<Request>> {
        let mut queue = self.queue.borrow_mut();
        let mut word = None;
        let mut delay = None;
        let now = Instant::now();
        for (index, work) in queue.iter().enumerate() {
            if work.cancel.is_cancelled() || work.kind.is_none() {
                return queue.remove(index);
            }
            if self.rendering.get() {
                continue;
            }
            // Let the viewport settle before launching a helper. One timer
            // covers the batch and leaves both image workers available.
            if let Some(remaining) =
                Duration::from_millis(90).checked_sub(now.duration_since(work.queued))
            {
                delay.get_or_insert(remaining);
                continue;
            }
            // A Writer startup is expensive. Prefer ready pages and posters.
            if matches!(work.kind, Some(crate::inspect::ThumbnailKind::Word(_))) {
                word.get_or_insert(index);
            } else {
                return queue.remove(index);
            }
        }
        if let Some(index) = word {
            return queue.remove(index);
        }
        if let Some(delay) = delay
            && !self.wake_pending.replace(true)
        {
            glib::timeout_add_local_once(delay + Duration::from_millis(1), || {
                POOL.with(|pool| {
                    pool.wake_pending.set(false);
                    pool.dispatch();
                })
            });
        }
        None
    }

    fn dispatch(&self) {
        while self.active.get() < WORKERS {
            let Some(work) = self.next() else {
                break;
            };
            if work.cancel.is_cancelled() {
                continue;
            }
            self.active.set(self.active.get() + 1);
            let kind = work.kind;
            if kind.is_some() {
                self.rendering.set(true);
            }
            glib::spawn_future_local(async move {
                let result = crate::inspect::thumbnail(
                    work.file.clone(),
                    kind,
                    work.cancel.clone(),
                    work.epoch,
                )
                .await;
                POOL.with(|pool| {
                    if kind.is_some() {
                        pool.rendering.set(false);
                    }
                    pool.active.set(pool.active.get() - 1);
                    pool.finish(&work, Some(result));
                    pool.dispatch();
                });
            });
        }
        if self.registry.pending.get() <= QUEUE_LIMIT / 2 {
            for WaitingGrid { tiles, grid } in self.waiting.borrow_mut().drain(..) {
                if let (Some(tiles), Some(grid)) = (tiles.upgrade(), grid.upgrade()) {
                    tiles.dirty.set(true);
                    grid.queue_draw();
                }
            }
        }
    }
}

#[test]
fn document_queue_keeps_images_moving_and_prioritizes_fast_previews() {
    use crate::inspect::ThumbnailKind::{Pdf, Word};
    let pool = Pool::default();
    for kind in [Some(Word("/input.doc")), Some(Pdf), None] {
        pool.queue.borrow_mut().push_back(Rc::new(Request {
            epoch: crate::inspect::thumbnail_epoch(),
            kind,
            queued: Instant::now() - Duration::from_secs(1),
            info: gio::FileInfo::new(),
            file: gio::File::for_path("unused"),
            cancel: gio::Cancellable::new(),
            tickets: RefCell::default(),
            registry: pool.registry.clone(),
        }));
    }
    pool.rendering.set(true);
    assert!(pool.next().unwrap().kind.is_none());
    assert!(pool.next().is_none());
    pool.rendering.set(false);
    assert!(matches!(pool.next().unwrap().kind, Some(Pdf)));
    assert!(matches!(pool.next().unwrap().kind, Some(Word(_))));
}

#[test]
fn rejection_cache_promotes_hits_and_skips_transient_failures() {
    let mut cache = Cache::default();
    let infos: Vec<_> = (0..=CACHE_LIMIT).map(|_| gio::FileInfo::new()).collect();
    for info in &infos[..CACHE_LIMIT] {
        cache.remember(info, &Err(io::ErrorKind::InvalidData.into()));
    }
    assert!(matches!(cache.get(&infos[0]), Some(None)));
    cache.remember(
        &infos[CACHE_LIMIT],
        &Err(io::ErrorKind::FileTooLarge.into()),
    );
    assert!(matches!(cache.get(&infos[0]), Some(None)));
    assert!(matches!(cache.get(&infos[CACHE_LIMIT]), Some(None)));
    assert!(cache.get(&infos[1]).is_none());
    for kind in [
        io::ErrorKind::Interrupted,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::Other,
    ] {
        cache.remember(&infos[1], &Err(kind.into()));
        assert!(cache.get(&infos[1]).is_none());
    }
    cache.remember(&infos[1], &Err(io::ErrorKind::Unsupported.into()));
    assert!(matches!(cache.get(&infos[1]), Some(None)));
    assert_eq!(cache.0.len(), CACHE_LIMIT);
}

#[test]
#[ignore = "requires GTK and a private session bus"]
fn local_decode_subscriptions_cancel_independently() {
    crate::tests::in_private_trash_session(
        "files::grid::thumbnails::local_decode_subscriptions_cancel_independently",
        |home| {
            use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
            gtk::init().unwrap();
            let path = home.join("local.png");
            let pixels = Pixbuf::new(Colorspace::Rgb, false, 8, 11, 11).unwrap();
            pixels.fill(0x00ff00ff);
            std::fs::write(&path, pixels.save_to_bufferv("png", &[]).unwrap()).unwrap();
            let file = gio::File::for_path(&path);
            let info = gio::FileInfo::new();
            let recycled = gtk::Image::new();
            let visible = gtk::Image::new();
            let first = request(&info, &file, &recycled, None).unwrap();
            let _second = request(&info, &file, &visible, None).unwrap();
            POOL.with(|pool| assert_eq!(pool.active.get(), 1));
            drop(first);
            crate::tests::wait_for(|| POOL.with(|pool| pool.active.get() == 0));
            assert!(recycled.paintable().is_none());
            assert!(visible.paintable().is_some());
            assert!(matches!(
                request(&info, &file, &recycled, None),
                Some(Handle::Cached)
            ));
            assert_eq!(visible.paintable(), recycled.paintable());

            // Keep remote content on each visible tile only. Simulate the
            // backend response without connecting to a server.
            POOL.with(|pool| {
                pool.active.set(WORKERS);
                let remote = gio::File::for_uri("sftp://example.invalid/remote.png");
                let remote_info = gio::FileInfo::new();
                let icon = gtk::Image::new();
                let _one = request(&remote_info, &remote, &icon, None).unwrap();
                let _two = request(&remote_info, &remote, &gtk::Image::new(), None).unwrap();
                assert_eq!(pool.queue.borrow().len(), 2);
                let work = pool.queue.borrow_mut().pop_front().unwrap();
                let texture = visible.paintable().and_downcast::<gdk::Texture>().unwrap();
                pool.finish(&work, Some(Ok(texture)));
                assert_eq!(icon.paintable(), visible.paintable());
                assert!(pool.cache.borrow_mut().get(&remote_info).is_none());
                drop(_two);
                pool.active.set(0);
                pool.dispatch();
                assert_eq!(pool.active.get(), 0);
            });

            // The same path with a fresh revision must miss the positive cache.
            std::fs::write(path, b"invalid image").unwrap();
            let changed = gio::FileInfo::new();
            let icon = gtk::Image::new();
            let _bad = request(&changed, &file, &icon, None).unwrap();
            crate::tests::wait_for(|| POOL.with(|pool| pool.active.get() == 0));
            assert!(matches!(
                request(&changed, &file, &icon, None),
                Some(Handle::Cached)
            ));
            assert!(icon.paintable().is_none());
        },
    );
}

#[test]
#[ignore = "requires GTK and a private session bus"]
fn cancelled_queue_wakes_waiting_grid_once() {
    crate::tests::in_private_trash_session(
        "files::grid::thumbnails::cancelled_queue_wakes_waiting_grid_once",
        |home| {
            gtk::init().unwrap();
            let grid = gtk::GridView::builder().build();
            let tiles = Rc::new(super::Tiles::default());
            let icon = gtk::Image::new();
            let info = gio::FileInfo::new();
            let file = gio::File::for_path(home.join("unused.png"));
            POOL.with(|pool| {
                // Occupy both slots without launching decoders or reading files.
                pool.active.set(WORKERS);
                let queued: Vec<_> = (0..QUEUE_LIMIT)
                    .map(|_| request(&info, &file, &icon, None).unwrap())
                    .collect();
                assert_eq!(pool.queue.borrow().len(), 1);
                assert_eq!(pool.registry.pending.get(), QUEUE_LIMIT);
                for _ in 0..2 {
                    assert!(request(&info, &file, &icon, None).is_none());
                    when_available(&tiles, &grid);
                }
                assert_eq!(pool.waiting.borrow().len(), 1);
                pool.dispatch();
                assert!(!tiles.dirty.get());

                drop(queued);
                assert_eq!(pool.registry.pending.get(), 0);
                assert!(pool.registry.local.borrow().is_empty());
                pool.active.set(0);
                pool.dispatch();
                assert!(pool.queue.borrow().is_empty());
                assert_eq!(pool.active.get(), 0);
                assert!(tiles.dirty.replace(false));
                pool.dispatch();
                assert!(!tiles.dirty.get());
            });
        },
    );
}
