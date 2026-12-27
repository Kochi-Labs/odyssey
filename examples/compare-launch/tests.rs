use super::*;

fn parse(flags: &str) -> Options {
    let args = format!("before after --output pairs.jsonl --ready-desktop {flags}");
    options(args.split_whitespace().map(OsString::from))
        .unwrap()
        .unwrap()
}

pub(super) fn sample(files: u32, arm: usize) -> Value {
    json!({
        "application": "Odyssey", "fixture_source": "generated",
        "binary_sha256": (["before", "after"][arm]), "ready_desktop": true,
        "visible_files": files, "observed_count_label": format!("{files} items"),
        "ticks_per_second": 100, "idle_cpu_ticks": 0, "idle_window_s": 3.,
        "launch_to_observed_count_ms": 200, "navigation_to_observed_count_ms": 300,
        "launch_to_first_populated_frame_ms": 120, "launch_cpu_ms": 100,
        "settled_cpu_ms": 110, "resident_mib": 60, "peak_resident_mib": 61,
        "navigation_peak_resident_mib": 65, "binary_bytes": 4000000, "navigation_to_first_populated_frame_ms": 145,
        "navigation_resident_mib": 62, "post_scroll_resident_mib": 63,
        "return_resident_mib": 64
    })
}

fn run(flags: &str, mut candidate: impl FnMut(u32, &mut Value)) -> (ExitCode, Vec<Value>) {
    let mut log = Vec::new();
    let code = collect(
        &parse(flags),
        100,
        &["before".into(), "after".into()],
        &mut log,
        || Ok(BTreeMap::new()),
        |n, arm| {
            let mut row = sample(n, arm);
            if arm == 1 {
                candidate(n, &mut row);
            }
            Ok(row)
        },
    )
    .unwrap();
    let rows = serde_json::Deserializer::from_slice(&log)
        .into_iter()
        .collect::<serde_json::Result<_>>()
        .unwrap();
    (code, rows)
}

#[test]
fn one_page_cost_is_visible_even_when_rounded_mib_is_unchanged() {
    for (key, bytes, mib) in [
        (RSS, "resident_bytes", 60),
        (PEAK, "peak_resident_bytes", 61),
    ] {
        let mut base = sample(1000, 0);
        base[bytes] = json!(mib * 1_048_576);
        let mut new = base.clone();
        new[bytes] = json!(mib * 1_048_576 + 4096);
        let arms = [vec![base; 30], vec![new; 30]];
        assert_eq!(median(&arms[1], key) - median(&arms[0], key), 1. / 256.);
        assert!(compare(&parse(""), 1000, &arms, 100));
    }
}

#[test]
fn stable_losses_inside_legacy_allowances_never_pass_screening() {
    for (key, from, to) in [
        (LOAD, 164.1, 176.05),
        (LOAD, 171.1, 183.55),
        (RSS, 60.0, 60.6),
        (CPU, 100.0, 110.0),
    ] {
        let code = collect(
            &parse(""),
            100,
            &["before".into(), "after".into()],
            io::sink(),
            || Ok(BTreeMap::new()),
            |files, arm| {
                let mut row = sample(files, arm);
                row[key] = json!([from, to][arm]);
                Ok(row)
            },
        )
        .unwrap();
        assert_ne!(code, ExitCode::SUCCESS, "{key}: {from} to {to}");
    }
}

#[test]
fn alternates_twenty_pairs_per_size() {
    let (code, rows) = run("", |_, _| {});
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(rows.len(), 80);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["visible_files"], [1000, 100000][i / 40]);
        assert_eq!(row["pair"], i % 40 / 2 + 1);
        assert_eq!(
            row["arm"],
            ["baseline", "candidate", "candidate", "baseline"][i % 4]
        );
    }
}

#[test]
fn tolerates_one_cpu_tick_and_flags_each_regression() {
    assert_eq!(
        run("--pairs 1 --cpu-pct 0", |_, row| {
            row[CPU] = json!(110);
            row[SETTLED] = json!(120);
        })
        .0,
        ExitCode::SUCCESS
    );
    for key in TIMES.into_iter().chain([CPU, SETTLED]).chain(MEMORY) {
        let opts = parse("--pairs 1");
        let base = sample(1000, 0);
        let mut new = sample(1000, 1);
        new[key] = json!(999);
        assert!(compare(&opts, 1000, &[vec![base], vec![new]], 100), "{key}");
    }
}

#[test]
fn load_budget_is_strict_for_every_candidate_only() {
    let below = run("--max-load-ms 200", |_, row| row[LOAD] = json!(199));
    assert_eq!(below.0, ExitCode::SUCCESS);
    let mut times = [199, 199, 200].into_iter().cycle();
    let equal = run("--pairs 3 --max-load-ms 200", |_, row| {
        row[LOAD] = json!(times.next())
    });
    assert_eq!(equal.0, ExitCode::FAILURE);
}

