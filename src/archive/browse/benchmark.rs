//! Opt-in Linux GUI benchmark. Generate fixtures outside the measured process
//! so the ZIP writer's central directory cannot inflate the pane's peak RSS.
use super::{can_browse, scan_progress};
use crate::{
    Directory,
    archive::{Transfer, extract},
    jobs::Jobs,
    tests::{find, in_private_trash_session, wait_for},
};
use gtk::{gio, glib, prelude::*};
use std::{
    cell::Cell,
    env, fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const TEST: &str = "archive::browse::benchmark::zip_pane";
const FIXTURE: &str = "ODYSSEY_PANE_FIXTURE";

#[test]
#[ignore = "requires ODYSSEY_ARCHIVE_BENCH=1, a private display and D-Bus"]
fn zip_pane() {
    if env::var("ODYSSEY_ARCHIVE_BENCH").as_deref() != Ok("1") {
        return;
    }
    if let Some(input) = env::var_os(FIXTURE) {
        let input = PathBuf::from(input);
        let count = input
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        in_private_trash_session(TEST, |home| measure(home, &input, count));
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    for count in [10_000, 100_000] {
        let path = tmp.path().join(format!("{count}.zip"));
        let mut zip = zip::ZipWriter::new(BufWriter::new(fs::File::create(&path).unwrap()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for i in 0..count {
            // Deterministic permutation. Each payload identifies its member.
            let n = (i * 7919_u64) % count;
            zip.start_file(format!("item-{n:06}.txt"), options).unwrap();
            zip.write_all(&n.to_le_bytes()).unwrap();
        }
        zip.finish().unwrap().flush().unwrap();
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", TEST, "--ignored", "--nocapture"])
            .env(FIXTURE, path)
            .status()
            .unwrap();
        assert!(result.success());
    }
}

fn memory_mib(field: &str) -> f64 {
    fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<f64>()
        .unwrap()
        / 1024.
}

// Process-wide Linux counters, including GTK and the background worker.
// rchar/wchar count bytes returned to userspace even on a warm page cache.
fn io_counts() -> [u64; 4] {
    let values = fs::read_to_string("/proc/self/io").unwrap();
    ["rchar:", "wchar:", "read_bytes:", "write_bytes:"].map(|key| {
        values
            .lines()
            .find_map(|l| l.strip_prefix(key))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    })
}

fn cpu_ticks() -> u64 {
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    let mut fields = stat.rsplit_once(')').unwrap().1.split_whitespace();
    let user = fields.nth(11).unwrap().parse::<u64>().unwrap();
    user + fields.next().unwrap().parse::<u64>().unwrap()
}

fn cpu_ms() -> f64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime receives a valid, writable timespec.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) };
    assert_eq!(result, 0);
    time.tv_sec as f64 * 1000. + time.tv_nsec as f64 / 1e6
}

// Only count frames containing a mapped result. Waiting for signals rather
// than polling the GTK tree keeps idle CPU out of the measurement.
fn painted(win: &gtk::Window, ready: impl Fn(Instant) -> bool + 'static) -> Instant {
    let clock = win.frame_clock().unwrap();
    let observed = Rc::new(Cell::new(None));
    let done = observed.clone();
    let handler = clock.connect_after_paint(move |_| {
        let now = Instant::now();
        if ready(now) {
            done.set(Some(now));
        }
    });
    let timed_out = Rc::new(Cell::new(false));
    let alarm = timed_out.clone();
    let timeout = glib::timeout_add_local_once(Duration::from_secs(30), move || alarm.set(true));
    win.queue_draw();
    let context = glib::MainContext::default();
    while observed.get().is_none() && !timed_out.get() {
        context.iteration(true);
    }
    clock.disconnect(handler);
    if !timed_out.get() {
        timeout.remove();
    }
    observed.get().expect("timed out waiting for archive frame")
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

fn measure(home: &Path, input: &Path, count: u32) {
    let folder = home.join("documents");
    fs::create_dir(&folder).unwrap();
    let source = folder.join("fixture.zip");
    fs::copy(input, &source).unwrap();
    gtk::init().unwrap();
    let app = gtk::Application::builder()
        .application_id("io.github.kochi_labs.Odyssey.ArchiveBenchmark")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(gio::Cancellable::NONE).unwrap();
    let directory = Directory::for_folder(&gio::File::for_path(&folder));
    let model = directory.selection_model();
    let page = crate::show_browser(&app, directory.clone(), &Jobs::default()).initial_page();
    let win = app.active_window().unwrap();
    wait_for(|| page.list.is_mapped() && directory.is_ready());
    assert_eq!(model.n_items(), 1);
    assert!(can_browse(&directory, 0));
    model.select_item(0, true);
    painted(&win, |_| true);
    let normal_mib = memory_mib("VmRSS:");
    let normal_peak = memory_mib("VmHWM:");
    let initial_io = io_counts();
    let cpu = cpu_ms();
    let start = Instant::now();
    gtk::prelude::WidgetExt::activate_action(&win, "win.browse-archive", None).unwrap();
    let widget = win.upcast_ref::<gtk::Widget>();
    let view = find(widget, &|v: &gtk::ListView| {
        v.widget_name() == "archive-members"
    })
    .unwrap();
    let list = view.model().unwrap();
    let first = Rc::new(Cell::new(None));
    let complete = painted(
        &win,
        glib::clone!(
            #[strong]
            first,
            #[strong]
            list,
            #[strong]
            view,
            move |now| {
                if !view.is_mapped() || list.n_items() == 0 {
                    return false;
                }
                if first.get().is_none() {
                    if find(view.upcast_ref(), &|label: &gtk::Label| {
                        label.is_mapped() && label.text().starts_with("item-")
                    })
                    .is_none()
                    {
                        return false;
                    }
                    first.set(Some(now));
                }
                list.n_items() == count
            }
        ),
    );
    let listing_cpu = cpu_ms() - cpu;
    let listing_mib = memory_mib("VmRSS:");
    let final_io = io_counts();
    assert!(!page.list.is_mapped());
    assert!(
        find(widget, &|s: &gtk::Label| s.is_mapped()
            && s.text().contains("Listing complete"))
        .is_some()
    );
    let search = find(widget, &|s: &gtk::SearchEntry| s.is_mapped()).unwrap();
    let selected = format!("item-{:06}.txt", count - 1);
    let query = selected.to_ascii_uppercase();
    let cpu = cpu_ms();
    let search_started = Instant::now();
    search.set_text(&query);
    let filtered = painted(
        &win,
        glib::clone!(
            #[strong]
            list,
            #[strong]
            view,
            #[strong]
            selected,
            move |_| list.n_items() == 1
                && find(view.upcast_ref(), &|label: &gtk::Label| label.is_mapped()
                    && label.text().as_str() == selected)
                .is_some()
        ),
    );
    let search_cpu = cpu_ms() - cpu;
    let query_time = |text: &str, expected: u32| {
        let time = Instant::now();
        search.set_text(text);
        let rows = list.clone();
        let ready = painted(&win, move |_| rows.n_items() == expected);
        ms(ready - time)
    };
    let no_results = query_time("not-in-this-archive", 0);
    let many_results = query_time(".TXT", count);
    let browse_peak = memory_mib("VmHWM:");

    // Avoid counting the search caret blink and initial GTK transitions.
    view.grab_focus();
    let context = glib::MainContext::default();
    context.block_on(glib::timeout_future(Duration::from_millis(500)));
    let idle = cpu_ticks();
    context.block_on(glib::timeout_future(Duration::from_secs(3)));
    let idle_ticks = cpu_ticks() - idle;

    // Measure the actual extraction engine with the pane still live. Exclude
    // the native chooser and keep GTK dispatching while extraction runs.
    let out = home.join("selected");
    let cpu = cpu_ms();
    let extracting = Instant::now();
    glib::MainContext::default()
        .block_on(gio::spawn_blocking(glib::clone!(
            #[strong]
            out,
            #[strong]
            source,
            #[strong]
            selected,
            move || extract::selected(
                &source,
                &out,
                &[PathBuf::from(selected)],
                &mut Transfer {
                    creation: None,
                    reviewed: None,
                    cancel: &AtomicBool::new(false),
                    progress: &mut |_, _| {},
                    buffer: Vec::new(),
                }
            )
        )))
        .unwrap()
        .unwrap();
    let extract_ms = ms(extracting.elapsed());
    let extract_cpu = cpu_ms() - cpu;
    let extract_peak = memory_mib("VmHWM:");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
    assert_eq!(
        fs::read(out.join(selected)).unwrap(),
        u64::from(count - 1).to_le_bytes()
    );
    assert!(view.is_mapped());
    gtk::prelude::WidgetExt::activate_action(&win, "win.back", None).unwrap();
    wait_for(|| page.list.is_mapped());
    assert!(model.is_selected(0));
    win.close();

    // Cooperative worker acknowledgement, independent from the Back frame.
    let cancelled = AtomicBool::new(false);
    let mut requested = None;
    let result = scan_progress(&source, &cancelled, |partial| {
        if partial.len() >= 1024 {
            requested = Some(Instant::now());
            cancelled.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let cancel_ms = ms(requested.unwrap().elapsed());
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    eprintln!(
        "{}",
        serde_json::json!({
            "archive_zip_entries":count,
            "folder_rss_mib":normal_mib,
            "folder_peak_mib":normal_peak,
            "first_row_ms":ms(first.get().unwrap()-start),
            "complete_ms":ms(complete-start),
            "listing_cpu_ms":listing_cpu,
            "listing_rss_mib":listing_mib,
            "listing_read_chars":final_io[0].saturating_sub(initial_io[0]),
            "listing_written_chars":final_io[1].saturating_sub(initial_io[1]),
            "listing_disk_read_bytes":final_io[2].saturating_sub(initial_io[2]),
            "listing_disk_written_bytes":final_io[3].saturating_sub(initial_io[3]),
            "search_ms":ms(filtered-search_started),
            "search_cpu_ms":search_cpu,
            "zero_match_search_ms":no_results,
            "many_match_search_ms":many_results,
            "idle_cpu_ticks_3s":idle_ticks,
            "browse_peak_mib":browse_peak,
            "browse_peak_over_folder_mib":browse_peak-normal_mib,
            "selected_extract_ms":extract_ms,
            "selected_extract_cpu_ms":extract_cpu,
            "peak_through_extract_mib":extract_peak,
            "cancel_worker_ms":cancel_ms,
        })
    );
}

// A fresh process permits comparison with an external batch extractor. The
// input must be a generated flat ZIP. Never unpack into an existing folder.
#[test]
#[ignore = "requires ODYSSEY_ARCHIVE_BENCH=1 and ODYSSEY_FLAT_ZIP from compare-archive"]
fn extract_flat_zip() {
    if env::var("ODYSSEY_ARCHIVE_BENCH").as_deref() != Ok("1") {
        return;
    }
    let Some(input) = env::var_os("ODYSSEY_FLAT_ZIP") else {
        return;
    };
    let input = PathBuf::from(input);
    let count = match input.file_name().and_then(|s| s.to_str()) {
        Some("flat-1000.zip") => 1_000,
        Some("flat-10000.zip") => 10_000,
        Some("flat-100000.zip") => 100_000,
        _ => panic!("use the flat ZIP fixtures generated by compare-archive"),
    };
    let folder = tempfile::tempdir().unwrap();
    let out = folder.path().join("extracted");
    let start_cpu = cpu_ms();
    let start = Instant::now();
    extract::extract(
        &input,
        &out,
        &mut Transfer {
            creation: None,
            reviewed: None,
            cancel: &AtomicBool::new(false),
            progress: &mut |_, _| {},
            buffer: Vec::new(),
        },
    )
    .unwrap();
    let elapsed = ms(start.elapsed());
    let cpu = cpu_ms() - start_cpu;
    let peak = memory_mib("VmHWM:");
    assert_eq!(fs::read_dir(&out).unwrap().count(), count);
    for i in 0..count {
        assert_eq!(
            fs::metadata(out.join(format!("{i:06}.txt"))).unwrap().len(),
            0
        );
    }
    eprintln!(
        "{}",
        serde_json::json!({"files":count,"extract_ms":elapsed,"cpu_ms":cpu,"peak_mib":peak})
    );
}
