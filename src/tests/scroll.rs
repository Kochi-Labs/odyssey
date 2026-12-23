//! The idle checks create their own fixtures. Run the timed fifty_pages
//! benchmark alone with default preferences and ODYSSEY_BROWSE_FIXTURE
//! pointing at a folder of 100,000 empty files.
#[cfg(feature = "content-index")]
pub(crate) mod mixed;
mod real;

use std::{
    cell::Cell,
    fs,
    path::Path,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use gtk::{gio, glib, prelude::*};

// Each idle check runs in a fresh process so this includes worker threads
// without interference from other tests in the harness.
pub(crate) struct Counter(AtomicUsize);

impl Counter {
    pub(crate) fn hit(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(feature = "content-index")]
pub(crate) static INDEX: Counter = Counter(AtomicUsize::new(0));
pub(crate) static CONTENT: Counter = Counter(AtomicUsize::new(0));
pub(crate) static ANNOTATIONS: Counter = Counter(AtomicUsize::new(0));
pub(crate) static ACTIONS: Counter = Counter(AtomicUsize::new(0));
pub(crate) static TERMINAL: Counter = Counter(AtomicUsize::new(0));
pub(crate) static PREVIEWS: Counter = Counter(AtomicUsize::new(0));

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn idle_details_defaults() {
    super::in_private_trash_session("tests::scroll::idle_details_defaults", |home| {
        idle_details(home, false);
    });
}

#[test]
#[ignore = "requires a private GTK display and D-Bus"]
fn idle_details_configured() {
    super::in_private_trash_session("tests::scroll::idle_details_configured", |home| {
        idle_details(home, true);
    });
}

fn idle_details(home: &Path, configured: bool) {
    let folder = home.join("browse");
    fs::create_dir(&folder).unwrap();
    for i in 0..100_000 {
        fs::File::create(folder.join(format!("{i:05}.txt"))).unwrap();
    }
    if configured {
        let root = glib::user_config_dir();
        assert_eq!(root, home.parent().unwrap().join("config"));
        let actions = crate::custom_actions::tests::fixture(&root);
        fs::write(actions, "[Test]\nProgram=/usr/bin/true\n").unwrap();
        let stars = glib::user_data_dir().join("odyssey/starred");
        fs::create_dir_all(&stars).unwrap();
        let uri = gio::File::for_path(folder.join("00000.txt")).uri();
        let key = glib::compute_checksum_for_string(glib::ChecksumType::Sha256, &uri).unwrap();
        fs::write(
            stars.join(key.as_str()),
            format!("odyssey-star-v1\n4\ntest\n{uri}"),
        )
        .unwrap();
    }
    browse(&folder, false, 50, || ());
    for (name, counter) in [
        ("content search", &CONTENT),
        #[cfg(feature = "content-index")]
        ("content index opens", &INDEX),
        ("annotation reads", &ANNOTATIONS),
        ("custom action discovery", &ACTIONS),
        ("terminal launches", &TERMINAL),
        ("preview reads", &PREVIEWS),
    ] {
        assert_eq!(
            counter.0.load(Ordering::Relaxed),
            0,
            "{name} while browsing"
        );
    }
    if configured {
        crate::custom_actions::tests::assert_action_count(&glib::user_config_dir(), 1);
        assert_eq!(ACTIONS.0.load(Ordering::Relaxed), 1);
    }
}

#[track_caller]
fn until(mut check: impl FnMut() -> bool) {
    let context = glib::MainContext::default();
    let limit = Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(Instant::now() < limit, "scroll benchmark timed out");
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_micros(300));
        }
    }
}

fn cpu_ms() -> f64 {
    cpu_time(libc::CLOCK_PROCESS_CPUTIME_ID).as_secs_f64() * 1000.
}

