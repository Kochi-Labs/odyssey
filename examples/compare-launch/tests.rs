use super::*;

fn parse(flags: &str) -> Options {
    let args = format!("before after --output pairs.jsonl --ready-desktop {flags}");
    options(args.split_whitespace().map(OsString::from))
        .unwrap()
        .unwrap()
}

fn sample(files: u32, arm: usize) -> Value {
    json!({
        "application": "Odyssey", "fixture_source": "generated",
        "binary_sha256": (["before", "after"][arm]), "ready_desktop": true,
        "visible_files": files, "observed_count_label": format!("{files} items"),
        "ticks_per_second": 100, "idle_cpu_ticks": 0, "idle_window_s": 3.,
        "launch_to_observed_count_ms": 200, "navigation_to_observed_count_ms": 300,
        "launch_to_first_populated_frame_ms": 120, "launch_cpu_ms": 100,
        "settled_cpu_ms": 110, "resident_mib": 60, "peak_resident_mib": 61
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
fn alternates_ten_pairs_per_size() {
    let (code, rows) = run("", |_, _| {});
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(rows.len(), 40);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["visible_files"], [1000, 100000][i / 20]);
        assert_eq!(row["pair"], i % 20 / 2 + 1);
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
    for key in TIMES.into_iter().chain([CPU, SETTLED, RSS, PEAK]) {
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
        (RSS, Value::Null),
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
