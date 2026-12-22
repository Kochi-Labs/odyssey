//! Alternate private GTK test processes. Keep each raw event series so a
//! missing frame, skipped fixture or incomplete child cannot pass as a win.
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::PathBuf,
    process::{Command, ExitCode},
};

const TEST: &str = "search::index::tests::browse_during_index_build";
const EVENTS: usize = 200;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn summarize(mut row: Value) -> Result<Value> {
    if row["rows"] != 100_000
        || row["peak_rss_kib"].as_u64().unwrap_or_default() == 0
        || !row["cpu_ms"].as_f64().is_some_and(|cpu| cpu > 0.)
    {
        return Err("missing workload or CPU sample".into());
    }
    let events = row["frames_us"].as_array().ok_or("missing timestamps")?;
    if events.len() != EVENTS {
        return Err("incomplete event series".into());
    }
    let mut last = 0;
    let mut values = Vec::with_capacity(EVENTS);
    for (i, event) in events.iter().enumerate() {
        if event[0] != i + 1 {
            return Err("missing or repeated frame".into());
        }
        let input = event[1].as_u64().ok_or("missing input timestamp")?;
        let delay = event[2].as_u64().ok_or("missing frame latency")?;
        if input < last || delay == 0 {
            return Err("invalid timestamp ordering".into());
        }
        last = input.checked_add(delay).ok_or("timestamp overflow")?;
        values.push(delay);
    }
    if row["elapsed_us"]
        .as_u64()
        .is_none_or(|elapsed| elapsed < last)
    {
        return Err("paint after end of measurement".into());
    }
    values.sort_unstable();
    for percent in [50, 95, 99, 100] {
        let n = (EVENTS * percent).div_ceil(100) - 1;
        row[format!("p{percent}_us")] = json!(values[n]);
    }
    Ok(row)
}

fn parse(stdout: &str, index: bool) -> Result<Value> {
    let mut rows = stdout
        .lines()
        .filter_map(|s| s.split_once("ODYSSEY_SCROLL ").map(|(_, raw)| raw));
    let row = rows.next().ok_or("test skipped or no measured frames")?;
    if rows.next().is_some()
        || !stdout.contains("test result: ok. 1 passed;")
        || stdout
            .lines()
            .any(|line| line.contains("concurrent build "))
            != index
    {
        return Err("ambiguous or incomplete run".into());
    }
    summarize(serde_json::from_str(row)?)
}

const LOADS: [&str; 4] = ["index", "video", "terminal", "archive"];

fn workload_complete(row: &Value, mode: &str, seconds: u64) -> bool {
    let Some(loads) = row["workloads"].as_object() else {
        return false;
    };
    let mut expected = LOADS
        .into_iter()
        .filter(|name| mode == "mixed" || *name == mode);
    row["mode"] == mode
        && loads.len() == expected.clone().count()
        && expected.all(|name| {
            let Some(n) = loads.get(name).and_then(Value::as_u64) else {
                return false;
            };
            match name {
                // Allow a short decoder startup, but reject frozen posters
                // and partial clips even when the last texture stays mapped.
                "video" => {
                    let frames = seconds * 15;
                    n >= frames.saturating_sub((frames / 20).max(4))
                        && n <= frames
                        && row["video_dropped"].as_u64() == Some(frames - n)
                        && row["last_video_age_us"]
                            .as_u64()
                            .is_some_and(|age| age < 250_000)
                }
                "terminal" => n.abs_diff(seconds * 100) <= (seconds * 2).max(10),
                _ => n > 0,
            }
        })
        && row["elapsed_us"]
            .as_u64()
            .is_some_and(|elapsed| elapsed >= seconds * 995_000)
        && row["idle_cpu_ms"].as_f64().is_some_and(|cpu| cpu >= 0.)
        && row["settled_cpu_ms"].as_f64().is_some_and(|cpu| cpu >= 0.)
        && ["cancel_us", "longest_stall_us", "read_bytes", "write_bytes"]
            .iter()
            .all(|&k| row[k].is_u64())
}

fn idle_recovered(settled: [f64; 2]) -> bool {
    // Final second of the five-second cooldown, allowing one 10 ms tick.
    settled[1] <= settled[0] + 10.
}

