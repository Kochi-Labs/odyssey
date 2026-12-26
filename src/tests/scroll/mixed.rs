//! ODYSSEY_MIXED_SECONDS=1..60 selects the paced P2 workload. Each invocation
//! uses a private profile. No input is ever sent to a user's shell.
use super::{browse_for, cpu_ms, until};
use gtk::{gio, glib, prelude::*};
use serde_json::json;
use std::{
    cell::Cell,
    collections::HashSet,
    fs,
    path::Path,
    process::Command,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

type Build = fn(&Path, &Path, &gio::Cancellable) -> bool;

pub(crate) fn run(mode: &str, seconds: u64, build: Build) {
    assert!((1..=60).contains(&seconds));
    assert!(matches!(
        mode,
        "idle" | "index" | "archive" | "video" | "terminal" | "mixed"
    ));
    let enabled = |name| mode == "mixed" || mode == name;
    assert!(
        !enabled("terminal") || cfg!(feature = "terminal-panel"),
        "terminal-panel required"
    );
    crate::tests::in_private_trash_session(
        "search::index::tests::browse_during_index_build",
        |home| {
            let folder = home.join("browse");
            fixture(home, &folder, seconds, enabled("video"));
            #[cfg(feature = "terminal-panel")]
            if enabled("terminal") {
                let prepared = std::env::var_os("ODYSSEY_BENCH_PRODUCER");
                install_producer(home, prepared.as_deref().map(Path::new));
            }
            browse_for(&folder, true, 200, Duration::from_secs(seconds), || {
                start(home, mode, seconds, build)
            });
        },
    );
}

#[cfg(feature = "terminal-panel")]
fn install_producer(home: &Path, prepared: Option<&Path>) {
    let program = home.join("producer");
    if let Some(source) = prepared {
        fs::copy(source, program).expect("install prepared terminal producer");
    } else {
        // The ignored GTK test can also run without bench-workflows.
        crate::tests::compile_fixture(&program);
    }
}

#[cfg(feature = "terminal-panel")]
#[test]
fn prepared_producer_is_private_to_each_arm() {
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("prepared");
    fs::write(&source, b"prepared fixture").unwrap();
    for _ in 0..2 {
        let home = tempfile::tempdir().unwrap();
        install_producer(home.path(), Some(&source));
        let program = home.path().join("producer");
        assert_eq!(fs::read(&program).unwrap(), b"prepared fixture");
        fs::write(program, b"changed by arm").unwrap();
    }
}

fn fixture(home: &Path, folder: &Path, seconds: u64, video: bool) {
    fs::create_dir(folder).unwrap();
    for i in 0..100_000 {
        fs::File::create(folder.join(format!("{i:05}.txt"))).unwrap();
    }
    let texts = home.join("texts");
    fs::create_dir(&texts).unwrap();
    let data = "example words and phrases in a file. ".repeat(1900);
    for i in 0..128 {
        fs::write(texts.join(format!("text{i}")), &data[..65536]).unwrap();
    }

    if video {
        assert!(
            Command::new("/usr/bin/ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-nostdin",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=1280x720:rate=15",
                    "-t",
                    &seconds.to_string(),
                    "-threads",
                    "1",
                    "-c:v",
                    "mpeg4"
                ])
                .arg(home.join("clip.avi"))
                .status()
                .unwrap()
                .success()
        );
    }
}

