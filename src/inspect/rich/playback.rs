//! Playback starts muted and only on an explicit click. The worker publishes
//! bounded RGB frames, never a decoder or audio pipeline in GTK.
use super::{
    audio::Track,
    renderer::{self, Frame, RenderError, Source},
    texture,
};
use crate::i18n::tr;
use futures_util::StreamExt;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    io::ErrorKind,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) const FPS: u32 = 15;
const FRAMES: u32 = FPS * 60;
const BYTES: usize = 640 * 360 * 3;
const STALL: Duration = Duration::from_secs(5);

pub(super) fn stream(
    source: &Source,
    start: u32,
    cancelled: &dyn Fn() -> bool,
    volume: &AtomicU8,
    mut publish: impl FnMut(u32, Frame, bool),
) -> Result<u32, RenderError> {
    let _slot = renderer::Slot::acquire()?;
    let input = source.open().map_err(|_| RenderError::Stale)?;
    let mut command = renderer::sandbox("/usr/bin/ffmpeg", &input, true)?;
    command
        .args([
            "-v",
            "error",
            "-nostdin",
            "-threads",
            "1",
            "-filter_threads",
            "1",
        ])
        .args(renderer::VIDEO_INPUT);
    if start != 0 {
        command.args(["-ss", &format!("{:.6}", f64::from(start) / f64::from(FPS))]);
    }
    command.args([
        "-i",
        "/input",
        "-map",
        "0:V:0",
        "-an",
        "-sn",
        "-dn",
        "-frames:v",
        &FRAMES.to_string(),
        "-vf",
        "fps=15:start_time=0,scale=640:360:force_original_aspect_ratio=decrease:flags=area,pad=640:360:(ow-iw)/2:(oh-ih)/2",
        "-threads",
        "1",
        "-pix_fmt",
        "rgb24",
        "-f",
        "rawvideo",
        "pipe:1",
    ]);
    let mut track = Track::default();
    if !cancelled() {
        track.prepare(&input, start, volume.load(Ordering::Relaxed));
    }
    let mut partial = Vec::with_capacity(BYTES);
    let mut count = 0;
    let mut epoch = None;
    let mut audible = false;
    let end = Instant::now() + Duration::from_secs(65);
    let deadline = Cell::new(Instant::now() + STALL);
    let result = renderer::pump(
        &mut command,
        &|| deadline.get().min(end),
        cancelled,
        |mut bytes| {
            while !bytes.is_empty() {
                if count == FRAMES {
                    return Err(ErrorKind::InvalidData.into());
                }
                let n = bytes.len().min(BYTES - partial.len());
                partial.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                if partial.len() != BYTES {
                    continue;
                }
                let due = *epoch.get_or_insert_with(Instant::now) + frame_time(count);
                wait_until(due, cancelled)?;
                // Never queue old frames when decoding falls behind.
                if due.elapsed() < frame_time(1) || count == 0 {
                    source.verify(&input).map_err(|_| ErrorKind::InvalidData)?;
                    let pixels = std::mem::replace(&mut partial, Vec::with_capacity(BYTES));
                    audible = track.play(&input, start + count, volume.load(Ordering::Relaxed));
                    publish(
                        start + count,
                        Frame {
                            width: 640,
                            height: 360,
                            pixels,
                        },
                        audible,
                    );
                } else {
                    partial.clear();
                }
                count += 1;
                deadline.set(Instant::now() + STALL);
            }
            Ok(())
        },
    );
    source.verify(&input)?;
    result?;
    if !partial.is_empty() || count == 0 {
        return Err(RenderError::Unavailable);
    }
    if audible && let Some(epoch) = epoch {
        // Give the last block its frame interval, without delaying pause.
        wait_until(epoch + frame_time(count), cancelled)?;
    }
    Ok(count)
}

fn wait_until(due: Instant, cancelled: &dyn Fn() -> bool) -> std::io::Result<()> {
    loop {
        if cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        let Some(wait) = due.checked_duration_since(Instant::now()) else {
            return Ok(());
        };
        std::thread::sleep(wait.min(Duration::from_millis(10)));
    }
}

fn frame_time(ticks: u32) -> Duration {
    Duration::from_secs_f64(f64::from(ticks) / f64::from(FPS))
}

pub(super) struct Player {
    pub source: Arc<Source>,
    pub selection: gio::Cancellable,
    pub position: Rc<Cell<u32>>,
    pub duration: Rc<Cell<Option<u32>>>,
    pub previous: gtk::Button,
    pub next: gtk::Button,
    pub running: Rc<Cell<bool>>,
    pub display: gtk::ScrolledWindow,
    pub navigation: gtk::Box,
    pub status: gtk::Label,
}

