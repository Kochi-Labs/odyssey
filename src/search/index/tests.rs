use super::*;
use std::os::unix::fs::symlink;

// Hidden ancestors are intentionally ineligible. Use a visible, private
// fixture directory instead of tempfile's default dot-prefixed name.
fn fixture_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("odyssey-index-")
        .tempdir()
        .unwrap()
}

#[test]
fn index_reuses_small_buffers_and_releases_large_folded_documents() {
    let mut small = String::with_capacity(32 << 10);
    small.push_str("entry");
    let cap = small.capacity();
    recycle_text(&mut small);
    assert!(small.is_empty());
    assert_eq!(small.capacity(), cap);
    let mut large = "x".repeat(RETAINED_TEXT + 1);
    recycle_text(&mut large);
    assert_eq!(large.capacity(), 0);
}

#[test]
fn grouped_exclusions_apply_only_in_the_selected_parent() {
    let dir = fixture_dir();
    let root = dir.path();
    let policy = settings::Policy::parse(
        root,
        &root.join("cache"),
        "a/b/item\na/b/extra/\na/item\nentry",
    )
    .unwrap();
    let nested = root.join("a/b");
    assert!(!policy.include(&nested, "item".as_ref()));
    assert!(!policy.include(&nested, "extra".as_ref()));
    assert!(policy.include(&nested, "entry".as_ref()));
    assert!(policy.include(root, "item".as_ref()));
    assert!(!policy.include(root, "entry".as_ref()));
    assert!(policy.include(&root.join("other"), "item".as_ref()));
    fs::create_dir_all(nested.join("extra/deep")).unwrap();
    assert!(!policy.eligible(&nested.join("extra/deep")));
    assert!(policy.eligible(&nested));
}

#[test]
fn hidden_ancestors_and_private_state_are_excluded() {
    let tmp = fixture_dir();
    let root = tmp.path();
    let hidden = root.join(".private/docs");
    let cache = root.join("cache");
    fs::create_dir_all(&hidden).unwrap();
    let state = root.join("visible-state");
    let journals = state.join("odyssey/local");
    fs::create_dir_all(&journals).unwrap();
    let policy = settings::Policy::parse_with_state(root, &cache, "", state.clone()).unwrap();
    assert!(policy.eligible(root));
    assert!(!policy.eligible(&hidden));
    assert!(!policy.eligible(&journals));
    assert!(!policy.include(&state, std::ffi::OsStr::new("odyssey")));
    assert!(policy.include(&state, std::ffi::OsStr::new("odyssey2")));
}

#[test]
fn index_hints_are_bounded_and_never_hide_new_data() {
    let dir = fixture_dir();
    let root = dir.path().join("root");
    let cache = dir.path().join("cache");
    fs::create_dir_all(root.join("nested")).unwrap();
    let path = root.join("nested/test");
    fs::write(&path, "Straße a[b] \"café\"").unwrap();
    fs::write(root.join("binary"), b"file text\0").unwrap();
    fs::write(root.join(".hidden"), "secret\n").unwrap();
    fs::write(root.join("secret"), "confidential").unwrap();
    symlink(&path, root.join("alias")).unwrap();
    let cancel = gio::Cancellable::new();
    let report = build(&root, &cache, &cancel).unwrap();
    assert_eq!(report.files, 1);
    let version = fs::metadata(&path).unwrap();
    for query in ["STRASSE", "a[b]", "\"café\""] {
        let hints = lookup(&root, &cache, query).unwrap();
        assert!(hints.contains(&version.ino()));
    }
    assert!(lookup(&root, &cache, "ss").is_none());
    assert!(lookup(&root, &cache, "absent").is_none());
    fs::write(&path, "absent, new version").unwrap();
    fs::write(root.join("later"), "absent").unwrap();
    assert_eq!(
        search(&root, &cache, "absent", true),
        search(&root, &cache, "absent", false)
    );
    cancel.cancel();
    assert!(build(&root, &cache, &cancel).is_err());
    assert!(lookup(&root, &cache, "STRASSE").is_some());
    let dir = private_dir(&cache, false).unwrap();
    let orphan = dir.join(format!("{}lost", staging(&dir, &root)));
    fs::write(&orphan, "unfinished").unwrap();
    erase(&root, &cache).unwrap();
    assert!(!orphan.exists());
    assert!(lookup(&root, &cache, "absent").is_none());
    assert_eq!(fs::read_to_string(path).unwrap(), "absent, new version");
}

