//! Offline assessment of one launch condition. This does not certify the
//! installed product, resource use outside the main process or other workloads.
use super::*;
use std::io::{BufRead, BufReader};

const N: usize = 30;
type Arms = [Vec<Value>; 2];

pub(super) const CONDITIONS: [&str; 7] = [
    "host",
    "session",
    "filesystem",
    "package",
    "features",
    "cache",
    "thermal_policy",
];
pub(super) fn check_context(context: &Value, hashes: [&str; 2]) -> Result<()> {
    for key in CONDITIONS {
        if context[key].as_str().is_none_or(|s| s.trim().is_empty()) {
            return Err(format!("missing condition {key}").into());
        }
    }
    for key in [
        "baseline_source",
        "candidate_source",
        "baseline_binary",
        "candidate_binary",
        "smoke_sha256",
        "harness_sha256",
    ] {
        if !context[key]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(format!("expected SHA-256 for {key}").into());
        }
    }
    if context["baseline_binary"] != hashes[0] || context["candidate_binary"] != hashes[1] {
        return Err("executable differs from the run manifest".into());
    }
    Ok(())
}

struct Series {
    id: String,
    context: Value,
    power: Value,
    hz: u32,
    samples: [Arms; 2],
}

fn read(reader: impl BufRead) -> Result<Series> {
    let mut lines = reader.lines();
    let mut next = || -> Result<Value> {
        Ok(serde_json::from_str(
            &lines.next().ok_or("incomplete series")??,
        )?)
    };
    let first = next()?;
    let id = first["series"]
        .as_str()
        .ok_or("missing series")?
        .to_string();
    if id.as_bytes().contains(&0) || !glib::uuid_string_is_valid(&id) {
        return Err("invalid series ID".into());
    }
    let context = first["context"].clone();
    let hashes = ["baseline_binary", "candidate_binary"].map(|k| context[k].as_str().unwrap_or(""));
    check_context(&context, hashes)?;
    let power = first["start"].clone();
    let settings: BTreeMap<String, String> = serde_json::from_value(power.clone())?;
    if settings.is_empty() {
        return Err("unknown power profile".into());
    }
    let hz = u32::try_from(first["ticks_per_second"].as_u64().ok_or("missing clock")?)?;
    if hz == 0 {
        return Err("zero clock".into());
    }
    let mut initial = Some(first);
    let mut samples: [Arms; 2] = Default::default();
    let mut sizes = [None; 2];
    for (arms, files) in samples.iter_mut().zip([1000, 100000]) {
        let digest = evidence::corpus(files);
        let mut baseline_first = 0;
        for pair in 1..=N {
            for order in 1..=2 {
                let row = match initial.take() {
                    Some(v) => v,
                    None => next()?,
                };
                let arm = match row["arm"].as_str() {
                    Some("baseline") => 0,
                    Some("candidate") => 1,
                    _ => return Err("invalid arm".into()),
                };
                if row["schema"] != 1
                    || row["task"] != "launch-navigation"
                    || row["outcome"] != "valid"
                    || row.get("reason") != Some(&Value::Null)
                    || row["series"] != id
                    || row["context"] != context
                    || row["start"] != power
                    || row["end"] != power
                    || row["corpus_sha256"] != digest
                    || row["pair"] != pair
                    || row["order"] != order
                    || arms[arm].len() != pair - 1
                {
                    return Err(format!(
                        "mismatched evidence at {files} pair {pair} order {order}"
                    )
                    .into());
                }
                validate(&row, files, hashes[arm], true, hz, "generated")?;
                for (field, mib) in [("resident_bytes", RSS), ("peak_resident_bytes", PEAK)] {
                    let bytes = row[field].as_u64().ok_or("missing raw memory counter")?;
                    if bytes == 0
                        || (bytes as f64 / 1_048_576. - row[mib].as_f64().unwrap()).abs() > 0.005001
                    {
                        return Err(format!("inconsistent {field}").into());
                    }
                }
                let size = row["binary_bytes"].as_u64().unwrap();
                if sizes[arm].replace(size).is_some_and(|v| v != size) {
                    return Err("binary size changed".into());
                }
                baseline_first += usize::from(order == 1 && arm == 0);
                arms[arm].push(row);
            }
        }
        if baseline_first != N / 2 {
            return Err("unbalanced run order".into());
        }
    }
    if lines.next().is_some() {
        return Err("unexpected observations".into());
    }
    Ok(Series {
        id,
        context,
        power,
        hz,
        samples,
    })
}

