//! Share small first-page and poster images between Gallery and the grid.
//! Full-size rendering and page or time navigation remain explicit.
mod audio;
#[cfg(test)]
mod benchmark;
mod playback;
mod renderer;
#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "content-index"))]
pub(crate) use tests::benchmark_player;

use super::{disk, image_view, thumbnail_cache};
use crate::i18n::tr;
use gtk::{gdk, gio, glib, prelude::*};
use renderer::{RenderError, Rendered, Request, Source};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    io::{self, ErrorKind},
    rc::Rc,
    sync::{Arc, LazyLock},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Pdf,
    Video,
    Word(&'static str),
}

impl Kind {
    pub(crate) fn from_mime(mime: &str) -> Option<Self> {
        match mime {
            "application/pdf" => Some(Self::Pdf),
            "application/msword" => Some(Self::Word("/input.doc")),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
                Some(Self::Word("/input.docx"))
            }
            "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
                Some(Self::Word("/input.pptx"))
            }
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
                Some(Self::Word("/input.xlsx"))
            }
            _ if mime.starts_with("video/") => Some(Self::Video),
            _ => None,
        }
    }
}

fn texture(frame: renderer::Frame) -> gdk::Texture {
    gdk::MemoryTexture::new(
        frame.width as i32,
        frame.height as i32,
        gdk::MemoryFormat::R8g8b8,
        &glib::Bytes::from_owned(frame.pixels),
        frame.width as usize * 3,
    )
    .upcast()
}

// The cache belongs to the UI thread. Only cache misses wait for the one
// automatic renderer, without occupying a GIO worker or delaying cache hits.
type Key = (Kind, u64, u64, u64, i64, i64, i64, i64);
thread_local! {
    static RECENT: RefCell<VecDeque<(Key,gdk::Texture)>> = const {RefCell::new(VecDeque::new())};
}
static RENDER: LazyLock<futures_util::lock::Mutex<()>> = LazyLock::new(Default::default);

pub(super) async fn thumbnail(
    path: std::path::PathBuf,
    kind: Kind,
    cancel: gio::Cancellable,
    epoch: u64,
) -> io::Result<gdk::Texture> {
    let (_, image, _) = fetch(path, kind, cancel, epoch).await?;
    image
}

async fn fetch(
    path: std::path::PathBuf,
    kind: Kind,
    cancel: gio::Cancellable,
    epoch: u64,
) -> io::Result<(Arc<Source>, io::Result<gdk::Texture>, bool)> {
    let token = cancel.clone();
    let (source, desktop, slot) = gio::spawn_blocking(move || -> io::Result<_> {
        if token.is_cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        let source = Arc::new(Source::new(path.clone())?);
        let cached = thumbnail_cache::read(&path, &source.revision, &token).ok();
        if cached.is_some() {
            return Ok((source, cached, None));
        }
        let file = source.open()?;
        let tag = match kind {
            Kind::Video => "poster-v2",
            Kind::Pdf => "pdf",
            Kind::Word(name) => name,
        };
        let slot = disk::Entry::for_source(&file, &source.revision, tag, epoch);
        if let Some(texture) = slot.as_ref().and_then(|entry| entry.read()) {
            super::preview::verify_local(&path, &file, &source.revision)?;
            return Ok((source, Some(texture), slot));
        }
        Ok((source, None, slot))
    })
    .await
    .map_err(|_| ErrorKind::Other)??;
    if cancel.is_cancelled() {
        return Err(ErrorKind::Interrupted.into());
    }
    if let Some(image) = desktop {
        return Ok((source, Ok(image), slot.is_none()));
    }
    let image = generate(source.clone(), kind, cancel, slot).await;
    Ok((source, image, false))
}

