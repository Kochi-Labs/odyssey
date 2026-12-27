//! Headless scoring of independently reviewed evidence. See docs/quality-gate.md.
use serde_json::{Value, json};
use std::{collections::HashSet, env, fs, process::ExitCode};

#[path = "quality-gate/odyssey.rs"]
mod odyssey;
#[path = "quality-gate/pilot.rs"]
mod pilot;

#[cfg(test)]
#[path = "quality-gate/tests.rs"]
mod tests;

type Result<T> = std::result::Result<T, String>;
const REGISTER: &str = include_str!("../docs/benchmarks/quality-register.json");
const CHECKS: [&str; 5] = [
    "outcome",
    "safe_failure",
    "accessibility",
    "efficiency",
    "independent_use",
];

fn categories() -> Vec<Value> {
    let mut register: Value = serde_json::from_str(REGISTER).unwrap();
    assert_eq!(register["version"], 1);
    let rows = register["categories"].as_array_mut().unwrap();
    assert_eq!(rows.len(), 20);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["id"], index + 1);
        assert_eq!(row["scenarios"].as_array().unwrap().len(), 4);
        assert!(!row["measures"].as_array().unwrap().is_empty());
    }
    std::mem::take(rows)
}

// Only outcomes with a verifiable finite set of expected successes can tie.
// Never infer perfection from an observed zero in a sampled resource counter.
fn unit(measure: &str) -> &'static str {
    match measure {
        "Unaided completion"
        | "Correct target"
        | "Correct volume"
        | "Contents"
        | "Lost or replaced entries"
        | "completion"
        | "Correct names"
        | "Precision"
        | "recall"
        | "Correct identity"
        | "Correct first frame"
        | "Output manifest"
        | "Correct bytes"
        | "Persisted state"
        | "Successful task"
        | "Correct working directory"
        | "Correct handler"
        | "Completion"
        // Score error-free trials. Preserve raw event counts in the study.
        | "errors"
        | "Clipping"
        | "missed controls"
        | "task errors"
        | "Wrong-pane actions"
        | "focus errors"
        | "unresolved collisions"
        | "stale output"
        | "unrelated changes"
        | "approval errors"
        | "orphan processes"
        | "label errors"
        | "failed activations" => "fraction",
        "user preference" | "comprehension" => "absolute-higher",
        "actions" | "steps" | "redundant queries" | "retries" | "round trips"
        | "Crashes per hour" => "absolute-lower",
        _ => "relative-cost",
    }
}

fn template() -> Value {
    let mut rules = Vec::new();
    for c in categories() {
        for m in c["measures"].as_array().unwrap() {
            let name = m.as_str().unwrap();
            rules.push(json!([c["id"], name, unit(name), null, null]));
        }
    }
    json!(["quality-v1", null, [[null, null, null]], rules])
}

// Freeze the comparator into the reviewed plan. A report embeds that
// exact plan, so evidence cannot be replayed against a different peer.
fn comparator(plan: &Value) -> Result<&'static str> {
    match plan[0].as_str() {
        Some("quality-v1") => Ok("Dolphin"),
        Some("quality-v1-explorer") => Ok("Windows File Explorer"),
        Some("quality-v1-finder") => Ok("macOS Finder"),
        Some("quality-v1-nautilus") => Ok("GNOME Files"),
        _ => Err("unknown comparison protocol".into()),
    }
}

fn peer_template(peer: &str) -> Result<Value> {
    let mut plan = template();
    if peer != "dolphin" {
        plan[0] = json!(format!("quality-v1-{peer}"));
    }
    comparator(&plan)?;
    Ok(plan)
}

fn identifier(v: &Value) -> bool {
    v.as_str()
        .is_some_and(|s| !s.trim().is_empty() && s.trim() == s && !s.contains(char::is_control))
}

fn array(v: &Value) -> Result<&[Value]> {
    v.as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "expected an array".into())
}

fn number(v: &Value) -> Result<f64> {
    v.as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| "expected finite number".into())
}

fn count(v: &Value) -> Result<u64> {
    v.as_u64()
        .ok_or_else(|| "expected an unsigned count".into())
}

