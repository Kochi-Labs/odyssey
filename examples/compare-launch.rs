//! Build both examples with `cargo build --release --example smoke-linux --example compare-launch`.
//! Run `target/release/examples/compare-launch BEFORE AFTER --ready-desktop --output pairs.jsonl`.
use gtk::glib;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    num::NonZeroU32,
    path::PathBuf,
    process::{Command, ExitCode, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[path = "compare-launch/assessment.rs"]
mod assessment;
#[path = "compare-launch/context.rs"]
mod context;
#[path = "compare-launch/evidence.rs"]
mod evidence;
#[path = "compare-launch/million.rs"]
mod million;

const HELP: &str = "compare-launch [--battery] --million BINARY  (five launches, JSON lines to stdout)
compare-launch --write-context NEW.json BASE_MANIFEST BASELINE NEW_MANIFEST CANDIDATE
    --host NAME --session NAME --filesystem NAME --package NAME --features NAME --cache NAME --thermal-policy NAME
compare-launch --assess CONTROL1.jsonl CONTROL2.jsonl TRIAL.jsonl
compare-launch --assess-power AC1 AC2 AC_TRIAL BATTERY1 BATTERY2 BATTERY_TRIAL
compare-launch BASELINE CANDIDATE --context RUN.json --ready-desktop --pairs 30 --output NEW.jsonl
compare-launch BASELINE CANDIDATE --output NEW.jsonl
    [--ready-desktop] [--battery] [--pairs 20] [--max-load-ms N] [--max-cpu-ms N]
    [--max-settled-cpu-ms N] [--max-rss-mib N] [--max-p95-ms N] [--time-pct 10] [--cpu-pct 10] [--rss-pct 2]

Alternate launches of 1,000 and 100,000 files. --battery requires discharge.
Limits are exclusive for every launch and for median CPU and RSS per folder size.
Exit codes: 0 passed screening only, 1 missed budget or regression, 2 incomplete comparison.";
const LOAD: &str = "launch_to_observed_count_ms";
const CPU: &str = "launch_cpu_ms";
const SETTLED: &str = "settled_cpu_ms";
const RSS: &str = "resident_mib";
const PEAK: &str = "peak_resident_mib";
const NAV_PEAK: &str = "navigation_peak_resident_mib";
const MEMORY: [&str; 6] = [
    NAV_PEAK,
    RSS,
    PEAK,
    "navigation_resident_mib",
    "post_scroll_resident_mib",
    "return_resident_mib",
];
const TIMES: [&str; 4] = [
    LOAD,
    "launch_to_first_populated_frame_ms",
    "navigation_to_observed_count_ms",
    "navigation_to_first_populated_frame_ms",
];

struct Options {
    binaries: [PathBuf; 2],
    output: PathBuf,
    context: Option<Value>,
    ready: bool,
    battery: bool,
    pairs: NonZeroU32,
    max_p95: Option<NonZeroU32>,
    max_load: Option<NonZeroU32>,
    max_cpu: Option<NonZeroU32>,
    max_settled: Option<NonZeroU32>,
    max_rss: Option<NonZeroU32>,
    time_pct: f64,
    cpu_pct: f64,
    rss_pct: f64,
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<Option<Options>> {
    let mut binaries = Vec::new();
    let mut output = None;
    let mut context = None;
    let mut ready = false;
    let mut max_p95 = None;
    let mut max_settled = None;
    let mut battery = false;
    let mut pairs = NonZeroU32::new(20).unwrap();
    let (mut max_load, mut max_cpu, mut max_rss) = (None, None, None);
    let (mut time_pct, mut cpu_pct, mut rss_pct) = (10.0_f64, 10., 2.);
    while let Some(arg) = args.next() {
        let mut number = || -> Result<String> {
            Ok(args
                .next()
                .ok_or("missing number")?
                .into_string()
                .map_err(|_| "invalid number")?)
        };
        match arg.to_str() {
            Some("--help" | "-h") => return Ok(None),
            Some("--ready-desktop") => ready = true,
            Some("--context") => {
                let path = args.next().ok_or("missing context path")?;
                context = Some(serde_json::from_slice(&fs::read(path)?)?);
            }
            Some("--battery") => battery = true,
            Some("--pairs") => pairs = number()?.parse()?,
            Some("--max-p95-ms") => max_p95 = Some(number()?.parse()?),
            Some("--max-load-ms") => max_load = Some(number()?.parse()?),
            Some("--max-settled-cpu-ms") => max_settled = Some(number()?.parse()?),
            Some("--max-cpu-ms") => max_cpu = Some(number()?.parse()?),
            Some("--max-rss-mib") => max_rss = Some(number()?.parse()?),
            Some("--time-pct") => time_pct = number()?.parse()?,
            Some("--cpu-pct") => cpu_pct = number()?.parse()?,
            Some("--rss-pct") => rss_pct = number()?.parse()?,
            Some("--output") => {
                output = Some(PathBuf::from(args.next().ok_or("missing output path")?))
            }
            Some(s) if s.starts_with('-') => return Err(format!("unknown option {s}").into()),
            _ => binaries.push(PathBuf::from(arg)),
        }
    }
    for pct in [time_pct, cpu_pct, rss_pct] {
        if !pct.is_finite() || pct < 0. {
            return Err("expected finite nonnegative percentages".into());
        }
    }
    Ok(Some(Options {
        binaries: binaries.try_into().map_err(|_| HELP)?,
        output: output.ok_or(HELP)?,
        context,
        ready,
        battery,
        pairs,
        max_p95,
        max_load,
        max_cpu,
        max_settled,
        max_rss,
        time_pct,
        cpu_pct,
        rss_pct,
    }))
}

#[path = "support/power.rs"]
mod supply;
use supply::power;

type PowerProfile = BTreeMap<String, String>;

fn check_power(profile: &PowerProfile, battery: bool) -> Result<()> {
    let discharging = profile
        .iter()
        .any(|(path, value)| path.rsplit('/').next() == Some("status") && value == "Discharging");
    let connected = profile.iter().any(|(path, value)| {
        (path.rsplit('/').next() == Some("online") && value != "0") || value == "Charging"
    });
    if battery && (!discharging || connected) {
        return Err("battery run requires discharge with mains disconnected".into());
    }
    Ok(())
}

// Keep the evidence for a failed launch, including a missing final power sample.
fn observe(
    profile: &PowerProfile,
    mut power: impl FnMut() -> io::Result<PowerProfile>,
    launch: impl FnOnce() -> Result<Value>,
    verify: impl FnOnce(&Value) -> Result<()>,
) -> (Value, Result<()>) {
    let mut start = None;
    let mut end = None;
    let mut row = json!({});
    let status: Result<()> = (|| {
        start = Some(power()?);
        if start.as_ref() != Some(profile) {
            return Err("power profile changed before launch".into());
        }
        let observation = launch().and_then(|sample| {
            if !sample.is_object() {
                return Err("expected a smoke-linux JSON object".into());
            }
            row = sample;
            Ok(())
        });
        match (observation, power()) {
            (Err(launch), Err(sample)) => {
                return Err(format!("{launch}. Final power sample failed: {sample}").into());
            }
            (result, sample) => {
                end = Some(sample?);
                result?;
            }
        }
        if end.as_ref() != Some(profile) {
            return Err("power profile changed during launch".into());
        }
        verify(&row)
    })();
    row["start"] = json!(start);
    row["end"] = json!(end);
    row["outcome"] = json!(if status.is_ok() { "valid" } else { "excluded" });
    row["reason"] = json!(status.as_ref().err().map(ToString::to_string));
    (row, status)
}

fn validate(
    row: &Value,
    files: u32,
    hash: &str,
    ready: bool,
    hz: u32,
    fixture: &str,
) -> Result<()> {
    let expected = json!({
        "application": "Odyssey", "fixture_source": fixture,
        "visible_files": files, "observed_count_label": format!("{files} items"),
        "binary_sha256": hash, "ready_desktop": ready, "ticks_per_second": hz, "idle_cpu_ticks": 0
    });
    for (key, value) in expected.as_object().unwrap() {
        if row.get(key) != Some(value) {
            return Err(format!("expected {key}={value}, got {}", row[key]).into());
        }
    }
    if row["binary_bytes"].as_u64().is_none_or(|bytes| bytes == 0) {
        return Err("missing executable size".into());
    }
    for key in TIMES
        .into_iter()
        .chain(MEMORY)
        .chain([CPU, SETTLED, "idle_window_s"])
    {
        if !row[key].as_f64().is_some_and(|v| v.is_finite() && v > 0.) {
            return Err(format!("invalid {key}={}", row[key]).into());
        }
    }
    let metric = |key: &str| row[key].as_f64().unwrap();
    if metric(SETTLED) < metric(CPU)
        || metric(PEAK) < metric(RSS)
        || metric("idle_window_s") < 3.
        || MEMORY.iter().any(|key| metric(key) > metric(NAV_PEAK))
    {
        return Err("inconsistent CPU or memory counters or incomplete idle sample".into());
    }
    Ok(())
}

// Keep exact page differences visible when replaying a log with rounded MiB.
fn measurement(row: &Value, key: &str) -> f64 {
    let bytes = match key {
        RSS => row["resident_bytes"].as_u64(),
        PEAK => row["peak_resident_bytes"].as_u64(),
        _ => None,
    };
    bytes.map_or_else(|| row[key].as_f64().unwrap(), |b| b as f64 / 1_048_576.)
}

fn median(rows: &[Value], key: &str) -> f64 {
    let mut values: Vec<_> = rows.iter().map(|r| measurement(r, key)).collect();
    values.sort_unstable_by(f64::total_cmp);
    let n = values.len();
    values[(n - 1) / 2].midpoint(values[n / 2])
}

// Nearest rank. With fewer than 20 observations p95 is the maximum.
fn p95(rows: &[Value], key: &str) -> f64 {
    let mut values: Vec<_> = rows.iter().map(|r| measurement(r, key)).collect();
    let index = values.len() - 1 - values.len() / 20;
    *values.select_nth_unstable_by(index, f64::total_cmp).1
}

// Compare arm percentiles, not the percentile of paired differences. A slow
// tail can hide behind a stable median even in a carefully paired run.
fn tail_over_budget(files: u32, arms: &[Vec<Value>; 2], key: &str, pct: f64, floor: f64) -> bool {
    let [base, new] = arms;
    if base.len() < 20 {
        return false;
    }
    let before = p95(base, key);
    let after = p95(new, key);
    let limit = before + (before * pct / 100.).max(floor);
    let missed = after > limit;
    let verdict = if missed { " REGRESSION" } else { "" };
    println!("{files} {key} p95 {before:.4} -> {after:.4} (limit {limit:.4}){verdict}");
    missed
}

fn compare(opts: &Options, files: u32, arms: &[Vec<Value>; 2], hz: u32) -> bool {
    let [base, new] = arms;
    let mut failed = false;
    let tick = (1000. / f64::from(hz)).max(10.);
    println!(
        "{files} executable bytes {} -> {}",
        base[0]["binary_bytes"], new[0]["binary_bytes"]
    );
    println!(
        "{files} p95 count {:.2} -> {:.2} ms",
        p95(base, LOAD),
        p95(new, LOAD)
    );
    if base.len() < 20 {
        println!("{files} relative p95 screen requires at least 20 pairs");
    }
    for key in TIMES.into_iter().chain([CPU, SETTLED]).chain(MEMORY) {
        let (pct, floor) = match key {
            CPU | SETTLED => (opts.cpu_pct, tick),
            _ if MEMORY.contains(&key) => (opts.rss_pct, 0.),
            _ => (opts.time_pct, 0.),
        };
        let before = median(base, key);
        let after = median(new, key);
        let limit = before + (before * pct / 100.).max(floor);
        let paired = evidence::interval(base, new, key);
        let regression = after > limit || paired.is_some_and(|(lo, _)| lo > 0.);
        let verdict = if regression { " REGRESSION" } else { "" };
        let range = paired.map_or_else(
            || "too few pairs".into(),
            |(lo, hi)| format!("[{lo:+.4}, {hi:+.4}]"),
        );
        println!(
            "{files} {key} median {before:.2} -> {after:.2} (limit {limit:.2}) paired delta {range}{verdict}"
        );
        failed |= regression;
        failed |= tail_over_budget(files, arms, key, pct, floor);
    }
    for (i, row) in new.iter().enumerate() {
        let elapsed = row[LOAD].as_f64().unwrap();
        if let Some(max) = opts.max_load
            && elapsed >= f64::from(max.get())
        {
            println!(
                "{files} candidate pair {} missed load target at {elapsed:.2} ms",
                i + 1
            );
        }
    }
    let slowest = new
        .iter()
        .map(|r| r[LOAD].as_f64().unwrap())
        .fold(0., f64::max);
    for (label, value, budget, unit) in [
        ("candidate p95", p95(new, LOAD), opts.max_p95, "ms"),
        ("slowest candidate", slowest, opts.max_load, "ms"),
        ("candidate median CPU", median(new, CPU), opts.max_cpu, "ms"),
        (
            "candidate median settled CPU",
            median(new, SETTLED),
            opts.max_settled,
            "ms",
        ),
        (
            "candidate median RSS",
            median(new, RSS),
            opts.max_rss,
            "MiB",
        ),
    ] {
        if let Some(limit) = budget {
            let missed = value >= f64::from(limit.get());
            let verdict = if missed { " MISSED" } else { "" };
            println!("{files} {label} {value:.2} {unit} (target < {limit} {unit}){verdict}");
            failed |= missed;
        }
    }
    failed
}

fn ticks_per_second() -> Result<u32> {
    let clock = Command::new("getconf").arg("CLK_TCK").output()?;
    if !clock.status.success() {
        return Err("getconf CLK_TCK failed".into());
    }
    Ok(std::str::from_utf8(&clock.stdout)?
        .trim()
        .parse::<NonZeroU32>()?
        .get())
}

fn benchmark(opts: Options) -> Result<ExitCode> {
    let smoke = env::current_exe()?.with_file_name("smoke-linux");
    let hz = ticks_per_second()?;
    let [before, after] = opts.binaries.each_ref().map(context::digest);
    let hashes = [before?, after?];
    if let Some(context) = &opts.context {
        assessment::check_context(context, [&hashes[0], &hashes[1]])?;
        if !opts.ready || opts.pairs.get() != 30 {
            return Err("controlled series requires --ready-desktop --pairs 30".into());
        }
        for (path, field) in [
            (smoke.clone(), "smoke_sha256"),
            (env::current_exe()?, "harness_sha256"),
        ] {
            let hash = context::digest(path)?;
            if context[field] != hash.as_str() {
                return Err(format!("incorrect {field}").into());
            }
        }
    }
    let log = fs::File::create_new(&opts.output)?;
    collect(&opts, hz, &hashes, log, power, |files, arm| {
        let mut cmd = Command::new(&smoke);
        cmd.arg("--files")
            .arg(files.to_string())
            .arg("--navigation");
        if opts.ready {
            cmd.arg("--ready-desktop");
        }
        let output = cmd
            .arg(&opts.binaries[arm])
            .stderr(Stdio::inherit())
            .output()?;
        if !output.status.success() {
            return Err(format!("smoke-linux failed ({})", output.status).into());
        }
        Ok(serde_json::from_slice(&output.stdout)?)
    })
}

fn collect(
    opts: &Options,
    hz: u32,
    hashes: &[glib::GString; 2],
    mut log: impl Write,
    mut power: impl FnMut() -> io::Result<PowerProfile>,
    mut launch: impl FnMut(u32, usize) -> Result<Value>,
) -> Result<ExitCode> {
    let profile = power()?;
    check_power(&profile, opts.battery)?;
    let mut failed = false;
    let series = glib::uuid_string_random();
    for files in [1000, 100000] {
        let mut order = [0usize; 30];
        if opts.context.is_some() {
            order[15..].fill(1);
            for i in (1..30).rev() {
                order.swap(i, glib::random_int_range(0, i as i32 + 1) as usize);
            }
        }
        let corpus = evidence::corpus(files);
        let mut samples = [Vec::new(), Vec::new()];
        for pair in 1..=opts.pairs.get() {
            let first = if opts.context.is_some() {
                order[pair as usize - 1]
            } else {
                (pair as usize - 1) % 2
            };
            for (position, arm) in [first, 1 - first].into_iter().enumerate() {
                let (mut row, status) = observe(
                    &profile,
                    &mut power,
                    || launch(files, arm),
                    |row| validate(row, files, &hashes[arm], opts.ready, hz, "generated"),
                );
                row["schema"] = json!(1);
                row["series"] = json!(series.as_str());
                row["context"] = json!(opts.context);
                row["task"] = json!("launch-navigation");
                row["corpus_sha256"] = json!(corpus);
                row["order"] = json!(position + 1);
                row["arm"] = json!(["baseline", "candidate"][arm]);
                row["pair"] = json!(pair);
                writeln!(log, "{row}")?;
                status?;
                samples[arm].push(row);
            }
        }
        failed |= compare(opts, files, &samples, hz);
    }
    println!("Launch screen only. Release assessment requires independent controls.");
    Ok(ExitCode::from(u8::from(failed)))
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("comparison incomplete: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let [mode, rest @ ..] = args.as_slice()
        && mode == "--write-context"
    {
        return context::write(rest, &env::current_exe()?);
    }
    if let [mode, a, b, trial] = args.as_slice()
        && mode == "--assess"
    {
        return assessment::run([a, b, trial]);
    }
    if let [mode, a, b, trial, c, d, mobile] = args.as_slice()
        && mode == "--assess-power"
    {
        return assessment::both([a, b, trial], [c, d, mobile]);
    }
    if let Some((binary, battery)) = million::arguments(&args) {
        return million::run(binary, battery);
    }
    options(args.into_iter()).and_then(|opts| match opts {
        Some(opts) => benchmark(opts),
        None => {
            println!("{HELP}");
            Ok(ExitCode::SUCCESS)
        }
    })
}

#[cfg(test)]
#[path = "compare-launch/tests.rs"]
mod tests;
