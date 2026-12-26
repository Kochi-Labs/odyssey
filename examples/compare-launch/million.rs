//! Create the files once, outside the timed region, and keep them for all five launches.
use super::*;

const FILES: u32 = 1_000_000;

pub(super) fn arguments(args: &[OsString]) -> Option<(&OsString, bool)> {
    match args {
        [mode, binary] if mode == "--million" && binary != "--battery" => Some((binary, false)),
        [flag, mode, binary] | [mode, binary, flag]
            if flag == "--battery" && mode == "--million" =>
        {
            Some((binary, true))
        }
        _ => None,
    }
}

pub(super) fn run(binary: &OsString, battery: bool) -> Result<ExitCode> {
    // Refuse an unsuitable power source before creating one million files.
    let profile = power()?;
    check_power(&profile, battery)?;
    let smoke = env::current_exe()?.with_file_name("smoke-linux");
    let hash = context::digest(binary)?;
    let hz = ticks_per_second()?;
    let root = tempfile::Builder::new()
        .prefix("odyssey-million-")
        .tempdir()?;
    let folder = root.path().join("listing");
    fs::create_dir(&folder)?;
    for i in 0..FILES {
        fs::File::create_new(folder.join(format!("entry-{i:06}")))?;
    }
    fs::File::create_new(folder.join(".hidden"))?;

    let launch = |stress: bool| -> Result<Value> {
        // TMPDIR selects a volume with a million free inodes for the
        // fixture above. The private Wayland socket needs a short runtime
        // directory even when the evidence volume is deeply nested.
        let output = Command::new(&smoke)
            .env_remove("TMPDIR")
            .args([
                "--ready-desktop",
                "--files",
                &FILES.to_string(),
                if stress {
                    "--navigation-stress"
                } else {
                    "--navigation"
                },
                "--existing-folder",
            ])
            .arg(&folder)
            .arg(binary)
            .stderr(Stdio::inherit())
            .output()?;
        if !output.status.success() {
            return Err(format!("smoke-linux failed ({})", output.status).into());
        }
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let mut rows = Vec::new();
    let mut log = io::stdout().lock();
    for number in 1..=5 {
        let (mut row, status) = observe(
            &profile,
            power,
            || launch(number == 5),
            |row| {
                validate(row, FILES, &hash, true, hz, "existing")?;
                if number == 5 {
                    validate_cycles(row)?;
                }
                Ok(())
            },
        );
        row["launch"] = json!(number);
        writeln!(log, "{row}")?;
        status?;
        rows.push(row);
    }
    root.close()?;
    for metric in TIMES.into_iter().chain([CPU, SETTLED]).chain(MEMORY) {
        eprintln!("{metric} median {:.2}", median(&rows, metric));
    }
    Ok(ExitCode::from(u8::from(!within_budget(&rows))))
}

fn validate_cycles(row: &Value) -> Result<()> {
    let values = row["extra_return_mib"]
        .as_array()
        .ok_or("missing return samples")?;
    if values.len() != 20
        || !values.iter().all(|value| {
            value.as_f64().is_some_and(|rss| {
                rss > 0. && row[NAV_PEAK].as_f64().is_some_and(|peak| rss <= peak)
            })
        })
    {
        return Err("inconsistent return samples".into());
    }
    Ok(())
}

fn within_budget(rows: &[Value]) -> bool {
    let mut passed = rows.len() == 5;
    if let Some(last) = rows.last() {
        if validate_cycles(last).is_err() {
            eprintln!("missing or invalid return samples");
            return false;
        }
        for (cycle, value) in last["extra_return_mib"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            if value.as_f64().unwrap() >= 90. {
                eprintln!(
                    "extra return {} RSS={value} (target < 90 MiB) MISSED",
                    cycle + 1
                );
                passed = false;
            }
        }
    }
    for (i, row) in rows.iter().enumerate() {
        for key in [LOAD].into_iter().chain(MEMORY) {
            let limit = match key {
                LOAD => 1500.,
                PEAK | NAV_PEAK => 110.,
                _ => 90.,
            };
            if !row[key].as_f64().is_some_and(|v| v > 0. && v < limit) {
                eprintln!(
                    "launch {} {key}={} (target < {limit}) MISSED",
                    i + 1,
                    row[key]
                );
                passed = false;
            }
        }
    }
    if passed && median(rows, LOAD) >= 1000. {
        eprintln!("median count reached or exceeded 1000 ms");
        passed = false;
    }
    passed
}

#[test]
fn budgets_apply_to_the_median_and_each_launch() {
    let mut sample = json!({(LOAD):999.});
    for key in MEMORY {
        sample[key] = json!(89.);
    }
    let mut rows = vec![sample; 5];
    assert!(!within_budget(&rows));
    rows[4]["extra_return_mib"] = json!(vec![88.; 20]);
    for bad in [
        json!(vec![88.; 19]),
        json!(vec![90.; 20]),
        json!(vec![101.; 20]),
        json!(vec![0.; 20]),
    ] {
        let mut incomplete = rows.clone();
        incomplete[4][NAV_PEAK] = json!(100.);
        incomplete[4]["extra_return_mib"] = bad;
        assert!(!within_budget(&incomplete));
    }
    rows[0][LOAD] = json!(1200.);
    assert!(within_budget(&rows));
    assert!(!within_budget(&rows[..4]));
    for (metric, limit) in [
        (LOAD, 1500.),
        (RSS, 90.),
        (PEAK, 110.),
        (NAV_PEAK, 110.),
        ("return_resident_mib", 90.),
        ("post_scroll_resident_mib", 90.),
    ] {
        let mut failed = rows.clone();
        failed[1][metric] = json!(limit);
        assert!(!within_budget(&failed));
    }
    rows[1][LOAD] = json!(1000.);
    rows[2][LOAD] = json!(1000.);
    assert!(!within_budget(&rows));
}
