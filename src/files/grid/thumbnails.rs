use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
};

use gtk::{gdk, gio, glib, prelude::*};

const WORKERS: usize = 2;
const CACHE_LIMIT: usize = 96;
const QUEUE_LIMIT: usize = 256;

struct Request {
    info: gio::FileInfo,
    file: gio::File,
    icon: glib::WeakRef<gtk::Image>,
    cancel: gio::Cancellable,
}

// All windows share the GTK main thread and its two decoder slots. A cached
// texture is at most 128 × 128 × 4 bytes. Directory replaces the FileInfo on
// a monitor edit, even when the same filename is immediately reused.
#[derive(Default)]
struct Pool {
    cache: RefCell<VecDeque<(gio::FileInfo, gdk::Texture)>>,
    queue: RefCell<VecDeque<Request>>,
    active: Cell<usize>,
}

thread_local! { static POOL: Pool = Pool::default(); }

pub(super) fn request(
    info: gio::FileInfo,
    file: gio::File,
    icon: &gtk::Image,
) -> Option<gio::Cancellable> {
    POOL.with(|pool| {
        if let Some((_, texture)) = pool.cache.borrow().iter().find(|(key, _)| *key == info) {
            icon.set_paintable(Some(texture));
            return None;
        }
        let mut queue = pool.queue.borrow_mut();
        queue.retain(|work| !work.cancel.is_cancelled());
        if queue.len() >= QUEUE_LIMIT {
            return None;
        }
        let cancel = gio::Cancellable::new();
        queue.push_back(Request {
            info,
            file,
            icon: icon.downgrade(),
            cancel: cancel.clone(),
        });
        drop(queue);
        pool.dispatch();
        Some(cancel)
    })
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
    }
}