fn search(root: &Path, cache: &Path, query: &str, indexed: bool) -> Vec<PathBuf> {
    let mut filter = Filter::new(root, query, false).unwrap();
    if indexed {
        filter.hints = lookup(root, cache, query);
    }
    let mut results = Vec::new();
    walk::local(
        root.to_owned(),
        &SearchQuery::new("", Default::default()),
        Some(&mut filter),
        false,
        &gio::Cancellable::new(),
        |paths| {
            results.extend((0..paths.len()).map(|i| paths.get(i).unwrap()));
            true
        },
    );
    results.sort();
    results
}

#[test]
fn missing_postings_do_not_hide_live_matches() {
    let tmp = fixture_dir();
    let root = tmp.path().join("folder");
    let cache = tmp.path().join("cache");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("visible"), "Straße abc").unwrap();
    fs::write(root.join("other"), "STRASSE").unwrap();
    build(&root, &cache, &gio::Cancellable::new()).unwrap();
    let path = database(&private_dir(&cache, false).unwrap(), &root);
    let conn = Connection::open(&path).unwrap();
    conn.execute(
        "DELETE FROM files WHERE inode=?1",
        [fs::metadata(root.join("other")).unwrap().ino() as i64],
    )
    .unwrap();
    drop(conn);
    assert_eq!(lookup(&root, &cache, "STRASSE").unwrap().len(), 1);
    assert_eq!(search(&root, &cache, "STRASSE", true).len(), 2);
    fs::write(&path, b"broken database").unwrap();
    assert_eq!(
        search(&root, &cache, "STRASSE", true),
        search(&root, &cache, "STRASSE", false)
    );
}

#[test]
fn stale_hints_never_publish_hidden_or_replaced_matches() {
    let temp = fixture_dir();
    let root = temp.path().join("docs");
    let cache = temp.path().join("cache");
    fs::create_dir(&root).unwrap();
    for name in ["hidden", "replaced", "linked"] {
        fs::write(root.join(name), "needle").unwrap();
    }
    build(&root, &cache, &gio::Cancellable::new()).unwrap();
    fs::write(root.join(".hidden"), "hidden\n").unwrap();
    fs::rename(root.join("replaced"), temp.path().join("old")).unwrap();
    fs::write(root.join("replaced"), "public").unwrap();
    let outside = temp.path().join("outside");
    fs::rename(root.join("linked"), &outside).unwrap();
    symlink(outside, root.join("linked")).unwrap();
    let new = root.join("new");
    fs::write(&new, "needle").unwrap();
    assert_eq!(lookup(&root, &cache, "needle").unwrap().len(), 3);
    for indexed in [false, true] {
        assert_eq!(
            search(&root, &cache, "needle", indexed),
            std::slice::from_ref(&new)
        );
    }

    // Replacing the root at the same path also invalidates the old hints.
    fs::rename(&root, temp.path().join("detached")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("current"), "needle").unwrap();
    assert!(lookup(&root, &cache, "needle").is_none());
    assert_eq!(
        search(&root, &cache, "needle", true),
        [root.join("current")]
    );
}

#[test]
fn cancellation_after_a_verified_hint_stops_deferred_results() {
    let tmp = fixture_dir();
    let root = tmp.path().join("docs");
    let cache = tmp.path().join("cache");
    fs::create_dir(&root).unwrap();
    let indexed = root.join("indexed");
    fs::write(&indexed, "needle").unwrap();
    build(&root, &cache, &gio::Cancellable::new()).unwrap();
    fs::write(root.join("deferred"), "needle").unwrap();
    let mut filter = Filter::new(&root, "needle", false).unwrap();
    filter.hints = Some(lookup(&root, &cache, "needle").unwrap());
    let cancel = gio::Cancellable::new();
    let mut hits = Vec::new();
    walk::local(
        root.clone(),
        &SearchQuery::new("", Default::default()),
        Some(&mut filter),
        false,
        &cancel,
        |packet| {
            hits.extend((0..packet.len()).map(|i| packet.get(i).unwrap()));
            cancel.cancel();
            true
        },
    );
    assert_eq!(hits, [indexed]);
    assert_eq!(search(&root, &cache, "needle", true).len(), 2);
}