#[test]
fn cpu_budget_is_strict_per_size_even_when_relative_checks_pass() {
    for large in [89, 90] {
        let mut values = [80, 80, 100, 80, large, large].into_iter();
        let (code, _) = run("--pairs 3 --max-cpu-ms 90", |_, row| {
            row[CPU] = json!(values.next())
        });
        assert_eq!(code, ExitCode::from(u8::from(large == 90)));
    }
}

#[test]
fn resident_budget_limits_the_candidate_median_for_each_size() {
    for large in [49.99, 50.] {
        let mut values = [47., 48., 51., 48., large, large].into_iter();
        let (code, _) = run("--pairs 3 --max-rss-mib 50", |_, row| {
            row[RSS] = json!(values.next())
        });
        assert_eq!(code, ExitCode::from(u8::from(large == 50.)));
    }
}

#[test]
fn absolute_launch_budgets_reject_equality_even_against_identical_controls() {
    for (flag, key, below, limit) in [
        ("--max-load-ms 200", LOAD, 199.9, 200.),
        ("--max-cpu-ms 150", CPU, 140., 150.),
        ("--max-settled-cpu-ms 150", SETTLED, 140., 150.),
        ("--max-rss-mib 50", RSS, 49.99, 50.),
    ] {
        for value in [below, limit] {
            let mut row = sample(100000, 1);
            row[SETTLED] = json!(150);
            row[key] = json!(value);
            validate(&row, 100000, "after", true, 100, "generated").unwrap();
            let rows = vec![row; 3];
            let failed = compare(&parse(flag), 100000, &[rows.clone(), rows], 100);
            assert_eq!(failed, value == limit, "{key}={value}");
        }
    }
}

#[test]
fn median_ignores_isolated_outlier() {
    let mut times = [2000, 210, 210].into_iter().cycle();
    let (code, _) = run("--pairs 3 --time-pct 5", |_, row| {
        row[LOAD] = json!(times.next())
    });
    assert_eq!(code, ExitCode::SUCCESS);
}

#[test]
fn rejects_incomplete_or_mismatched_observations() {
    for (key, bad) in [
        ("visible_files", json!(999)),
        ("observed_count_label", json!("999 items")),
        ("binary_sha256", json!("wrong")),
        ("ready_desktop", json!(false)),
        ("idle_cpu_ticks", json!(1)),
        ("navigation_resident_mib", Value::Null),
        ("post_scroll_resident_mib", Value::Null),
        ("return_resident_mib", json!(0)),
        (NAV_PEAK, json!(63)),
        ("navigation_to_first_populated_frame_ms", json!(-1)),
        ("binary_bytes", json!(0)),
        (RSS, Value::Null),
        (LOAD, Value::Null),
        (SETTLED, Value::Null),
        (CPU, json!(false)),
        ("idle_window_s", json!(2.9)),
        (PEAK, json!(59)),
        (SETTLED, json!(99)),
    ] {
        let mut row = sample(1000, 0);
        row[key] = bad;
        assert!(
            validate(&row, 1000, "before", true, 100, "generated").is_err(),
            "{key}"
        );
    }
}

#[test]
fn p95_uses_nearest_rank_and_an_exclusive_boundary() {
    for (pairs, outliers, failed) in [(19, 1, true), (20, 1, false), (20, 2, true), (40, 2, false)]
    {
        let mut i = 0;
        let (code, _) = run(&format!("--pairs {pairs} --max-p95-ms 200"), |_, row| {
            row[LOAD] = json!(if i % pairs < outliers { 200 } else { 199 });
            i += 1;
        });
        assert_eq!(code, ExitCode::from(u8::from(failed)));
    }
}

#[test]
fn invalid_budgets_are_rejected() {
    for flag in [
        "--max-p95-ms 0",
        "--max-cpu-ms -1",
        "--max-settled-cpu-ms 0",
        "--rss-pct NaN",
        "--time-pct inf",
        "--pairs 0",
    ] {
        let args = format!("base new --output pairs.jsonl {flag}");
        assert!(
            options(args.split_whitespace().map(OsString::from)).is_err(),
            "{flag}"
        );
    }
}

#[test]
fn rejects_a_power_transition() {
    let mut statuses = ["Discharging", "Discharging", "Charging"].into_iter();
    let result = collect(
        &parse("--battery"),
        100,
        &["before".into(), "after".into()],
        io::sink(),
        || {
            Ok(BTreeMap::from([(
                "status".into(),
                statuses.next().unwrap().into(),
            )]))
        },
        |n, arm| Ok(sample(n, arm)),
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("power profile changed")
    );
}

