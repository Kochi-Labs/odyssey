//! Strict Odyssey-only studies. No comparative rules or decisions apply here.
use super::{
    CHECKS, HashSet, REGISTER, Result, Value, array, categories, defect, fs, identifier, json, read,
};
use gtk::glib;

const VERSION: &str = "odyssey-v1";

fn sha256(bytes: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, bytes)
        .expect("GLib supports SHA-256")
        .into()
}

fn digest(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

fn template() -> Value {
    json!([
        VERSION,
        null,
        [[null, null, null]],
        sha256(REGISTER.as_bytes()),
        CHECKS
    ])
}

fn blank(bytes: &[u8]) -> Result<Value> {
    let plan: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let [version, protocol, setups, register, checks] = array(&plan)? else {
        return Err("expected an odyssey-v1 plan".into());
    };
    if version != VERSION
        || !identifier(protocol)
        || register != &sha256(REGISTER.as_bytes())
        || checks != &json!(CHECKS)
    {
        return Err("wrong version, protocol, scenario register or checks".into());
    }
    let mut ids = HashSet::new();
    let mut rows = Vec::new();
    let categories = categories();
    for setup in array(setups)? {
        let [id, environment, artifact] = array(setup)? else {
            return Err("expected setup ID, environment hash and artifact hash".into());
        };
        if !identifier(id)
            || !ids.insert(id.as_str().unwrap())
            || !digest(environment)
            || !digest(artifact)
        {
            return Err("expected unique setup ID and lowercase SHA-256 hashes".into());
        }
        for category in &categories {
            for scenario in 1..=4 {
                for check in CHECKS {
                    rows.push(json!([
                        id,
                        environment,
                        artifact,
                        category["id"],
                        scenario,
                        check,
                        null,
                        null,
                        null,
                        null,
                        null
                    ]));
                }
            }
        }
    }
    if ids.is_empty() {
        return Err("missing study environments".into());
    }
    Ok(json!([VERSION, sha256(bytes), rows]))
}

fn verify(bytes: &[u8], report: &Value) -> Result<[usize; 20]> {
    let expected = blank(bytes)?;
    let [version, hash, rows] = array(report)? else {
        return Err("expected an odyssey-v1 report".into());
    };
    if version != VERSION || hash != &expected[1] {
        return Err("report does not match the frozen Odyssey plan".into());
    }
    let (rows, required) = (array(rows)?, array(&expected[2])?);
    if rows.len() != required.len() {
        return Err(format!(
            "expected {} rows, got {}",
            required.len(),
            rows.len()
        ));
    }
    // One failed check in any environment loses that half-point once.
    // Continue validating every row, even when a hold is already certain.
    let mut passed = [[true; 20]; 20];
    for (i, (row, key)) in rows.iter().zip(required).enumerate() {
        let fields = array(row)?;
        let number = i + 1;
        if fields.len() != 11 || fields[..6] != array(key)?[..6] {
            return Err(format!(
                "row {number} does not match its frozen setup, scenario or check"
            ));
        }
        if !fields[6..9].iter().all(identifier) {
            return Err(format!(
                "missing reviewer, observation or evidence at row {number}"
            ));
        }
        let pass = fields[9]
            .as_bool()
            .ok_or_else(|| format!("missing result at row {number}"))?;
        defect(pass, &fields[10]).map_err(|e| format!("row {number}: {e}"))?;
        passed[i / 20 % 20][i % 20] &= pass;
    }
    Ok(passed.map(|category| category.into_iter().filter(|p| *p).count()))
}

pub(super) fn run(args: &[String]) -> Result<bool> {
    let plan = |file: &str| fs::read(file).map_err(|e| format!("{file}: {e}"));
    match args {
        [mode] if mode == "template" => println!("{:#}", template()),
        [mode, file] if mode == "blank" => println!("{}", blank(&plan(file)?)?),
        [mode, file, data] if mode == "verify" => {
            let scores = verify(&plan(file)?, &read(data)?)?;
            for (category, points) in categories().iter().zip(scores) {
                println!(
                    "{}  {:.1}/10",
                    category["category"].as_str().unwrap(),
                    points as f64 / 2.
                );
            }
            let pass = scores == [20; 20];
            println!(
                "Odyssey 10/10 for declared setups only  {}",
                if pass { "PASS" } else { "HOLD" }
            );
            println!("Dolphin comparison  NOT ASSESSED");
            return Ok(pass);
        }
        _ => {
            return Err(
                "usage: quality-gate odyssey template | blank PLAN | verify PLAN REPORT".into(),
            );
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOPS: [&str; 6] = ["KDE", "GNOME", "XFCE", "CINNAMON", "HYPRLAND", "SWAY"];

    fn fixture(desktops: &[&str]) -> (Vec<u8>, Value) {
        let mut plan = template();
        plan[1] = json!("synthetic-protocol");
        plan[2] = Value::Array(
            desktops
                .iter()
                .map(|name| {
                    json!([
                        name,
                        sha256(name.as_bytes()),
                        sha256(b"synthetic executable")
                    ])
                })
                .collect(),
        );
        let bytes = serde_json::to_vec(&plan).unwrap();
        let mut report = blank(&bytes).unwrap();
        let rows = report[2].as_array_mut().unwrap();
        assert_eq!(rows.len(), desktops.len() * 400);
        for (index, row) in rows.iter_mut().enumerate() {
            row[6] = json!("synthetic-reviewer");
            row[7] = json!(format!("observation-{index}"));
            row[8] = json!(format!("evidence-{index}"));
            row[9] = json!(true);
        }
        (bytes, report)
    }

    #[test]
    fn one_or_six_setups_require_every_unaided_check() {
        for desktops in [&DESKTOPS[..1], &DESKTOPS[..]] {
            let (plan, mut report) = fixture(desktops);
            assert_eq!(verify(&plan, &report).unwrap(), [20; 20]);
            let dir = tempfile::tempdir().unwrap();
            let protocol = dir.path().join("plan");
            let evidence = dir.path().join("report");
            fs::write(&protocol, &plan).unwrap();
            let args = [
                "odyssey".to_string(),
                "verify".to_string(),
                protocol.to_str().unwrap().to_owned(),
                evidence.to_str().unwrap().to_owned(),
            ];
            fs::write(&evidence, report.to_string()).unwrap();
            assert_eq!(crate::run(&args), Ok(true));
            let row = report[2].as_array_mut().unwrap().last_mut().unwrap();
            assert_eq!(row[0], *desktops.last().unwrap());
            assert_eq!(row[5], "independent_use");
            row[9] = json!(false);
            row[10] = json!("issue-1");
            assert_eq!(verify(&plan, &report).unwrap()[19], 19);
            fs::write(&evidence, report.to_string()).unwrap();
            assert_eq!(crate::run(&args), Ok(false));
            report[2].as_array_mut().unwrap().pop();
            fs::write(&evidence, report.to_string()).unwrap();
            assert!(crate::run(&args).unwrap_err().contains("INCOMPLETE"));
        }
    }

    #[test]
    fn rejects_duplicate_or_mismatched_rows_and_missing_references() {
        let (plan, report) = fixture(&DESKTOPS[..1]);
        assert!(verify(&plan, &blank(&plan).unwrap()).is_err());
        for (column, value) in [
            (0, json!("SWAY")),
            (1, json!(sha256(b"other setup"))),
            (2, json!(sha256(b"other executable"))),
            (3, json!(2)),
            (4, json!(2)),
            (5, json!("independent_use")),
            (6, json!(" ")),
            (7, Value::Null),
            (8, json!("")),
            (9, Value::Null),
            (9, json!(false)),
            (10, json!("issue-on-passing-check")),
        ] {
            let mut bad = report.clone();
            bad[2][0][column] = value;
            assert!(
                verify(&plan, &bad).is_err(),
                "accepted changed column {column}"
            );
        }
        let mut duplicate = report.clone();
        duplicate[2][399] = duplicate[2][398].clone();
        assert!(verify(&plan, &duplicate).is_err());
    }

    #[test]
    fn plan_bytes_register_and_checks_are_frozen() {
        let (mut bytes, mut report) = fixture(&DESKTOPS[..1]);
        let plan: Value = serde_json::from_slice(&bytes).unwrap();
        bytes.push(b'\n');
        assert!(verify(&bytes, &report).is_err());
        let mut wrong = plan.clone();
        wrong[1] = json!("other-protocol");
        assert!(verify(&serde_json::to_vec(&wrong).unwrap(), &report).is_err());
        report[1] = json!(sha256(b"other plan"));
        assert!(verify(&serde_json::to_vec(&plan).unwrap(), &report).is_err());
        for (index, bad) in [
            (0, json!("quality-v1")),
            (1, Value::Null),
            (2, json!([])),
            (2, json!([plan[2][0], plan[2][0]])),
            (2, json!([["KDE", "invalid", "invalid"]])),
            (3, json!(sha256(b"different scenarios"))),
            (4, json!(CHECKS[..4])),
        ] {
            let mut changed = plan.clone();
            changed[index] = bad;
            assert!(blank(&serde_json::to_vec(&changed).unwrap()).is_err());
        }
    }

    #[test]
    fn an_odyssey_pass_supplies_no_comparative_evidence() {
        let (bytes, report) = fixture(&DESKTOPS[..1]);
        assert_eq!(verify(&bytes, &report).unwrap(), [20; 20]);
        let plan: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(crate::comparisons(&plan, &report).is_err());
        assert!(crate::blank(&plan).is_err());
    }
}
