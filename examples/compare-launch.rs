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
#[path = "compare-launch/million.rs"]
mod million;

const HELP: &str = "compare-launch --million BINARY  (five launches, JSON lines to stdout)
compare-launch BASELINE CANDIDATE --output NEW.jsonl
    [--ready-desktop] [--battery] [--pairs 10] [--max-load-ms N] [--max-cpu-ms N]
    [--max-settled-cpu-ms N] [--max-rss-mib N] [--max-p95-ms N] [--time-pct 10] [--cpu-pct 10] [--rss-pct 2]

Alternate launches of 1,000 and 100,000 files. --battery requires discharge.
Limits are exclusive for every launch and for median CPU and RSS per folder size.
Exit codes: 0 passed, 1 missed budget or regression, 2 incomplete comparison.";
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
    let mut ready = false;
    let mut max_p95 = None;
    let mut max_settled = None;
    let mut battery = false;
    let mut pairs = NonZeroU32::new(10).unwrap();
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

fn median(rows: &[Value], key: &str) -> f64 {
    let mut values: Vec<_> = rows.iter().map(|r| r[key].as_f64().unwrap()).collect();
    values.sort_unstable_by(f64::total_cmp);
    let n = values.len();
    values[(n - 1) / 2].midpoint(values[n / 2])
}

// Nearest rank. With fewer than 20 observations p95 is the maximum.
fn p95(rows: &[Value]) -> f64 {
    let mut values: Vec<_> = rows.iter().map(|r| r[LOAD].as_f64().unwrap()).collect();
    let index = values.len() - 1 - values.len() / 20;
    *values.select_nth_unstable_by(index, f64::total_cmp).1
}

fn compare(opts: &Options, files: u32, [base, new]: &[Vec<Value>; 2], hz: u32) -> bool {
    let mut failed = false;
    let tick = (1000. / f64::from(hz)).max(10.);
    println!(
        "{files} executable bytes {} -> {}",
        base[0]["binary_bytes"], new[0]["binary_bytes"]
    );
    println!("{files} p95 count {:.2} -> {:.2} ms", p95(base), p95(new));
    for key in TIMES.into_iter().chain([CPU, SETTLED]).chain(MEMORY) {
        let (pct, floor) = match key {
            CPU | SETTLED => (opts.cpu_pct, tick),
            _ if MEMORY.contains(&key) => (opts.rss_pct, 0.),
            _ => (opts.time_pct, 0.),
        };
        let before = median(base, key);
        let after = median(new, key);
        let limit = before + (before * pct / 100.).max(floor);
        let verdict = if after > limit { " REGRESSION" } else { "" };
        println!("{files} {key} median {before:.2} -> {after:.2} (limit {limit:.2}){verdict}");
        failed |= after > limit;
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
        ("candidate p95", p95(new), opts.max_p95, "ms"),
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
    let [before, after] = opts.binaries.each_ref().map(|path| -> Result<_> {
        Ok(
            glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &fs::read(path)?)
                .ok_or("SHA256 unavailable")?,
        )
    });
    let hashes = [before?, after?];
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
    mut power: impl FnMut() -> io::Result<BTreeMap<String, String>>,
    mut launch: impl FnMut(u32, usize) -> Result<Value>,
) -> Result<ExitCode> {
    let profile = power()?;
    if opts.battery
        && (!profile.values().any(|value| value == "Discharging")
            || profile.iter().any(|(path, value)| {
                (path.ends_with("/online") && value != "0") || value == "Charging"
            }))
    {
        return Err("battery run requires discharge with mains disconnected".into());
    }
    let mut failed = false;
    for files in [1000, 100000] {
        let mut samples = [Vec::new(), Vec::new()];
        for pair in 1..=opts.pairs.get() {
            for arm in if pair % 2 == 1 { [0, 1] } else { [1, 0] } {
                let start = power()?;
                if start != profile {
                    return Err("power profile changed before launch".into());
                }
                let mut row = launch(files, arm)?;
                let end = power()?;
                if !row.is_object() {
                    return Err("expected a smoke-linux JSON object".into());
                }
                row["arm"] = json!(["baseline", "candidate"][arm]);
                row["pair"] = json!(pair);
                row["start"] = json!(start);
                row["end"] = json!(end);
                writeln!(log, "{row}")?;
                if end != profile {
                    return Err("power profile changed during launch".into());
                }
                validate(&row, files, &hashes[arm], opts.ready, hz, "generated")?;
                samples[arm].push(row);
            }
        }
        failed |= compare(opts, files, &samples, hz);
    }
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
    if let [mode, binary] = args.as_slice()
        && mode == "--million"
    {
        return million::run(binary);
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