#[test]
fn total_cpu_budget_catches_work_deferred_past_count() {
    for (ms, expected) in [(119, 0), (120, 1)] {
        // Isolate the absolute ceiling from the repeatable-loss check.
        let (verdict, _) = run("--pairs 3 --max-settled-cpu-ms 120", |files, row| {
            if files == 100000 {
                row[SETTLED] = json!(ms);
            }
        });
        assert_eq!(verdict, ExitCode::from(expected));
    }
}

#[test]
fn battery_rejects_an_online_adapter_even_with_discharge() {
    let result = collect(
        &parse("--battery"),
        100,
        &["before".into(), "after".into()],
        io::sink(),
        || {
            Ok(BTreeMap::from([
                ("BAT0/status".into(), "Discharging".into()),
                ("ACAD/online".into(), "1".into()),
            ]))
        },
        |_, _| panic!("must reject mixed power before launch"),
    );
    assert!(result.is_err());
}

#[test]
fn million_supports_optional_battery_and_requires_discharge_evidence() {
    for (args, battery) in [
        ("--million app", false),
        ("--battery --million app", true),
        ("--million app --battery", true),
    ] {
        let args: Vec<_> = args.split_whitespace().map(OsString::from).collect();
        let (binary, required) = million::arguments(&args).unwrap();
        assert_eq!(binary, "app");
        assert_eq!(required, battery);
        assert_eq!(
            check_power(&PowerProfile::new(), required).is_err(),
            battery
        );
    }
    let mut profile = PowerProfile::from([
        ("AC/online".into(), "0".into()),
        ("BAT0/status".into(), "Discharging".into()),
    ]);
    check_power(&profile, true).unwrap();
    profile.insert("BAT1/status".into(), "Charging".into());
    assert!(check_power(&profile, true).is_err());
}

#[test]
fn changed_or_missing_power_excludes_launch_and_retains_available_samples() {
    let profile = PowerProfile::from([("BAT0/status".into(), "Discharging".into())]);
    for (index, missing) in [(0, true), (0, false), (1, true), (1, false)] {
        let mut samples = [Ok(profile.clone()), Ok(profile.clone())];
        samples[index] = if missing {
            Err(io::Error::other("power unavailable"))
        } else {
            Ok(PowerProfile::new())
        };
        let mut samples = samples.into_iter();
        let (row, status) = observe(
            &profile,
            || samples.next().unwrap(),
            || {
                assert_eq!(index, 1, "invalid power must prevent launch");
                Ok(sample(1000, 0))
            },
            |_| panic!("unusable evidence"),
        );
        assert!(status.is_err());
        assert_eq!(row["outcome"], "excluded");
        assert_eq!(row["visible_files"].is_null(), index == 0);
        assert_eq!(row[["start", "end"][index]].is_null(), missing);
    }
}

#[test]
fn unavailable_final_power_keeps_the_launch_error() {
    let mut samples = [Ok(PowerProfile::new()), Err(io::Error::other("no sensor"))].into_iter();
    let (row, status) = observe(
        &PowerProfile::new(),
        || samples.next().unwrap(),
        || Err("missing frame".into()),
        |_| panic!("unusable evidence"),
    );
    assert!(status.is_err());
    let reason = row["reason"].as_str().unwrap();
    assert!(reason.contains("missing frame") && reason.contains("no sensor"));
}

#[test]
fn million_fixture_requires_navigation_and_scroll_samples() {
    let mut row = sample(1_000_000, 0);
    row["fixture_source"] = json!("existing");
    validate(&row, 1_000_000, "before", true, 100, "existing").unwrap();
    row["post_scroll_resident_mib"] = Value::Null;
    assert!(validate(&row, 1_000_000, "before", true, 100, "existing").is_err());
}

#[test]
fn failed_launch_is_in_the_raw_log() {
    let mut log = Vec::new();
    let result = collect(
        &parse(""),
        100,
        &["before".into(), "after".into()],
        &mut log,
        || Ok(BTreeMap::new()),
        |_, _| Err("missing frame".into()),
    );
    assert!(result.is_err());
    let row: Value = serde_json::from_slice(&log).unwrap();
    assert_eq!(row["outcome"], "excluded");
    assert_eq!(row["reason"], "missing frame");
    assert_eq!(row["order"], 1);
}

#[test]
fn rejects_hidden_tail_costs_even_with_identical_medians() {
    for (key, spike) in [
        (TIMES[1], 150),
        (TIMES[2], 395),
        (SETTLED, 140),
        (PEAK, 63),
        ("post_scroll_resident_mib", 65),
    ] {
        for (outliers, expected) in [(1, ExitCode::SUCCESS), (2, ExitCode::FAILURE)] {
            let mut n = 0;
            let (code, _) = run("--pairs 30", |files, row| {
                if files == 100000 && n < outliers {
                    row[key] = json!(spike);
                    n += 1;
                }
            });
            assert_eq!(code, expected, "{key} with {outliers} spikes");
        }
    }
}