#[test]
fn damaged_policy_never_refreshes_with_empty_exclusions() {
    let tmp = fixture_dir();
    let root = tmp.path().join("docs");
    let cache = tmp.path().join("cache");
    fs::create_dir(&root).unwrap();
    let secret = root.join("private");
    fs::write(&secret, "needle").unwrap();
    let cancel = gio::Cancellable::new();
    build_controlled(&root, &cache, &cancel, Arc::default(), "private").unwrap();
    let db = database(&private_dir(&cache, false).unwrap(), &root);
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute("UPDATE root SET exclusions=?1", ["private\0invalid"])
            .unwrap();
    }
    for truncate in [false, true] {
        if truncate {
            File::options()
                .write(true)
                .open(&db)
                .unwrap()
                .set_len(100)
                .unwrap();
            assert!(lookup(&root, &cache, "needle").is_none());
        }
        let before = fs::read(&db).unwrap();
        let entry = settings::catalog(&cache).unwrap().pop().unwrap();
        assert!(entry.root.is_none());
        assert!(entry.exclusions.is_empty());
        assert!(!entry.can_refresh);
        assert!(build(&root, &cache, &cancel).is_err());
        assert_eq!(fs::read(&db).unwrap(), before);
        // Exclusions restrict saved hints only. Live search remains available.
        for indexed in [false, true] {
            assert_eq!(
                search(&root, &cache, "needle", indexed),
                std::slice::from_ref(&secret)
            );
        }
    }
    erase(&root, &cache).unwrap();
    build_controlled(&root, &cache, &cancel, Arc::default(), "private").unwrap();
    assert!(lookup(&root, &cache, "needle").is_none());
}

#[test]
#[ignore = "set ODYSSEY_INDEX_BENCH=1 for the 64 MiB local search workload"]
fn benchmark_verified_results() {
    if std::env::var("ODYSSEY_INDEX_BENCH").as_deref() != Ok("1") {
        return;
    }
    use std::time::Instant;
    fn resources() -> (i64, i64) {
        let mut r = std::mem::MaybeUninit::<libc::rusage>::uninit();
        // SAFETY: getrusage initializes the supplied buffer on success.
        let r = unsafe {
            assert_eq!(libc::getrusage(libc::RUSAGE_SELF, r.as_mut_ptr()), 0);
            r.assume_init()
        };
        let us = |t: libc::timeval| t.tv_sec * 1_000_000 + t.tv_usec;
        (us(r.ru_utime) + us(r.ru_stime), r.ru_maxrss)
    }
    let tmp = fixture_dir();
    let root = tmp.path().join("corpus");
    let cache = tmp.path().join("cache");
    fs::create_dir(&root).unwrap();
    let body = "regular file contents in this benchmark fixture. ".repeat(1400);
    for i in 0..1024 {
        fs::write(root.join(format!("file{i}")), &body[..65536]).unwrap();
    }
    let last = fs::read_dir(&root).unwrap().last().unwrap().unwrap().path();
    let needle = "unusual-query";
    fs::write(&last, format!("{}{}", needle, &body[needle.len()..65536])).unwrap();
    let before = resources().0;
    let start = Instant::now();
    let report = build(&root, &cache, &gio::Cancellable::new()).unwrap();
    assert_eq!((report.files, report.skipped), (1024, 0));
    let (cpu, peak) = resources();
    println!(
        "build wall_us={} cpu_us={} peak_kib={peak} disk_bytes={}",
        start.elapsed().as_micros(),
        cpu - before,
        report.bytes
    );
    for i in 0..10 {
        for indexed in [i % 2 == 0, i % 2 != 0] {
            let before = resources().0;
            let start = Instant::now();
            let mut filter = Filter::new(&root, needle, false).unwrap();
            if indexed {
                filter.hints = Some(lookup(&root, &cache, needle).unwrap());
            }
            let mut first = None;
            let errors = walk::local(
                root.clone(),
                &SearchQuery::new("", Default::default()),
                Some(&mut filter),
                false,
                &gio::Cancellable::new(),
                |paths| {
                    assert!(first.replace(start.elapsed().as_micros()).is_none());
                    assert_eq!(paths.len(), 1);
                    assert_eq!(paths.get(0).unwrap(), last);
                    true
                },
            );
            assert_eq!(errors, 0);
            let total = start.elapsed().as_micros();
            let (cpu, peak) = resources();
            println!(
                "indexed={indexed} first_us={} wall_us={total} cpu_us={} peak_kib={peak}",
                first.unwrap(),
                cpu - before
            );
        }
    }
}