impl Player {
    pub(super) fn install(self, controls: &gtk::Box) {
        let play_muted = tr("Play muted");
        let play = tr("Play");
        let playing = tr("Playing");
        let pause = tr("Pause");
        let muted = tr("Playing muted");
        let paused = tr("Paused");
        let failed = tr("Isolated preview unavailable. Try Open With.");
        let changed = tr("The file changed. Refresh and try again.");
        let volume = Arc::new(AtomicU8::new(0));
        let sound = gtk::VolumeButton::new();
        sound.set_value(0.);
        sound.set_tooltip_text(Some(&tr("Volume")));
        controls.prepend(&sound);
        let button = gtk::Button::with_label(&play_muted);
        controls.prepend(&button);
        let active = Rc::new(RefCell::new(None::<gio::Cancellable>));
        sound.connect_value_changed(glib::clone!(
            #[weak]
            button,
            #[strong]
            volume,
            #[strong]
            active,
            #[strong]
            play,
            #[strong]
            play_muted,
            move |_, value| {
                let level = (value.clamp(0., 1.) * 100.).round() as u8;
                volume.store(level, Ordering::Relaxed);
                if active.borrow().is_none() {
                    button.set_label(if level == 0 { &play_muted } else { &play });
                }
            }
        ));
        let resume = Rc::new(Cell::new(0));
        self.display.connect_unmap(glib::clone!(
            #[weak]
            active,
            move |_| {
                if let Some(stop) = active.borrow().as_ref() {
                    stop.cancel();
                }
            }
        ));
        let player = Rc::new(self);
        button.connect_clicked(glib::clone!(
            #[weak]
            controls,
            move |button| {
                if let Some(stop) = active.borrow().as_ref() {
                    stop.cancel();
                    return;
                }
                if player.selection.is_cancelled() || player.running.replace(true) {
                    return;
                }
                let stop = gio::Cancellable::new();
                active.replace(Some(stop.clone()));
                player.navigation.set_sensitive(false);
                player.status.set_label(&muted);
                button.set_label(&pause);
                let start = if resume.get() / FPS == player.position.get() {
                    resume.get()
                } else {
                    player.position.get() * FPS
                };
                let selection = player.selection.clone();
                let source = player.source.clone();
                let cancel = stop.clone();
                // A channel of capacity zero has one reserved slot for this
                // sender. GTK never accumulates an unbounded set of callbacks.
                let (mut tx, mut rx) = futures_channel::mpsc::channel(0);
                let level = volume.clone();
                let worker = gio::spawn_blocking(move || {
                    #[cfg(test)]
                    crate::tests::scroll::PREVIEWS.hit();
                    stream(
                        &source,
                        start,
                        &|| selection.is_cancelled() || cancel.is_cancelled(),
                        &level,
                        |tick, frame, audible| {
                            let _ = tx.try_send((tick, frame, audible));
                        },
                    )
                });
                glib::spawn_future_local(glib::clone!(
                    #[strong]
                    player,
                    #[strong]
                    button,
                    #[strong]
                    active,
                    #[strong]
                    resume,
                    #[strong]
                    play,
                    #[strong]
                    play_muted,
                    #[strong]
                    playing,
                    #[strong]
                    volume,
                    #[strong]
                    muted,
                    #[strong]
                    paused,
                    #[strong]
                    failed,
                    #[strong]
                    changed,
                    async move {
                        let picture = gtk::Picture::new();
                        let mut displayed = None;
                        while let Some((tick, frame, audible)) = rx.next().await {
                            if stop.is_cancelled()
                                || player.selection.is_cancelled()
                                || !player.display.is_mapped()
                            {
                                stop.cancel();
                                break;
                            }
                            if picture.parent().is_none() {
                                player.display.set_child(Some(&picture));
                            }
                            picture.set_paintable(Some(&texture(frame)));
                            resume.set(tick);
                            let seconds = tick / FPS;
                            // Deliver every frame, but avoid formatting and notifying GTK
                            // for the same timestamp and playback state 15 times a second.
                            if displayed == Some((seconds, audible)) {
                                continue;
                            }
                            let label = if audible { &playing } else { &muted };
                            if displayed.is_none_or(|(_, sound)| sound != audible) {
                                picture.set_alternative_text(Some(label));
                            }
                            displayed = Some((seconds, audible));
                            player.position.set(seconds);
                            player.status.set_label(&format!(
                                "{label} {}:{:02}",
                                seconds / 60,
                                seconds % 60
                            ));
                        }
                        let result = worker.await;
                        if player.selection.is_cancelled() {
                            return;
                        }
                        active.take();
                        player.running.set(false);
                        player.navigation.set_sensitive(true);
                        button.set_label(if volume.load(Ordering::Relaxed) == 0 {
                            &play_muted
                        } else {
                            &play
                        });
                        match result {
                            Ok(Err(RenderError::Stale)) => {
                                player.selection.cancel();
                                controls.set_visible(false);
                                player
                                    .display
                                    .set_child(Some(&gtk::Label::new(Some(&changed))));
                            }
                            _ if stop.is_cancelled() => player.status.set_label(&paused),
                            Ok(Ok(count)) => {
                                let next = if count == FRAMES { start + count } else { 0 };
                                resume.set(next);
                                player.position.set(next / FPS);
                                player.status.set_label("");
                            }
                            _ => player.status.set_label(&failed),
                        }
                        let second = player.position.get();
                        player.previous.set_sensitive(second > 0);
                        player
                            .next
                            .set_sensitive(player.duration.get().is_some_and(|n| second + 1 < n));
                    }
                ));
            }
        ));
    }
}