async fn generate(
    source: Arc<Source>,
    kind: Kind,
    cancel: gio::Cancellable,
    slot: Option<disk::Entry>,
) -> io::Result<gdk::Texture> {
    use std::os::unix::fs::MetadataExt;
    let meta = &source.revision;
    let key = (
        kind,
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
    );
    let cached = || {
        RECENT.with_borrow(|cache| {
            cache
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, image)| image.clone())
        })
    };
    let mut hit = cached();
    let _guard = if hit.is_none() {
        let guard = gio::CancellableFuture::new(RENDER.lock(), cancel.clone())
            .await
            .map_err(|_| ErrorKind::Interrupted)?;
        // Another pane may have finished the same revision while we waited.
        hit = cached();
        Some(guard)
    } else {
        None
    };
    if cancel.is_cancelled() {
        return Err(ErrorKind::Interrupted.into());
    }
    if let Some(image) = hit {
        gio::spawn_blocking(move || source.open())
            .await
            .map_err(|_| ErrorKind::Other)??;
        if cancel.is_cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        return Ok(image);
    }
    let token = cancel.clone();
    let frame = gio::spawn_blocking(move || {
        #[cfg(test)]
        crate::tests::scroll::PREVIEWS.hit();
        source.thumbnail(kind, &|| token.is_cancelled())
    })
    .await
    .map_err(|_| ErrorKind::Other)??;
    let image = cache_frame(key, frame, &cancel)?;
    if let Some(entry) = slot {
        let pixels = image.clone();
        gio::spawn_blocking(move || {
            let _ = entry.write(&pixels);
        });
    }
    Ok(image)
}

fn cache_frame(
    key: Key,
    frame: renderer::Frame,
    cancel: &gio::Cancellable,
) -> io::Result<gdk::Texture> {
    // Selection can change after the worker finishes but before GTK resumes.
    // Avoid evicting a useful image to cache an abandoned request.
    if cancel.is_cancelled() {
        return Err(ErrorKind::Interrupted.into());
    }
    let image = texture(frame);
    RECENT.with_borrow_mut(|cache| {
        // At most 16 shared RGB thumbnails (768 KiB) across directories.
        if cache.len() == 16 {
            cache.pop_front();
        }
        cache.push_back((key, image.clone()));
    });
    Ok(image)
}