#[test]
#[ignore = "set ODYSSEY_MIXED_BENCH and optionally ODYSSEY_MIXED_SECONDS on an isolated desktop"]
fn browse_during_index_build() {
    let Ok(mode) = std::env::var("ODYSSEY_MIXED_BENCH") else {
        return;
    };
    if let Some(seconds) = std::env::var_os("ODYSSEY_MIXED_SECONDS") {
        let seconds = seconds.to_str().unwrap().parse::<u64>().unwrap();
        crate::tests::scroll::mixed::run(&mode, seconds, |root, cache, cancel| {
            match build(root, cache, cancel) {
                Ok(report) => {
                    assert_eq!((report.files, report.skipped), (128, 0));
                    assert!(report.bytes > 0);
                    true
                }
                Err(_) if cancel.is_cancelled() => false,
                Err(e) => panic!("index build failed: {e}"),
            }
        });
        return;
    }
    assert!(matches!(mode.as_str(), "idle" | "index"));
    let tmp = fixture_dir();
    let root = tmp.path().join("texts");
    let cache = tmp.path().join("cache");
    let folder = tmp.path().join("browse");
    fs::create_dir(&folder).unwrap();
    for i in 0..100_000 {
        File::create(folder.join(format!("{i:05}.txt"))).unwrap();
    }
    fs::create_dir(&root).unwrap();
    let data = "example words and phrases in a file. ".repeat(1900);
    for i in 0..4096 {
        fs::write(root.join(format!("text{i}")), &data[..65536]).unwrap();
    }
    let worker = crate::tests::scroll::browse(&folder, true, 200, || {
        (mode == "index").then(|| {
            std::thread::spawn(move || {
                let started = std::time::Instant::now();
                let report = build(&root, &cache, &gio::Cancellable::new()).unwrap();
                assert_eq!((report.files, report.skipped), (4096, 0));
                println!(
                    "concurrent build {:.2?}, {} bytes",
                    started.elapsed(),
                    report.bytes
                );
            })
        })
    });
    if let Some(worker) = worker {
        worker.join().unwrap();
    }
}

#[test]
fn cancellation_wakes_paused_build_and_keeps_prior_snapshot() {
    let tmp = fixture_dir();
    let root = tmp.path().join("texts");
    let base = tmp.path().join("cache");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("entry"), "original needle").unwrap();
    build(&root, &base, &gio::Cancellable::new()).unwrap();
    let dir = private_dir(&base, false).unwrap();
    let prefix = staging(&dir, &root);
    let cancel = gio::Cancellable::new();
    let pause = Arc::new(Pause::default());
    pause.set(true);
    std::thread::scope(|scope| {
        let task =
            scope.spawn(|| build_controlled(&root, &base, &cancel, pause.clone(), "").is_err());
        let limit = std::time::Instant::now() + Duration::from_secs(3);
        while !fs::read_dir(&dir).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .as_bytes()
                .starts_with(prefix.as_bytes())
        }) {
            if std::time::Instant::now() > limit {
                cancel.cancel();
                panic!("writer did not stage");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!task.is_finished());
        cancel.cancel();
        assert!(task.join().unwrap());
    });
    assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
    assert!(lookup(&root, &base, "needle").is_some());
}