fn comparable([a, b, trial]: &[Series; 3]) -> Result<()> {
    if a.id == b.id || a.id == trial.id || b.id == trial.id {
        return Err("require three independent series".into());
    }
    let mut control = trial.context.clone();
    control["candidate_source"] = control["baseline_source"].clone();
    control["candidate_binary"] = control["baseline_binary"].clone();
    if trial.context["baseline_binary"] == trial.context["candidate_binary"] {
        return Err("the trial repeats the reference rather than testing a candidate".into());
    }
    for series in [a, b] {
        if series.context != control || series.power != trial.power || series.hz != trial.hz {
            return Err("controls must repeat the reference in the same conditions".into());
        }
    }
    Ok(())
}

// Resample pairs, not independent arms. For sorted observations the two
// middle order statistics can be precomputed once for the entire family.
fn resamples() -> Vec<(usize, usize)> {
    let mut seed = 0x4f445953534559_u64;
    (0..32768)
        .map(|_| {
            let mut indices = [0; N];
            for i in &mut indices {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                *i = (seed % N as u64) as usize;
            }
            indices.sort_unstable();
            (indices[N / 2 - 1], indices[N / 2])
        })
        .collect()
}

fn deltas([base, new]: &Arms, key: &str) -> Vec<f64> {
    base.iter()
        .zip(new)
        .map(|(a, b)| super::measurement(b, key) - super::measurement(a, key))
        .collect()
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
enum Verdict {
    Pass,
    Inconclusive,
    Regression,
}

fn assess(arms: &Arms, key: &str, noise: f64, ranks: &[(usize, usize)]) -> Verdict {
    let mut diff = deltas(arms, key);
    diff.sort_unstable_by(f64::total_cmp);
    let mut bootstrap: Vec<_> = ranks
        .iter()
        .map(|&(a, b)| diff[a].midpoint(diff[b]))
        .collect();
    bootstrap.sort_unstable_by(f64::total_cmp);
    let tail = bootstrap.len() / (40 * evidence::COMPARISONS);
    // Widen the bootstrap interval to include the distribution-free one.
    let (a, b) = evidence::interval(&arms[0], &arms[1], key).unwrap();
    let lo = a.min(bootstrap[tail]);
    let hi = b.max(bootstrap[bootstrap.len() - 1 - tail]);
    let verdict = if lo > 0. {
        Verdict::Regression
    } else if hi < 0. || (lo >= -noise && hi <= noise) {
        Verdict::Pass
    } else {
        Verdict::Inconclusive
    };
    println!(
        "{key} paired median {:+.4} p95 {:+.4} worst {:+.4} interval [{lo:+.4}, {hi:+.4}] control ±{noise:.4} {verdict:?}",
        diff[N / 2 - 1].midpoint(diff[N / 2]),
        diff[N - 2],
        diff[N - 1]
    );
    verdict
}

fn load(paths: [&OsString; 3]) -> Result<[Series; 3]> {
    let [a, b, trial] = paths.map(|path| read(BufReader::new(fs::File::open(path)?)));
    let series = [a?, b?, trial?];
    comparable(&series)?;
    Ok(series)
}

pub(super) fn run(paths: [&OsString; 3]) -> Result<ExitCode> {
    Ok(evaluate(&load(paths)?).exit())
}

fn check_modes(ac: &[Series; 3], battery: &[Series; 3]) -> Result<()> {
    if ac[2].context != battery[2].context || ac[2].hz != battery[2].hz {
        return Err("AC and battery trials must use the same artifacts and declared setup".into());
    }
    if ac.iter().any(|a| battery.iter().any(|b| a.id == b.id)) {
        return Err("reused run ID across power modes".into());
    }
    let plugged: PowerProfile = serde_json::from_value(ac[2].power.clone())?;
    let unplugged: PowerProfile = serde_json::from_value(battery[2].power.clone())?;
    let online = |name: &str| name.ends_with("/online");
    if !plugged.iter().any(|(k, v)| online(k) && v == "1")
        || plugged.values().any(|v| v == "Discharging")
        || !plugged
            .keys()
            .filter(|k| online(k))
            .all(|k| unplugged.get(k).is_some_and(|v| v == "0"))
    {
        return Err("require mains online for AC and explicitly offline for battery".into());
    }
    check_power(&unplugged, true)
}

pub(super) fn both(ac: [&OsString; 3], battery: [&OsString; 3]) -> Result<ExitCode> {
    let ac = load(ac)?;
    let battery = load(battery)?;
    check_modes(&ac, &battery)?;
    println!("AC");
    let plugged = evaluate(&ac);
    println!("Battery");
    Ok(plugged.max(evaluate(&battery)).exit())
}

fn evaluate([a, b, trial]: &[Series; 3]) -> Verdict {
    let ranks = resamples();
    let mut verdict = Verdict::Pass;
    for (i, files) in [1000, 100000].into_iter().enumerate() {
        let arms = &trial.samples[i];
        println!("Folder with {files} entries");
        // Retain the documented absolute launch budgets even on a slower
        // reference. An improvement alone cannot qualify a missed target.
        for (key, measured, limit) in [
            (
                LOAD,
                arms[1]
                    .iter()
                    .map(|row| row[LOAD].as_f64().unwrap())
                    .fold(0., f64::max),
                200.,
            ),
            (CPU, median(&arms[1], CPU), 150.),
            (SETTLED, median(&arms[1], SETTLED), 150.),
            (RSS, median(&arms[1], RSS), 50.),
        ] {
            if measured >= limit {
                eprintln!("Absolute budget missed for {files} {key} ({measured} >= {limit})");
                verdict = Verdict::Regression;
            }
        }
        for key in TIMES.into_iter().chain([CPU, SETTLED]).chain(MEMORY) {
            let mut noise = Vec::with_capacity(N * 2);
            for controls in [&a.samples[i], &b.samples[i]] {
                let (lo, hi) = evidence::interval(&controls[0], &controls[1], key).unwrap();
                if lo > 0. || hi < 0. {
                    eprintln!("Unstable control for {files} {key}");
                    verdict = verdict.max(Verdict::Inconclusive);
                }
                noise.extend(deltas(controls, key).into_iter().map(f64::abs));
            }
            noise.sort_unstable_by(f64::total_cmp);
            let band = noise[N - 1].midpoint(noise[N]);
            let before = median(&arms[0], key);
            let cost = median(&arms[1], key) - before;
            let (pct, floor) = match key {
                CPU | SETTLED => (10., 1000. / f64::from(trial.hz)),
                _ if MEMORY.contains(&key) => (2., 0.),
                _ => (10., 0.),
            };
            let cap = (before * pct / 100.).max(floor);
            if tail_over_budget(files, arms, key, pct, floor) {
                verdict = Verdict::Regression;
            }
            if cost > cap {
                eprintln!("Median budget missed for {files} {key}");
                verdict = Verdict::Regression;
            }
            verdict = verdict.max(assess(arms, key, band.min(cap), &ranks));
        }
    }
    println!("Main-process launch assessment {verdict:?}");
    verdict
}

impl Verdict {
    fn exit(self) -> ExitCode {
        match self {
            Self::Pass => ExitCode::SUCCESS,
            Self::Regression => ExitCode::FAILURE,
            Self::Inconclusive => ExitCode::from(2),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample;

    fn capture(candidate: &str) -> Vec<u8> {
        let hash = "a".repeat(64);
        let mut opts = options(
            [
                "base",
                "new",
                "--pairs",
                "30",
                "--ready-desktop",
                "--output",
                "unused",
            ]
            .into_iter()
            .map(OsString::from),
        )
        .unwrap()
        .unwrap();
        opts.context = Some(json!({
            "host":"lab", "session":"wayland", "filesystem":"btrfs", "features":"default",
            "cache":"warm","package":"native", "thermal_policy":"fixed", "baseline_source": hash,
            "candidate_source": candidate, "baseline_binary": hash, "candidate_binary": candidate,
            "smoke_sha256":hash, "harness_sha256":hash
        }));
        let mut bytes = vec![];
        let hashes = [hash.as_str(), candidate];
        let code = collect(
            &opts,
            100,
            &hashes.map(Into::into),
            &mut bytes,
            || Ok(BTreeMap::from([("online".into(), "1".into())])),
            |n, i| {
                let mut row = sample(n, i);
                row["binary_sha256"] = json!(hashes[i]);
                row[LOAD] = json!(180);
                row[RSS] = json!(48);
                row["resident_bytes"] = json!(48 * 1_048_576);
                row["peak_resident_bytes"] = json!(61 * 1_048_576);
                Ok(row)
            },
        )
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        bytes
    }

    #[test]
    fn assessment_requires_complete_controls_then_applies_absolute_budgets() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = ["first", "second", "trial"].map(|name| tmp.path().join(name).into_os_string());
        for path in &paths[..2] {
            fs::write(path, capture(&"a".repeat(64))).unwrap();
        }
        let trial = capture(&"b".repeat(64));
        fs::write(&paths[2], &trial).unwrap();
        assert_eq!(run(paths.each_ref()).unwrap(), ExitCode::SUCCESS);
        assert!(run([&paths[0], &paths[0], &paths[2]]).is_err());
        let mut rows: Vec<Value> = serde_json::Deserializer::from_slice(&trial)
            .into_iter()
            .map(|v| v.unwrap())
            .collect();
        // Just one missed launch in an otherwise identical trial.
        rows.iter_mut().find(|r| r["arm"] == "candidate").unwrap()[LOAD] = json!(200);
        let mut file = fs::File::create(&paths[2]).unwrap();
        for row in rows {
            writeln!(file, "{row}").unwrap();
        }
        drop(file);
        assert_eq!(run(paths.each_ref()).unwrap(), ExitCode::FAILURE);
    }

    #[test]
    fn validates_three_independent_series_and_every_pair() {
        let control = capture(&"a".repeat(64));
        let second = capture(&"a".repeat(64));
        let trial = capture(&"b".repeat(64));
        let mut series = [&control, &second, &trial].map(|bytes| read(bytes.as_slice()).unwrap());
        comparable(&series).unwrap();
        let third_control = capture(&"a".repeat(64));
        let controls =
            [&control, &second, &third_control].map(|bytes| read(bytes.as_slice()).unwrap());
        assert!(comparable(&controls).is_err());
        series[0].id = series[1].id.clone();
        assert!(comparable(&series).is_err());
        series[0].id = glib::uuid_string_random().into();
        series[1].context["cache"] = json!("cold");
        assert!(comparable(&series).is_err());
        assert!(read(&trial[..trial.len() / 2]).is_err());
        let mut rows: Vec<Value> = serde_json::Deserializer::from_slice(&trial)
            .into_iter()
            .map(|v| v.unwrap())
            .collect();
        for (key, bad) in [
            ("task", json!("other")),
            ("series", json!("different")),
            ("start", json!({})),
            ("outcome", json!("excluded")),
            ("corpus_sha256", Value::Null),
            ("resident_bytes", json!(1)),
            ("order", json!(1)),
            ("arm", rows[0]["arm"].clone()),
        ] {
            let old = std::mem::replace(&mut rows[1][key], bad);
            let mut raw = vec![];
            for row in &rows {
                writeln!(&mut raw, "{row}").unwrap();
            }
            assert!(read(raw.as_slice()).is_err(), "{key}");
            rows[1][key] = old;
        }
    }

    #[test]
    fn two_power_modes_require_independent_runs_of_the_same_candidate() {
        let series =
            || ["a", "a", "b"].map(|hash| read(capture(&hash.repeat(64)).as_slice()).unwrap());
        let mut ac = series();
        let mut battery = series();
        for s in &mut ac {
            s.power = json!({"/AC/online":"1","/BAT/status":"Full"});
        }
        for s in &mut battery {
            s.power = json!({"/AC/online":"0","/BAT/status":"Discharging"});
        }
        comparable(&ac).unwrap();
        comparable(&battery).unwrap();
        check_modes(&ac, &battery).unwrap();
        assert!(check_modes(&battery, &ac).is_err());
        let trial = &mut battery[2];
        trial.power = json!({"/BAT/status":"Discharging"});
        assert!(check_modes(&ac, &battery).is_err());
        battery[2].power = battery[1].power.clone();
        battery[2].context["candidate_binary"] = json!("c".repeat(64));
        assert!(check_modes(&ac, &battery).is_err());
        battery[2].context = ac[2].context.clone();
        battery[1].id = ac[0].id.clone();
        assert!(check_modes(&ac, &battery).is_err());
        ac[2].context["candidate_binary"] = ac[2].context["baseline_binary"].clone();
        assert!(comparable(&ac).is_err());
    }

    #[test]
    fn offline_assessment_rejects_a_tail_regression_with_unchanged_medians() {
        let mut series =
            ["a", "a", "b"].map(|hash| read(capture(&hash.repeat(64)).as_slice()).unwrap());
        series[2].samples[1][1][0]["post_scroll_resident_mib"] = json!(67);
        assert_eq!(evaluate(&series), Verdict::Pass);
        series[2].samples[1][1][1]["post_scroll_resident_mib"] = json!(67);
        assert_eq!(evaluate(&series), Verdict::Regression);
    }

    #[test]
    fn small_regressions_cannot_hide_in_the_noise_band() {
        let mut arms = [vec![sample(1000, 0); N], vec![sample(1000, 1); N]];
        let ranks = resamples();
        for (costs, noise, expected) in [
            ([200., 200.], 0., Verdict::Pass),
            ([200.001, 200.001], 2., Verdict::Regression),
            ([195., 196.], 0., Verdict::Pass),
            ([199., 201.], 0.5, Verdict::Inconclusive),
            ([199., 201.], 1., Verdict::Pass),
        ] {
            for (i, row) in arms[1].iter_mut().enumerate() {
                row[LOAD] = json!(costs[i % 2]);
            }
            assert_eq!(assess(&arms, LOAD, noise, &ranks), expected);
        }
    }
}
