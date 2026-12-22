//! Opt-in, read-only measurement of an existing folder, in its own process.
//! Collect only aggregate timings and counts. Never log paths or filenames.
use super::{cpu_ms, until};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn settle(ms: u64) {
    glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(ms)));
}

#[test]
#[ignore = "run alone on a private GTK display with ODYSSEY_MEASURE_FOLDER set"]
fn folder_scroll() {
    let Some(path) = std::env::var_os("ODYSSEY_MEASURE_FOLDER") else {
        return;
    };
    let icons = std::env::var("ODYSSEY_MEASURE_VIEW").as_deref() == Ok("icons");
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.FolderMeasure")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let start = Instant::now();
    let initial = cpu_ms();
    let directory = crate::Directory::for_folder(&gio::File::for_path(path));
    let _tabs = crate::show_browser(&app, directory.clone(), &Default::default());
    let window = app.active_window().unwrap();
    window.set_default_size(1040, 704);
    until(|| window.is_mapped() && directory.is_ready() && directory.n_items() > 0);
    let root = window.upcast_ref::<gtk::Widget>();
    let frames = Rc::new(Cell::new(0));
    let painted = frames.clone();
    window
        .frame_clock()
        .unwrap()
        .connect_after_paint(move |_| painted.set(painted.get() + 1));
    let paint = || {
        let previous = frames.get();
        window.queue_draw();
        until(|| frames.get() > previous);
    };
    paint();
    let open_ms = start.elapsed().as_secs_f64() * 1000.;
    settle(350);
    let open_cpu = cpu_ms() - initial;
    let before = rss_kib();
    let view_start = Instant::now();
    let view_cpu = cpu_ms();
    let (adj, view) = if icons {
        root.activate_action("win.view", Some(&"icons".to_variant()))
            .unwrap();
        paint();
        let grid = crate::tests::find(root, &|g: &gtk::GridView| g.is_mapped()).unwrap();
        (grid.vadjustment().unwrap(), grid.upcast::<gtk::Widget>())
    } else {
        let list = crate::tests::find(root, &|l: &gtk::ListView| {
            l.is_mapped()
                && l.model()
                    .is_some_and(|m| m.n_items() == directory.n_items())
        })
        .unwrap();
        (list.vadjustment().unwrap(), list.upcast::<gtk::Widget>())
    };
    let switch_ms = view_start.elapsed().as_secs_f64() * 1000.;
    settle(350);
    let switch_cpu = cpu_ms() - view_cpu;
    let pool = std::iter::successors(view.first_child(), |child| child.next_sibling()).count();
    let resident = rss_kib();
    let mut times = Vec::with_capacity(512);
    let page = adj.page_size();
    assert!(page > 0. && adj.upper() > page * 2.);
    // Compare equal content rather than equal frame counts when density differs.
    let cpu = cpu_ms();
    let scroll = Instant::now();
    while adj.value() + page + 1. < adj.upper() {
        let start = Instant::now();
        adj.set_value(adj.value() + page);
        paint();
        times.push(start.elapsed().as_micros() as u64);
        assert!(times.len() < 4096, "Choose a smaller sample folder");
    }
    let scroll_ms = scroll.elapsed().as_secs_f64() * 1000.;
    settle(350);
    let scroll_cpu = cpu_ms() - cpu;
    assert!(adj.value() > page);
    times.sort_unstable();
    let idle = cpu_ms();
    settle(300);
    let idle_cpu = cpu_ms() - idle;
    println!(
        "ODYSSEY_REAL {}",
        serde_json::json!({
            "icons":icons,"items":directory.n_items(),"open_ms":open_ms,"open_cpu_ms":open_cpu,
            "switch_ms":switch_ms,"switch_cpu_ms":switch_cpu,"scroll_cpu_ms":scroll_cpu,
            "p95_us":times[(times.len()*95).div_ceil(100)-1],"worst_us":times.last(),"idle_cpu_ms":idle_cpu,"page":page,
            "pages":times.len(),"scroll_ms":scroll_ms,"widgets":pool,"base_kib":before,"view_kib":resident,"end_kib":rss_kib()
        })
    );
    window.close();
}
