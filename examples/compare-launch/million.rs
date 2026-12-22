//! Create the files once, outside the timed region, and keep them for all five launches.
use super::*;

const FILES: u32 = 1_000_000;

pub(super) fn run(binary: &OsString) -> Result<ExitCode> {
    let smoke = env::current_exe()?.with_file_name("smoke-linux");
    let hash = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &fs::read(binary)?)
        .ok_or("SHA256 unavailable")?;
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

    let profile = power()?;
    let mut rows = Vec::new();
    for _ in 0..5 {
        if power()? != profile {
            return Err("power profile changed before launch".into());
        }
        let output = Command::new(&smoke)
            .args([
                "--ready-desktop",
                "--files",
                &FILES.to_string(),
                "--navigation",
                "--existing-folder",
            ])
            .arg(&folder)
            .arg(binary)
            .stderr(Stdio::inherit())
            .output()?;
        if !output.status.success() {
            return Err(format!("smoke-linux failed ({})", output.status).into());
        }
        let mut row: Value = serde_json::from_slice(&output.stdout)?;
        if !row.is_object() {
            return Err("expected a smoke-linux JSON object".into());
        }
        row["launch"] = json!(rows.len() + 1);
        row["start"] = json!(profile);
        row["end"] = json!(power()?);
        println!("{row}");
        if row["start"] != row["end"] {
            return Err("power profile changed during launch".into());
        }
        validate(&row, FILES, &hash, true, hz, "existing")?;
        rows.push(row);
    }
    root.close()?;
    for metric in TIMES.into_iter().chain([CPU, SETTLED]).chain(MEMORY) {
        eprintln!("{metric} median {:.2}", median(&rows, metric));
    }
    Ok(ExitCode::from(u8::from(!within_budget(&rows))))
}

fn within_budget(rows: &[Value]) -> bool {
    let mut passed = rows.len() == 5;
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
