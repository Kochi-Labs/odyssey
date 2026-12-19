use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};

use gtk::{gdk, gio, glib, prelude::*};

const WORKERS: usize = 2;
const CACHE_LIMIT: usize = 96;
const QUEUE_LIMIT: usize = 256;

pub(super) enum Handle {
    Cached,
    Requested(gio::Cancellable),
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Self::Requested(cancel) = self {
            cancel.cancel();
        }
    }
}

struct Request {
    info: gio::FileInfo,
    file: gio::File,
    icon: glib::WeakRef<gtk::Image>,
    cancel: gio::Cancellable,
}

struct WaitingGrid {
    tiles: Weak<super::Tiles>,
    grid: glib::WeakRef<gtk::GridView>,
}

// All windows share the GTK main thread and its two decoder slots. A cached
// texture is at most 128 × 128 × 4 bytes. Directory replaces the FileInfo on
// a monitor edit, even when the same filename is immediately reused.
#[derive(Default)]
struct Pool {
    cache: RefCell<VecDeque<(gio::FileInfo, gdk::Texture)>>,
    queue: RefCell<VecDeque<Request>>,
    active: Cell<usize>,
    waiting: RefCell<Vec<WaitingGrid>>,
}

thread_local! { static POOL: Pool = Pool::default(); }

pub(super) fn request(info: &gio::FileInfo, file: &gio::File, icon: &gtk::Image) -> Option<Handle> {
    POOL.with(|pool| {
        if let Some((_, texture)) = pool.cache.borrow().iter().find(|(key, _)| key == info) {
            icon.set_paintable(Some(texture));
            return Some(Handle::Cached);
        }
        let mut queue = pool.queue.borrow_mut();
        if queue.len() >= QUEUE_LIMIT {
            queue.retain(|work| !work.cancel.is_cancelled());
        }
        if queue.len() >= QUEUE_LIMIT {
            return None;
        }
        let cancel = gio::Cancellable::new();
        queue.push_back(Request {
            info: info.clone(),
            file: file.clone(),
            icon: icon.downgrade(),
            cancel: cancel.clone(),
        });
        drop(queue);
        pool.dispatch();
        Some(Handle::Requested(cancel))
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
    fn dispatch(&self) {
        while self.active.get() < WORKERS {
            let Some(work) = self.queue.borrow_mut().pop_front() else {
                break;
            };
            if work.cancel.is_cancelled() {
                continue;
            }
            self.active.set(self.active.get() + 1);
            glib::spawn_future_local(async move {
                let cancel = work.cancel.clone();
                let cacheable = work.file.is_native();
                let result = gio::spawn_blocking(move || {
                    if cacheable {
                        let path = work.file.path().ok_or(std::io::ErrorKind::InvalidInput)?;
                        crate::inspect::thumbnail(&path, &cancel)
                    } else {
                        crate::inspect::remote_thumbnail(&work.file, &cancel)
                    }
                })
                .await;
                POOL.with(|pool| {
                    pool.active.set(pool.active.get() - 1);
                    if !work.cancel.is_cancelled()
                        && let Some(icon) = work.icon.upgrade()
                        && let Ok(Ok(texture)) = result
                    {
                        icon.set_paintable(Some(&texture));
                        // Keep remote content only in its visible tile.
                        if cacheable {
                            let mut cache = pool.cache.borrow_mut();
                            if cache.len() == CACHE_LIMIT {
                                cache.pop_front();
                            }
                            cache.push_back((work.info, texture));
                        }
                    }
                    pool.dispatch();
                });
            });
        }
        if self.queue.borrow().len() <= QUEUE_LIMIT / 2 {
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
                    .map(|_| request(&info, &file, &icon).unwrap())
                    .collect();
                for _ in 0..2 {
                    assert!(request(&info, &file, &icon).is_none());
                    when_available(&tiles, &grid);
                }
                assert_eq!(pool.waiting.borrow().len(), 1);
                pool.dispatch();
                assert!(!tiles.dirty.get());

                drop(queued);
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