pub(super) async fn load(
    view: glib::WeakRef<gtk::ScrolledWindow>,
    file: gio::File,
    kind: Kind,
    selection: gio::Cancellable,
) {
    let Some(path) = file.path() else {
        return;
    };
    let result = fetch(path, kind, selection.clone(), disk::epoch()).await;
    let Some(view) = view.upgrade().filter(|_| !selection.is_cancelled()) else {
        return;
    };
    let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let display = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let controls = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let open = gtk::Button::with_label(&tr("Open With…"));
    let pdf = kind == Kind::Pdf;
    let name = file
        .basename()
        .map(glib::filename_display_basename)
        .unwrap_or_default();
    open.connect_clicked(move |button| crate::open_with::choose(button.upcast_ref(), file.clone()));
    content.append(&display);
    content.append(&controls);
    view.set_child(Some(&content));
    let Ok((source, thumbnail, desktop)) = result else {
        controls.append(&gtk::Label::new(Some(&tr(
            "Isolated preview unavailable. Try Open With.",
        ))));
        controls.append(&open);
        return;
    };
    if let Ok(texture) = thumbnail {
        let label = if desktop {
            "Desktop thumbnail"
        } else if kind == Kind::Video {
            "Video poster"
        } else {
            "First page"
        };
        image_view::show(&display, texture, Some(&format!("{label} · {name}")));
    } else {
        display.set_child(Some(&gtk::Label::new(Some(&tr("Thumbnail unavailable.")))));
    }

    if matches!(kind, Kind::Word(_)) {
        controls.append(&open);
        return;
    }

    let load = gtk::Button::with_label(&if pdf {
        tr("Preview PDF")
    } else {
        tr("Show video poster")
    });
    let previous = gtk::Button::with_label(&if pdf {
        tr("Previous page")
    } else {
        tr("Earlier frame")
    });
    let next = gtk::Button::with_label(&if pdf {
        tr("Next page")
    } else {
        tr("Later frame")
    });
    previous.set_visible(false);
    next.set_visible(false);
    let status = gtk::Label::builder()
        .hexpand(true)
        .wrap(true)
        .xalign(0.)
        .build();
    let navigation = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    navigation.append(&load);
    navigation.append(&previous);
    navigation.append(&next);
    controls.append(&navigation);
    controls.append(&status);
    controls.append(&open);

    let position = Rc::new(Cell::new(u32::from(pdf)));
    let duration = Rc::new(Cell::new(None));
    let running = Rc::new(Cell::new(false));
    if kind == Kind::Video {
        let player = playback::Player {
            source: source.clone(),
            selection: selection.clone(),
            position: position.clone(),
            duration: duration.clone(),
            previous: previous.clone(),
            next: next.clone(),
            running: running.clone(),
            display: display.clone(),
            navigation,
            status: status.clone(),
        };
        player.install(&controls);
    }
    let loading = tr("Loading preview…");
    let changed = tr("The file changed. Refresh and try again.");
    let unit = if pdf { tr("Page") } else { tr("Video poster") };
    // Disable concurrent navigation in this pane. Selection replacement,
    // unmap and close cancel the one in-flight request via Preview::clear.
    let render = Rc::new(glib::clone!(
        #[weak]
        controls,
        #[weak]
        load,
        #[weak]
        previous,
        #[weak]
        next,
        move |delta: i32| {
            if selection.is_cancelled() || running.replace(true) {
                return;
            }
            let target = position.get().saturating_add_signed(delta);
            let request = if pdf {
                Request::Page(target)
            } else {
                Request::Poster(target)
            };
            status.set_label(&loading);
            for button in [&load, &previous, &next] {
                button.set_sensitive(false);
            }
            let source = source.clone();
            let cancel = selection.clone();
            glib::spawn_future_local(glib::clone!(
                #[strong]
                selection,
                #[strong]
                display,
                #[strong]
                status,
                #[strong]
                duration,
                #[strong]
                position,
                #[strong]
                running,
                #[strong]
                name,
                #[strong]
                changed,
                #[strong]
                unit,
                async move {
                    let result = gio::spawn_blocking(move || {
                        #[cfg(test)]
                        crate::tests::scroll::PREVIEWS.hit();
                        source.render(request, &|| cancel.is_cancelled())
                    })
                    .await;
                    if selection.is_cancelled() || !display.is_mapped() {
                        return;
                    }
                    if matches!(result, Ok(Err(RenderError::Stale))) {
                        selection.cancel();
                        controls.set_visible(false);
                        display.set_child(Some(&gtk::Label::new(Some(&changed))));
                        return;
                    }
                    running.set(false);
                    let Ok(Ok(Rendered { frame, total })) = result else {
                        status.set_label(&tr("Isolated preview unavailable. Try Open With."));
                        load.set_sensitive(true);
                        previous.set_sensitive(position.get() > u32::from(pdf));
                        next.set_sensitive(true);
                        return;
                    };
                    position.set(target);
                    duration.set(total);
                    let texture = texture(frame);
                    let format = |value: u32| {
                        if pdf {
                            value.to_string()
                        } else {
                            format!("{}:{:02}", value / 60, value % 60)
                        }
                    };
                    let mut label = format!("{unit} {}", format(target));
                    if let Some(total) = total {
                        label.push_str(&format!(" / {}", format(total)));
                    }
                    image_view::show(&display, texture, Some(&format!("{label} · {name}")));
                    status.set_label(&label);
                    load.set_visible(false);
                    previous.set_visible(true);
                    next.set_visible(true);
                    previous.set_sensitive(target > u32::from(pdf));
                    next.set_sensitive(total.map_or(pdf, |n| target + u32::from(!pdf) < n));
                }
            ));
        }
    ));
    for (button, step) in [(&load, 0), (&previous, -1), (&next, 1)] {
        let render = render.clone();
        button.connect_clicked(move |_| render(step));
    }
}