fn start<'a>(
    home: &'a Path,
    mode: &'a str,
    seconds: u64,
    build: Build,
) -> impl FnOnce(&mut serde_json::Value) + 'a {
    let enabled = move |name| mode == "mixed" || mode == name;
    let existing_children = children();
    let texts = home.join("texts");
    let clip = home.join("clip.avi");
    let pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let media = gtk::Window::builder()
        .default_width(660)
        .default_height(580)
        .child(&pane)
        .build();
    let player = enabled("video").then(|| crate::inspect::benchmark_player(&clip, &pane));
    let exited = Rc::new(Cell::new(false));
    #[cfg(feature = "terminal-panel")]
    if enabled("terminal") {
        let terminal = terminal(home, exited.clone());
        pane.append(&terminal);
    }
    let shown = Rc::new(Cell::new(0u32));
    let last_video = Rc::new(Cell::new(None));
    if enabled("terminal") || player.is_some() {
        media.present();
        until(|| media.is_mapped());
    }
    if let Some((play, _)) = &player {
        let frames = shown.clone();
        let latest = last_video.clone();
        let view = pane.downgrade();
        let previous = Cell::new(None);
        media.frame_clock().unwrap().connect_after_paint(move |_| {
            if let Some(pane) = view.upgrade()
                && let Some(pic) =
                    crate::tests::find(pane.upcast_ref(), &|p: &gtk::Picture| p.is_mapped())
                && let Some(texture) = pic.paintable()
                && previous.replace(Some(texture.clone())).as_ref() != Some(&texture)
            {
                frames.set(frames.get() + 1);
                latest.set(Some(Instant::now()));
            }
        });
        play.emit_clicked();
    }
    let cancel = gio::Cancellable::new();
    let index = enabled("index").then(|| {
        let root = texts.clone();
        let cache = home.join("cache");
        let stop = cancel.clone();
        thread::spawn(move || {
            let mut count = 0;
            while !stop.is_cancelled() && build(&root, &cache, &stop) {
                count += 1;
            }
            count
        })
    });
    let halt = Arc::new(AtomicBool::new(false));
    let archive = enabled("archive").then(|| {
        let out = home.join("texts.zip");
        let stop = halt.clone();
        thread::spawn(move || {
            let mut count = 0;
            while !stop.load(Ordering::Relaxed) {
                match crate::archive::benchmark_zip(texts.clone(), &out, &stop) {
                    Ok(()) => {
                        assert!(fs::metadata(&out).unwrap().len() > 0);
                        fs::remove_file(&out).unwrap();
                        count += 1;
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::Interrupted
                            && stop.load(Ordering::Relaxed) =>
                    {
                        break;
                    }
                    Err(e) => panic!("archive: {e}"),
                }
            }
            count
        })
    });

    let before = io_bytes();
    let longest = Rc::new(Cell::new(Duration::ZERO));
    let gaps = longest.clone();
    let mut last = Instant::now();
    let heartbeat = glib::timeout_add_local(Duration::from_millis(10), move || {
        gaps.set(gaps.get().max(last.elapsed()));
        last = Instant::now();
        glib::ControlFlow::Continue
    });
    move |row: &mut serde_json::Value| {
        heartbeat.remove();
        let after = io_bytes();
        let last_frame = player.as_ref().map(|_| {
            let pic = crate::tests::find(pane.upcast_ref(), &|p: &gtk::Picture| p.is_mapped())
                .expect("video playback produced no frames");
            let texture = pic.paintable().unwrap();
            (pic, texture)
        });
        let stop = Instant::now();
        halt.store(true, Ordering::Relaxed);
        assert!(!cancel.is_cancelled(), "index failed during measurement");
        cancel.cancel();
        if enabled("terminal") {
            assert!(!exited.get(), "terminal exited early");
            fs::write(home.join("stop"), []).unwrap();
        }
        if let Some((play, running)) = &player
            && running.get()
        {
            play.emit_clicked();
        }
        until(|| {
            index.as_ref().is_none_or(thread::JoinHandle::is_finished)
                && archive.as_ref().is_none_or(thread::JoinHandle::is_finished)
                && player.as_ref().is_none_or(|(_, running)| !running.get())
                && (!enabled("terminal") || exited.get())
        });
        row["cancel_us"] = json!(stop.elapsed().as_micros());
        let mut loads = json!({});
        if let Some(worker) = index {
            loads["index"] = worker.join().unwrap().into();
            println!("concurrent build count {}", loads["index"]);
        }
        if let Some(worker) = archive {
            loads["archive"] = worker.join().unwrap().into();
        }
        if enabled("terminal") {
            let lines = fs::read_to_string(home.join("lines"))
                .unwrap()
                .parse::<u64>()
                .unwrap();
            loads["terminal"] = lines.into();
        }
        if player.is_some() {
            row["last_video_age_us"] = json!(
                stop.saturating_duration_since(last_video.get().expect("no painted frame"))
                    .as_micros()
            );
            loads["video"] = shown.get().into();
            row["video_dropped"] = (seconds * 15).saturating_sub(shown.get().into()).into();
        }
        for (name, count) in loads.as_object().unwrap() {
            assert!(count.as_u64().unwrap() > 0, "{name} completed no work");
        }
        media.close();
        let idle = cpu_ms();
        glib::MainContext::default().block_on(glib::timeout_future(Duration::from_secs(4)));
        let settled = cpu_ms();
        glib::MainContext::default().block_on(glib::timeout_future(Duration::from_secs(1)));
        row["settled_cpu_ms"] = (cpu_ms() - settled).into();
        row["idle_cpu_ms"] = (cpu_ms() - idle).into();
        if let Some((pic, texture)) = last_frame {
            assert_eq!(
                pic.paintable().as_ref(),
                Some(&texture),
                "frame changed after cancellation"
            );
        }
        assert!(
            children().is_subset(&existing_children),
            "workload child still running"
        );
        row["longest_stall_us"] = json!(longest.get().as_micros());
        row["mode"] = mode.into();
        row["workloads"] = loads;
        row["read_bytes"] = (after.0 - before.0).into();
        row["write_bytes"] = (after.1 - before.1).into();
    }
}

// VTE's child-exited and Player completion cover their respective workers.
// Check all threads for lingering direct children too. The cgroup harness
// separately detects reparented descendants outside this process tree.
fn children() -> HashSet<u32> {
    let mut result = HashSet::new();
    for task in fs::read_dir("/proc/self/task").unwrap() {
        let path = task.unwrap().path().join("children");
        match fs::read_to_string(path) {
            Ok(ids) => result.extend(ids.split_whitespace().map(|s| s.parse::<u32>().unwrap())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!("could not inspect child processes: {e}"),
        }
    }
    result
}

fn io_bytes() -> (u64, u64) {
    let io = fs::read_to_string("/proc/self/io").unwrap();
    let counter = |key: &str| {
        io.lines()
            .find_map(|line| line.strip_prefix(key))
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    (counter("read_bytes:"), counter("write_bytes:"))
}

#[cfg(feature = "terminal-panel")]
fn terminal(home: &Path, exited: Rc<Cell<bool>>) -> gtk::Widget {
    let widget = crate::terminal::panel::benchmark_terminal(home, &home.join("producer"));
    widget.connect_local("child-exited", false, move |_| {
        exited.set(true);
        None
    });
    widget
}