fn cpu_time(clock: libc::clockid_t) -> Duration {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: t is writable and lives through the call.
    assert_eq!(unsafe { libc::clock_gettime(clock, &mut t) }, 0);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

#[test]
#[ignore = "requires a private display and ODYSSEY_BROWSE_FIXTURE"]
fn fifty_pages() {
    let Some(path) = std::env::var_os("ODYSSEY_BROWSE_FIXTURE") else {
        eprintln!("Skipping scroll benchmark without ODYSSEY_BROWSE_FIXTURE");
        return;
    };
    browse(Path::new(&path), true, 50, || ());
}

pub(crate) fn browse<T>(path: &Path, benchmark: bool, pages: u32, begin: impl FnOnce() -> T) -> T {
    let mut task = None;
    browse_for(path, benchmark, pages, Duration::ZERO, || {
        task = Some(begin());
        |_: &mut serde_json::Value| {}
    });
    task.unwrap()
}

fn browse_for<F: FnOnce(&mut serde_json::Value)>(
    path: &Path,
    benchmark: bool,
    pages: u32,
    duration: Duration,
    begin: impl FnOnce() -> F,
) {
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.Scroll")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let d = crate::Directory::for_folder(&gio::File::for_path(path));
    let _tabs = crate::show_browser(&app, d.clone(), &crate::jobs::Jobs::default());
    let window = app.active_window().unwrap();
    until(|| window.is_mapped() && d.is_ready());
    assert_eq!(d.n_items(), 100_000);
    let list = super::find(window.upcast_ref(), &|l: &gtk::ListView| {
        l.is_mapped() && l.model().is_some_and(|m| m.n_items() == 100_000)
    })
    .unwrap();
    let adj = list.vadjustment().unwrap();
    let frames = Rc::new(Cell::new(0));
    let paints = frames.clone();
    window
        .frame_clock()
        .unwrap()
        .connect_after_paint(move |_| paints.set(paints.get() + 1));
    let has_sizes = || {
        let count = Cell::new(0);
        let expected = format!("Size {}", glib::format_size(0));
        super::find(list.upcast_ref(), &|l: &gtk::Label| {
            if l.has_css_class("odyssey-file-detail")
                && l.is_mapped()
                && l.width() > 0
                && l.compute_bounds(&list)
                    .is_some_and(|b| b.y() >= 0. && b.y() + b.height() <= list.height() as f32)
                && l.tooltip_text().as_deref() == Some(&expected)
            {
                count.set(count.get() + 1);
            }
            false
        });
        count.get()
    };
    let pause = || {
        let start = Instant::now();
        until(|| start.elapsed() >= Duration::from_millis(250));
    };
    if benchmark {
        pause();
    } else {
        until(|| has_sizes() > 3);
    }
    let sizes = has_sizes();
    assert!(sizes > 3);
    let mut samples = Vec::with_capacity(pages as usize);
    let mut frames_us = Vec::with_capacity(pages as usize);
    // Separate main-thread execution from time waiting for a paint. Keep
    // the original wall-time clock and frame tuple as the acceptance signal.
    let mut frame_cpu = Vec::with_capacity(if duration.is_zero() {
        0
    } else {
        pages as usize
    });
    let finish = begin();
    let start = Instant::now();
    let cpu = cpu_ms();
    let mut worst = Duration::ZERO;
    let pace = |step| {
        let due = duration / pages * step;
        if let Some(delay) = due.checked_sub(start.elapsed()) {
            glib::MainContext::default().block_on(glib::timeout_future(delay));
        }
    };
    for step in 1..=pages {
        pace(step - 1);
        let thread_start = (!duration.is_zero()).then(|| cpu_time(libc::CLOCK_THREAD_CPUTIME_ID));
        let now = Instant::now();
        let before = frames.get();
        let position = adj.page_size() * f64::from(step);
        adj.set_value(position);
        window.queue_draw();
        until(|| frames.get() > before);
        let painted = now.elapsed();
        if let Some(begin) = thread_start {
            let used = cpu_time(libc::CLOCK_THREAD_CPUTIME_ID) - begin;
            frame_cpu.push(used.as_micros());
        }
        assert!(
            (adj.value() - position).abs() < 1.0,
            "unexpected position after paint"
        );
        frames_us.push((
            step,
            now.duration_since(start).as_micros(),
            painted.as_micros(),
        ));
        samples.push(painted);
        worst = worst.max(*samples.last().unwrap());
    }
    pace(pages);
    let elapsed = start.elapsed();
    let mut row = serde_json::json!({});
    let sampled = cpu_ms() - cpu;
    finish(&mut row);
    pause(); // Charge CPU spent completing asynchronous work on the last page.
    let used = if duration.is_zero() {
        cpu_ms() - cpu
    } else {
        sampled
    };
    assert!(adj.value() > adj.page_size() * 48.);
    if benchmark {
        assert!(has_sizes() >= sizes - 1, "missing final size fields");
        if pages == 200 {
            // Serialize once after the timed interval. No logging in the hot loop.
            let rss = std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|status| {
                    status.lines().find_map(|line| {
                        line.strip_prefix("VmHWM:")?
                            .split_whitespace()
                            .next()?
                            .parse::<u64>()
                            .ok()
                    })
                });
            row["rows"] = d.n_items().into();
            row["frames_us"] = serde_json::json!(frames_us);
            if !frame_cpu.is_empty() {
                row["frame_thread_cpu_us"] = serde_json::json!(frame_cpu);
            }
            row["cpu_ms"] = used.into();
            row["elapsed_us"] = serde_json::json!(elapsed.as_micros());
            row["peak_rss_kib"] = serde_json::json!(rss);
            println!("ODYSSEY_SCROLL {row}");
        }
        samples.sort_unstable();
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        println!(
            "{pages} pages in {elapsed:.2?}, CPU {used:.2} ms, p95 {p95:.2?}, slowest {worst:.2?}"
        );
    } else {
        until(|| has_sizes() > 3);
    }
    window.close();
}