fn blank(plan: &Value) -> Result<Value> {
    let skeleton = template();
    if array(plan)?.len() != 4 || !identifier(&plan[1]) {
        return Err("expected quality-v1 and a signed protocol ID".into());
    }
    comparator(plan)?;
    let rules = array(&plan[3])?;
    let expected = array(&skeleton[3])?;
    if rules.len() != expected.len() {
        return Err("incomplete measure list".into());
    }
    for (r, e) in rules.iter().zip(expected) {
        if array(r)?.len() != 5 || array(r)?[..3] != array(e)?[..3] {
            return Err(format!("expected rule {e}"));
        }
        let min = if r[1] == "p95 input delay" { 100 } else { 30 };
        let margin = number(&r[3])?;
        if count(&r[4])? < min
            || margin <= 0.
            || (r[2] == "relative-cost" && margin < 0.05)
            || (r[2] == "fraction" && margin >= 1.)
        {
            return Err(format!("invalid margin or sample size for {}", r[1]));
        }
    }
    let mut ids = HashSet::new();
    let mut checks = Vec::new();
    let mut metrics = Vec::new();
    let categories = categories();
    for env in array(&plan[2])? {
        let fields = array(env)?;
        if fields.len() != 3
            || !fields.iter().all(identifier)
            || env[1] == env[2]
            || !ids.insert(env[0].as_str().unwrap())
        {
            return Err("expected unique environment and distinct artifact IDs".into());
        }
        for c in &categories {
            for scenario in 1..=4 {
                for check in CHECKS {
                    checks.push(json!([
                        env[0], c["id"], scenario, check, null, null, null, null
                    ]));
                }
                for rule in rules.iter().filter(|r| r[0] == c["id"]) {
                    let exact = if rule[2] == "fraction" {
                        json!([null, null, null])
                    } else {
                        Value::Null
                    };
                    metrics.push(json!([
                        env[0], c["id"], scenario, rule[1], null, null, rule[4], null, exact, null
                    ]));
                }
            }
        }
    }
    if ids.is_empty() {
        return Err("missing environments".into());
    }
    Ok(json!([plan, checks, metrics]))
}

// Require the generated order. A duplicate cannot replace a missing observation.
fn rows<'a>(plan: &Value, report: &'a Value, section: usize) -> Result<&'a [Value]> {
    if array(report)?.len() != 3 || report[0] != *plan {
        return Err("report does not match frozen plan".into());
    }
    let shape = blank(plan)?;
    let expected = array(&shape[section])?;
    let actual = array(&report[section])?;
    if actual.len() != expected.len() {
        return Err(format!(
            "expected {} rows, got {}",
            expected.len(),
            actual.len()
        ));
    }
    for (r, e) in actual.iter().zip(expected) {
        if array(r)?.len() != array(e)?.len()
            || array(r)?[..4] != array(e)?[..4]
            || !identifier(&r[4])
            || !identifier(&r[5])
        {
            return Err(format!("missing reviewer, evidence or expected row {e}"));
        }
    }
    Ok(actual)
}

fn defect(pass: bool, id: &Value) -> Result<()> {
    if (pass && id.is_null()) || (!pass && identifier(id)) {
        Ok(())
    } else {
        Err("only failed observations require a defect ID".into())
    }
}

struct Quality {
    points: [usize; 20],
    mandatory: bool,
}

impl Quality {
    fn passed(&self) -> bool {
        self.mandatory && self.points.iter().all(|p| *p >= 19)
    }
}

fn quality(plan: &Value, report: &Value) -> Result<Quality> {
    let mut checks = [[true; 20]; 20];
    let mut mandatory = true;
    for (i, r) in rows(plan, report, 1)?.iter().enumerate() {
        let pass = r[6]
            .as_bool()
            .ok_or_else(|| format!("missing outcome at check {}", i + 1))?;
        defect(pass, &r[7])?;
        checks[i / 20 % 20][i % 20] &= pass;
        mandatory &= pass || r[3] == "independent_use";
    }
    Ok(Quality {
        points: checks.map(|c| c.into_iter().filter(|p| *p).count()),
        mandatory,
    })
}

#[derive(Default)]
struct Comparison {
    wins: usize,
    perfect: usize,
    blocked: usize,
}

impl Comparison {
    fn passed(&self) -> bool {
        self.wins > 0 && self.blocked == 0
    }
}

fn comparisons(plan: &Value, report: &Value) -> Result<Comparison> {
    let mut result = Comparison::default();
    for r in rows(plan, report, 2)? {
        let rule = array(&plan[3])?
            .iter()
            .find(|m| m[0] == r[1] && m[1] == r[3])
            .unwrap();
        let ci = &r[7];
        if r[6] != rule[4] || array(ci)?.len() != 3 || ci[0] != "simultaneous-95" {
            return Err(format!("invalid sample size or interval for {}", r[3]));
        }
        let (lo, hi) = (number(&ci[1])?, number(&ci[2])?);
        if lo > hi || (rule[2] == "relative-cost" && hi > 1.) {
            return Err("invalid interval".into());
        }
        let mut perfect = false;
        if rule[2] == "fraction" {
            let [a, b, n] = array(&r[8])? else {
                return Err("expected two success counts and denominator".into());
            };
            let (a, b, n) = (count(a)?, count(b)?, count(n)?);
            if n < count(&r[6])? || n > 1 << 53 || a > n || b > n {
                return Err(
                    "expected at least one exact outcome per pair and counts representable in f64"
                        .into(),
                );
            }
            let delta = (a as f64 - b as f64) / n as f64;
            if lo < -1. || hi > 1. || delta < lo || delta > hi {
                return Err("fraction counts disagree with interval".into());
            }
            perfect = a == n && b == n;
        } else if !r[8].is_null() {
            return Err("unexpected success counts".into());
        }
        let win = lo > number(&rule[3])?;
        defect(win || perfect, &r[9])?;
        if win {
            result.wins += 1
        } else if perfect {
            result.perfect += 1
        } else {
            result.blocked += 1
        }
    }
    Ok(result)
}

