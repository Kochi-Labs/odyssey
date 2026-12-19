//! Create the files once, outside the timed region, and keep them for all five launches.
use super::*;

const FILES: u32 = 1_000_000;

pub(super) fn run(binary: &OsString) -> Result<ExitCode> {
    let smoke = env::current_exe()?.with_file_name("smoke-linux");
    let hash = glib::compute_checksum_for_data(glib::ChecksumType::Sha256, &fs::read(binary)?)
        .ok_or("SHA256 unavailable")?;
    let hz = ticks_per_second()?;
    let folder = tempfile::Builder::new()
        .prefix("odyssey-million-")
        .tempdir()?;
    for i in 0..FILES {
        fs::File::create_new(folder.path().join(format!("entry-{i:06}")))?;
    }
    fs::File::create_new(folder.path().join(".hidden"))?;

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
                "--existing-folder",
            ])
            .arg(folder.path())
            .arg(binary)
            .stderr(Stdio::inherit())
            .output()?;
        if !output.status.success() {
            return Err(format!("smoke-linux failed ({})", output.status).into());
        }
        let mut row: Value = serde_json::from_slice(&output.stdout)?;
        validate(&row, FILES, &hash, true, hz, "existing")?;
        row["start"] = json!(profile);
        row["end"] = json!(power()?);
        println!("{row}");
        if row["start"] != row["end"] {
            return Err("power profile changed during launch".into());
        }
        rows.push(row);
    }
    folder.close()?;
    for metric in [LOAD, TIMES[1], CPU, SETTLED, RSS, PEAK] {
        eprintln!("{metric} median {:.2}", median(&rows, metric));
    }
    Ok(ExitCode::from(u8::from(!within_budget(&rows))))
}

fn within_budget(rows: &[Value]) -> bool {
    median(rows, LOAD) < 1000.
        && rows.iter().all(|row| {
            row[LOAD].as_f64().unwrap() < 1500.
                && row[RSS].as_f64().unwrap() < 90.
                && row[PEAK].as_f64().unwrap() < 110.
        })
}

#[test]
fn budgets_apply_to_the_median_and_each_launch() {
    let mut rows = vec![json!({(LOAD):999., (RSS):89.,(PEAK):109.}); 5];
    rows[0][LOAD] = json!(1200.);
    assert!(within_budget(&rows));
    for (metric, limit) in [(LOAD, 1500.), (RSS, 90.), (PEAK, 110.)] {
        let mut failed = rows.clone();
        failed[1][metric] = json!(limit);
        assert!(!within_budget(&failed));
    }
    rows[1][LOAD] = json!(1000.);
    rows[2][LOAD] = json!(1000.);
    assert!(!within_budget(&rows));
}
