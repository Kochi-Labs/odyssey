//! Run this test alone with a private display, default preferences, and
//! ODYSSEY_BROWSE_FIXTURE pointing at a folder of 100,000 empty files.
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gtk::{gio, glib, prelude::*};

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
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: t is writable and lives through the call.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut t) },
        0
    );
    t.tv_sec as f64 * 1000. + t.tv_nsec as f64 / 1e6
}

#[test]
#[ignore = "requires a private display and ODYSSEY_BROWSE_FIXTURE"]
fn fifty_pages() {
    let Some(path) = std::env::var_os("ODYSSEY_BROWSE_FIXTURE") else {
        eprintln!("Skipping scroll benchmark without ODYSSEY_BROWSE_FIXTURE");
        return;
    };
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
    pause();
    let sizes = has_sizes();
    assert!(sizes > 3);
    let start = Instant::now();
    let cpu = cpu_ms();
    let mut worst = Duration::ZERO;
    for step in 1..=50 {
        let now = Instant::now();
        let before = frames.get();
        adj.set_value(adj.page_size() * f64::from(step));
        window.queue_draw();
        until(|| frames.get() > before);
        worst = worst.max(now.elapsed());
    }
    let elapsed = start.elapsed();
    pause(); // Charge CPU spent completing asynchronous work on the last page.
    let used = cpu_ms() - cpu;
    assert!(adj.value() > adj.page_size() * 48.);
    assert!(has_sizes() >= sizes - 1, "missing final size fields");
    println!("50 pages in {elapsed:.2?}, CPU {used:.2} ms, slowest {worst:.2?}");
    window.close();
}