fn read(path: &str) -> Result<Value> {
    let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{path}: {e}"))
}

// A facilitator's worksheet cannot be submitted as an observation report.
// Alternate the first application inside each category. The second cohort
// reverses both the task order and the first application for every task.
fn worksheet(plan: &Value, environment: &str, cohort: &str) -> Result<Value> {
    blank(plan)?;
    let env = array(&plan[2])?
        .iter()
        .find(|env| env[0] == environment)
        .ok_or("environment is not in the reviewed plan")?;
    let reverse = match cohort {
        "A" => false,
        "B" => true,
        _ => return Err("expected cohort A or B".into()),
    };
    let mut tasks = Vec::new();
    for category in categories() {
        for (index, scenario) in array(&category["scenarios"])?.iter().enumerate() {
            let order = if (index % 2 == 0) ^ reverse {
                [&env[1], &env[2]]
            } else {
                [&env[2], &env[1]]
            };
            tasks.push(json!({
                "category":category["id"],"scenario":index+1,"task":scenario,
                "order":order,"evidence":null,"outcome":null,"defect":null
            }));
        }
    }
    if reverse {
        tasks.reverse();
    }
    Ok(
        json!({"protocol":plan[1],"comparator":comparator(plan)?,"environment":environment,"cohort":cohort,"tasks":tasks}),
    )
}

fn run(args: &[String]) -> Result<bool> {
    match args {
        [mode, rest @ ..] if mode == "pilot" => return pilot::run(rest).map_err(|e| format!("Pilot INCOMPLETE — {e}")),
        [mode, rest @ ..] if mode == "odyssey" => return odyssey::run(rest).map_err(|e| format!("Odyssey study INCOMPLETE — {e}")),
        [mode, peer] if mode == "template" => println!("{:#}", peer_template(peer)?),
        [mode] if mode == "template" => println!("{:#}", template()),
        [mode,file,environment,cohort] if mode=="worksheet"=>println!("{:#}",worksheet(&read(file)?,environment,cohort)?),
        [mode, file] if mode == "blank" => println!("{}", blank(&read(file)?)?),
        [mode, file, data] if mode == "verify" || mode == "verify-perfect" => {
            let (plan, report) = (read(file)?, read(data)?);
            let peer = comparator(&plan)?;
            let perfect = mode == "verify-perfect";
            if perfect && peer != "Dolphin" {
                return Err("verify-perfect requires a Dolphin study".into());
            }
            let meets_target = |q: &Quality| q.passed() && (!perfect || q.points == [20; 20]);
            let scores = quality(&plan, &report);
            let comparison = comparisons(&plan, &report);
            match &scores {
                Ok(q) => {
                    for (c, p) in categories().iter().zip(q.points) {
                        println!(
                            "{}  {:.1}/10",
                            c["category"].as_str().unwrap(),
                            p as f64 / 2.
                        );
                    }
                    let label = if perfect { "Quality (20/20 required)" } else { "Quality" };
                    println!("{label}  {}", if meets_target(q) { "PASS" } else { "HOLD" });
                }
                Err(e) => eprintln!("Quality incomplete — {e}"),
            }
            match &comparison {
                Ok(c) => println!(
                    "{peer} comparison  {}  {} wins, {} perfect ties, {} blocked",
                    if c.passed() { "PASS" } else { "HOLD" },
                    c.wins,
                    c.perfect,
                    c.blocked
                ),
                Err(e) => eprintln!("{peer} comparison incomplete — {e}"),
            }
            return match (scores, comparison) {
                (Ok(q), Ok(c)) => Ok(meets_target(&q) && c.passed()),
                _ => Err("incomplete evidence".into()),
            };
        }
        _ => return Err("usage: quality-gate pilot blank | pilot verify REPORT | template [dolphin|explorer|finder|nautilus] | odyssey template | worksheet PLAN ENVIRONMENT A|B | [odyssey] blank PLAN | [odyssey] verify PLAN REPORT | verify-perfect PLAN REPORT".into()),
    }
    Ok(true)
}

fn main() -> ExitCode {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