#[test]
fn overlapping_roots_are_refused_in_both_directions() {
    let tmp = fixture_dir();
    let root = tmp.path().join("docs");
    let nested = root.join("nested");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(&nested).unwrap();
    let cancel = gio::Cancellable::new();
    for (first, second) in [(&root, &nested), (&nested, &root)] {
        build(first, &cache, &cancel).unwrap();
        assert!(build(second, &cache, &cancel).is_err());
        erase(first, &cache).unwrap();
    }
}

#[test]
fn erase_removes_all_database_sidecars_and_only_its_own_files() {
    let tmp = fixture_dir();
    let root = tmp.path().join("docs");
    let cache = tmp.path().join("cache");
    fs::create_dir(&root).unwrap();
    build(&root, &cache, &gio::Cancellable::new()).unwrap();
    let dir = private_dir(&cache, false).unwrap();
    let db = database(&dir, &root);
    for extension in ["sqlite-wal", "sqlite-shm", "sqlite-journal", "sqlite-other"] {
        fs::write(db.with_extension(extension), "test").unwrap();
    }
    erase(&root, &cache).unwrap();
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert!(db.with_extension("sqlite-other").exists());
}

#[test]
fn exclusions_are_persisted_for_rebuild_without_affecting_live_results() {
    let tmp = fixture_dir();
    let root = tmp.path().join("docs");
    let cache = tmp.path().join("cache");
    fs::create_dir_all(root.join("private/subfolder")).unwrap();
    for file in ["private/subfolder/entry", "private-copy", "one file"] {
        fs::write(root.join(file), format!("needle {file}")).unwrap();
    }
    let cancel = gio::Cancellable::new();
    let text = "private\none file";
    let report = build_controlled(&root, &cache, &cancel, Arc::default(), text).unwrap();
    assert_eq!(report.files, 1);
    assert_eq!(lookup(&root, &cache, "needle").unwrap().len(), 1);
    assert_eq!(search(&root, &cache, "needle", true).len(), 3);
    let removed = tmp.path().join("detached");
    fs::rename(&root, removed).unwrap();
    let mut all = settings::catalog(&cache).unwrap();
    assert_eq!(all.len(), 1);
    let entry = all.pop().unwrap();
    assert_eq!(entry.root.as_deref(), Some(root.as_path()));
    assert_eq!(entry.exclusions, text);
    assert_eq!(entry.bytes, report.bytes);
    erase_db(&entry.db, &cache).unwrap();
    assert!(settings::catalog(&cache).unwrap().is_empty());
    for invalid in ["..", "../foo", "/foo", "foo/../bar", ".", "a\0"] {
        assert!(settings::Policy::parse(&root, &cache, invalid).is_none());
    }
}

#[test]
fn busy_or_exhausted_cache_preserves_previous_generation() {
    let tmp = fixture_dir();
    let root = tmp.path().join("docs");
    let cache = tmp.path().join("cache");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("first"), "original").unwrap();
    let cancel = gio::Cancellable::new();
    build(&root, &cache, &cancel).unwrap();
    let dir = private_dir(&cache, false).unwrap();
    let lock = File::open(&dir).unwrap();
    lock.try_lock().unwrap();
    assert!(build(&root, &cache, &cancel).is_err());
    assert!(erase(&root, &cache).is_err());
    drop(lock);
    let sparse = File::create(dir.join("unrelated")).unwrap();
    sparse.set_len(BUDGET).unwrap();
    assert!(build(&root, &cache, &cancel).is_err());
    assert!(lookup(&root, &cache, "original").is_some());
    // New exclusions are a privacy boundary, even if rebuilding fails.
    assert!(build_controlled(&root, &cache, &cancel, Arc::default(), "first").is_err());
    assert!(lookup(&root, &cache, "original").is_none());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn space_and_pressure_budgets_use_independent_limits() {
    assert_eq!(allowance(RESERVE - 1, 0), 0);
    assert_eq!(allowance(RESERVE + 15, 42), 15);
    assert_eq!(allowance(RESERVE + BUDGET, 42), BUDGET - 42);
    assert_eq!(allowance(u64::MAX, BUDGET + 1), 0);
    assert!(resources::busy("some avg10=52.2 avg60=0.02 total=9"));
    assert!(!resources::busy("some avg10=1.0 avg60=99.99 total=9"));
    assert!(!resources::busy("invalid"));
}