fn scope_report(stderr: &str) -> Result<Value> {
    let mut reports = stderr
        .lines()
        .filter_map(|s| s.strip_prefix("ODYSSEY_SCOPE "));
    let report: Value = serde_json::from_str(reports.next().ok_or("no cgroup data")?)?;
    if reports.next().is_some()
        || report["remaining"] != 0
        || report["exit"] != 0
        || ["cpu_us", "memory_peak_bytes", "samples"]
            .iter()
            .any(|&k| report[k].as_u64().unwrap_or_default() == 0)
    {
        return Err("incomplete cgroup report".into());
    }
    Ok(report)
}

fn main() -> Result<ExitCode> {
    let mut args = env::args_os().skip(1);
    let bin = PathBuf::from(
        args.next()
            .ok_or("usage: bench-workflows TEST_BINARY NEW.jsonl [pairs] [index|video|terminal|archive|mixed] [seconds]")?,
    )
    .canonicalize()?;
    let destination = args.next().ok_or("expected new JSONL file")?;
    let pairs = args
        .next()
        .map_or(Ok(10), |v| v.to_string_lossy().parse::<usize>())?;
    let workload = args
        .next()
        .map(|v| v.into_string())
        .transpose()
        .map_err(|_| "invalid workload")?;
    let seconds = args
        .next()
        .map_or(Ok(60), |v| v.to_string_lossy().parse::<u64>())?;
    if workload
        .as_deref()
        .is_some_and(|m| m != "mixed" && !LOADS.contains(&m))
        || !(1..=60).contains(&seconds)
    {
        return Err("invalid workload or duration".into());
    }
    let scope = env::var("ODYSSEY_BENCH_SCOPE").as_deref() == Ok("1");
    if args.next().is_some() || !(1..=100).contains(&pairs) {
        return Err("expected 1–100 pairs".into());
    }
    let id =
        gtk::glib::compute_checksum_for_data(gtk::glib::ChecksumType::Sha256, &fs::read(&bin)?)
            .ok_or("missing binary digest")?;
    let mut log = fs::File::create_new(destination)?;
    let mut failed = false;
    for pair in 1..=pairs {
        let mut p95 = [0; 2];
        let mut settled = [0.; 2];
        for index in [pair % 2 == 0, pair % 2 != 0] {
            let mode = if index {
                workload.as_deref().unwrap_or("index")
            } else {
                "idle"
            };
            let profile = tempfile::tempdir()?;
            let mut command = if scope {
                let mut c = Command::new(
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/measure-scope.sh"),
                );
                c.arg(&bin);
                c
            } else {
                Command::new(&bin)
            };
            command.env_remove("ODYSSEY_MIXED_SECONDS");
            if workload.is_some() {
                command.env("ODYSSEY_MIXED_SECONDS", seconds.to_string());
            }
            for key in [
                "HOME",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "XDG_STATE_HOME",
            ] {
                let dir = profile.path().join(key);
                fs::create_dir(&dir)?;
                command.env(key, &dir);
            }
            let output = command
                .args([
                    TEST,
                    "--exact",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("ODYSSEY_MIXED_BENCH", mode)
                .env("LC_ALL", "C.UTF-8")
                .env_remove("LANGUAGE")
                .env_remove("ODYSSEY_FRAME_LOG")
                .output()?;
            if !output.status.success() {
                io::stderr().write_all(&output.stderr)?;
                return Err(format!("{mode} test failed with {}", output.status).into());
            }
            let mut row = parse(
                std::str::from_utf8(&output.stdout)?,
                matches!(mode, "mixed" | "index"),
            )?;
            if workload.is_some() {
                if !workload_complete(&row, mode, seconds) {
                    return Err(format!("incomplete {mode} workload").into());
                }
                failed |= row["longest_stall_us"].as_u64().unwrap() > 100_000;
                settled[usize::from(index)] = row["settled_cpu_ms"].as_f64().unwrap();
            }
            if scope {
                let metrics = scope_report(std::str::from_utf8(&output.stderr)?)?;
                if workload.is_some() && seconds == 60 {
                    failed |= metrics["cpu_us"].as_u64().unwrap() > 120_000_000
                        || metrics["memory_peak_bytes"].as_u64().unwrap() > 512 * 1024 * 1024;
                }
                row["scope"] = metrics;
            }
            row["mode"] = json!(mode);
            row["pair"] = json!(pair);
            row["test_binary_sha256"] = json!(id.as_str());
            writeln!(log, "{row}")?;
            p95[usize::from(index)] = row["p95_us"].as_u64().unwrap();
            failed |= row["p100_us"].as_u64().unwrap() > 100_000;
            println!(
                "{pair} {mode}  p95 {} µs  worst {} µs  CPU {} ms  peak RSS {} KiB",
                row["p95_us"], row["p100_us"], row["cpu_ms"], row["peak_rss_kib"]
            );
        }
        failed |=
            !idle_recovered(settled) || p95[1] > 50_000 || p95[1] > p95[0].saturating_add(20_000);
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Value {
        let frames: Vec<_> = (0..EVENTS).map(|i| [i + 1, i * 1000, i + 1]).collect();
        json!({"rows":100000,"frames_us":frames,"cpu_ms":120.0,"peak_rss_kib":1000,"elapsed_us":200000})
    }
    #[test]
    fn scoped_runs_require_process_exit_and_kernel_counters() {
        let valid = r#"ODYSSEY_SCOPE {"cpu_us":1,"memory_peak_bytes":1,"samples":12,"remaining":0,"exit":0}"#;
        assert!(scope_report(valid).is_ok());
        assert!(scope_report(&valid.replace("remaining\":0", "remaining\":1")).is_err());
        assert!(scope_report(&format!("{valid}\n{valid}")).is_err());
        assert!(scope_report("").is_err());
    }

    #[test]
    fn missing_memory_and_incomplete_loads_are_not_successes() {
        let mut row = fixture();
        row["peak_rss_kib"] = Value::Null;
        assert!(summarize(row).is_err());
        let mut row = json!({"mode":"mixed","workloads":{"index":1,"video":898,"archive":2,"terminal":6000},"last_video_age_us":60000,"video_dropped":2,"settled_cpu_ms":0.1,"elapsed_us":60000000,"cancel_us":20,"idle_cpu_ms":0.5,"longest_stall_us":1500,"read_bytes":0,"write_bytes":0});
        assert!(workload_complete(&row, "mixed", 60));
        assert!(!workload_complete(&row, "idle", 60));
        row["workloads"]["video"] = json!(100);
        row["video_dropped"] = json!(800);
        assert!(!workload_complete(&row, "mixed", 60));
        row["workloads"]["video"] = json!(898);
        row["video_dropped"] = json!(2);
        row["last_video_age_us"] = json!(500000);
        assert!(!workload_complete(&row, "mixed", 60));
        row["last_video_age_us"] = json!(60000);
        row["workloads"]["terminal"] = json!(1);
        assert!(!workload_complete(&row, "mixed", 60));
        row["workloads"]["terminal"] = json!(6000);
        row["elapsed_us"] = json!(1000000);
        assert!(!workload_complete(&row, "mixed", 60));
    }

    #[test]
    fn rejects_a_busy_worker_after_cooldown() {
        assert!(idle_recovered([1., 2.]));
        assert!(!idle_recovered([1., 100.]));
    }

    #[test]
    fn reports_nearest_rank_and_includes_slow_paints() {
        let mut row = fixture();
        row["frames_us"][199][2] = json!(120000);
        row["elapsed_us"] = json!(320000);
        let summary = summarize(row).unwrap();
        assert_eq!(summary["p95_us"], 190);
        assert_eq!(summary["p100_us"], 120000);
    }
    #[test]
    fn rejects_missing_repeated_or_overlapping_frames() {
        for (i, val) in [(0, json!(7)), (1, json!(2)), (2, Value::Null)] {
            let mut row = fixture();
            row["frames_us"][10][i] = val;
            assert!(summarize(row).is_err());
        }
        let mut row = fixture();
        row["frames_us"].as_array_mut().unwrap().pop();
        assert!(summarize(row).is_err());
    }
    #[test]
    fn rejects_wrong_mode_skipped_and_early_exit() {
        let partial = format!("test example ... ODYSSEY_SCROLL {}\n", fixture());
        assert!(parse(&partial, false).is_err());
        let full = format!("{partial}test result: ok. 1 passed;");
        assert!(parse(&full, false).is_ok());
        assert!(parse(&full, true).is_err());
        assert!(parse("test result: ok. 0 passed;", false).is_err());
        assert!(parse(&format!("concurrent build 1s, 512 bytes\n{full}"), true).is_ok());
    }
}
