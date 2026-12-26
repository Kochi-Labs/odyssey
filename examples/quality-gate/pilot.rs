//! Moderated discovery sessions are deliberately separate from the signed
//! Odyssey study. No pilot observation contributes to a release score.
use super::{HashSet, Result, Value, array, defect, identifier, json, read};

const DESKTOPS: [&str; 6] = ["KDE", "GNOME", "XFCE", "CINNAMON", "HYPRLAND", "SWAY"];
const TASKS: [&str; 6] = [
    "download",
    "selection",
    "density",
    "quick-actions",
    "interrupted-copy",
    "restore",
];
const SPEECH: [&str; 4] = [
    "rows-and-sort",
    "panes-and-search",
    "menu-and-slider",
    "conflict-and-recovery",
];

fn blank() -> Value {
    let sessions: Vec<_> = (1..=2)
        .flat_map(|round| {
            DESKTOPS.map(|desktop| {
                let tasks: Vec<_> = TASKS.map(|key| json!([key, null, null, null, null])).into();
                json!([round, desktop, null, null, null, tasks])
            })
        })
        .collect();
    let orca = DESKTOPS.map(|desktop| {
        let tasks = SPEECH.map(|key| json!([key, null, null, null, null]));
        json!([desktop, null, null, null, tasks])
    });
    json!(["pilot-v1", sessions, orca])
}

fn require_ids(fields: &[Value]) -> Result<()> {
    if !fields.iter().all(identifier) {
        return Err("missing participant, build or environment reference".into());
    }
    Ok(())
}

fn assess(report: &Value) -> Result<([usize; 6], bool)> {
    let [version, sessions, orca] = array(report)? else {
        return Err("invalid pilot format".into());
    };
    let mut people = HashSet::new();
    let mut evidence = HashSet::new();
    let mut successes = [0; 6];
    let mut blocked = false;
    if version != "pilot-v1" || array(sessions)?.len() != 12 || array(orca)?.len() != 6 {
        return Err("expected two rounds and six Orca sessions".into());
    }
    for (i, row) in array(sessions)?.iter().enumerate() {
        let fields = array(row)?;
        let [round, desktop, person, _, _, tasks] = fields else {
            return Err("invalid pilot session".into());
        };
        if *round != 1 + i / 6
            || *desktop != DESKTOPS[i % 6]
            || !people.insert(person)
            || array(tasks)?.len() != TASKS.len()
        {
            return Err(format!("unexpected or repeated session {}", i + 1));
        }
        require_ids(&fields[2..5])?;
        for (index, task) in array(tasks)?.iter().enumerate() {
            let [name, outcome, elapsed, id, issue] = array(task)? else {
                return Err("invalid task".into());
            };
            if *name != TASKS[index]
                || !identifier(id)
                || !evidence.insert(id)
                || elapsed.as_u64().is_none_or(|n| n == 0)
            {
                return Err(format!(
                    "missing or invalid observation for {desktop} {name}"
                ));
            }
            let ok = match outcome.as_str() {
                Some("unaided") => true,
                Some("assisted" | "failed") => false,
                Some("unsafe" | "blocked") => {
                    blocked = true;
                    false
                }
                _ => return Err(format!("missing task outcome for {desktop} {name}")),
            };
            defect(ok, issue)?;
            if *round == 2 && ok {
                successes[index] += 1;
            }
        }
    }
    for (i, row) in array(orca)?.iter().enumerate() {
        let fields = array(row)?;
        let [desktop, _, _, _, tasks] = fields else {
            return Err("invalid Orca session".into());
        };
        require_ids(&fields[1..4])?;
        if *desktop != DESKTOPS[i] || array(tasks)?.len() != SPEECH.len() {
            return Err("incomplete desktop speech coverage".into());
        }
        for (index, task) in array(tasks)?.iter().enumerate() {
            let [name, heard, completed, id, issue] = array(task)? else {
                return Err("invalid Orca task".into());
            };
            if *name != SPEECH[index]
                || !identifier(heard)
                || !identifier(id)
                || !evidence.insert(id)
            {
                return Err(format!("missing or repeated speech evidence on {desktop}"));
            }
            let ok = completed.as_bool().ok_or("missing listener verdict")?;
            defect(ok, issue)?;
            blocked |= !ok;
        }
    }
    Ok((successes, blocked))
}

pub(super) fn run(args: &[String]) -> Result<bool> {
    match args {
        [mode] if mode == "blank" => println!("{:#}", blank()),
        [mode, file] if mode == "verify" => {
            let (counts, blocked) = assess(&read(file)?)?;
            for (task, count) in TASKS.iter().zip(counts) {
                println!("{task}  {count}/6 unaided in round two");
            }
            if blocked {
                eprintln!("Critical usability or speech failure");
            }
            let clear = !blocked && counts.iter().all(|&count| count >= 5);
            println!(
                "Pilot only — {}",
                if clear { "threshold met" } else { "HOLD" }
            );
            return Ok(clear);
        }
        _ => return Err("usage: quality-gate pilot blank | pilot verify REPORT".into()),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Value {
        let mut report = blank();
        for idx in [1, 2] {
            for (i, row) in report[idx].as_array_mut().unwrap().iter_mut().enumerate() {
                let start = if idx == 1 { 2 } else { 1 };
                row[start] = json!(format!("person-{i}"));
                row[start + 1] = json!("artifact");
                row[start + 2] = json!("environment");
                for (j, task) in row[start + 3]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .enumerate()
                {
                    task[1] = json!(if idx == 1 {
                        "unaided"
                    } else {
                        "heard the selected filename"
                    });
                    task[2] = if idx == 1 { json!(100) } else { json!(true) };
                    task[3] = json!(format!("observation-{idx}-{i}-{j}"));
                }
            }
        }
        report
    }
    #[test]
    fn pilot_rejects_incomplete_and_reused_observations() {
        assert!(assess(&blank()).is_err());
        let mut data = fixture();
        assert_eq!(assess(&data).unwrap(), ([6; 6], false));
        data[1][6][2] = data[1][0][2].clone();
        assert!(assess(&data).is_err());
        let mut data = fixture();
        data[2][0][4][0][3] = data[1][0][5][0][3].clone();
        assert!(assess(&data).is_err());
    }
    #[test]
    fn second_round_counts_cannot_override_critical_failures() {
        let mut data = fixture();
        for i in [6, 8] {
            data[1][i][5][2][1] = json!("assisted");
            data[1][i][5][2][4] = json!("issue");
        }
        assert_eq!(assess(&data).unwrap().0[2], 4);
        let mut data = fixture();
        data[2][5][4][2][2] = json!(false);
        data[2][5][4][2][4] = json!("issue");
        assert_eq!(assess(&data).unwrap(), ([6; 6], true));
    }
}
