use super::*;

fn study() -> (Value, Value) {
    let mut plan = template();
    plan[1] = json!("signed-plan-id");
    plan[2] = json!([
        ["kde", "artifact-a", "artifact-b"],
        ["xfce", "artifact-a", "artifact-c"]
    ]);
    for rule in plan[3].as_array_mut().unwrap() {
        rule[3] = json!(0.05);
        rule[4] = json!(100);
    }
    let mut report = blank(&plan).unwrap();
    for row in report[1].as_array_mut().unwrap() {
        row[4] = json!("reviewer");
        row[5] = json!("evidence-id");
        row[6] = json!(true);
    }
    for row in report[2].as_array_mut().unwrap() {
        row[4] = json!("reviewer");
        row[5] = json!("evidence-id");
        row[6] = json!(100);
        row[7] = json!(["simultaneous-95", 0.09, 0.11]);
        if row[8].is_array() {
            row[8] = json!([100, 90, 100]);
        }
    }
    (plan, report)
}

fn fail(report: &mut Value, i: usize) {
    report[1][i][6] = json!(false);
    report[1][i][7] = json!("issue-1");
}

fn verify(mode: &str, plan: &Value, report: &Value) -> Result<bool> {
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, value: &Value| {
        let path = dir.path().join(name);
        fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        path.to_str().unwrap().to_owned()
    };
    run(&[
        mode.to_owned(),
        write("plan.json", plan),
        write("report.json", report),
    ])
}

#[test]
fn perfect_requires_unaided_use_in_the_last_category_and_environment() {
    let (plan, mut report) = study();
    assert!(verify("verify-perfect", &plan, &report).unwrap());
    let last = report[1].as_array().unwrap().len() - 1;
    assert_eq!(report[1][last][3], "independent_use");
    fail(&mut report, last);
    assert!(verify("verify", &plan, &report).unwrap());
    assert!(!verify("verify-perfect", &plan, &report).unwrap());
}

#[test]
fn perfect_only_accepts_ties_at_an_exact_endpoint() {
    let (plan, mut report) = study();
    report[2][0][7] = json!(["simultaneous-95", -0.01, 0.01]);
    report[2][0][8] = json!([100, 100, 100]);
    assert!(verify("verify-perfect", &plan, &report).unwrap());
    report[2][0][8] = json!([99, 99, 100]);
    report[2][0][9] = json!("issue-2");
    assert!(!verify("verify-perfect", &plan, &report).unwrap());
    report[2][0][8] = json!([100, 100, 100]);
    report[2][0][9] = Value::Null;
    // A zero improvement in time can never be a perfect tie.
    report[2][3][7] = json!(["simultaneous-95", 0, 0]);
    report[2][3][9] = json!("issue-3");
    assert!(!verify("verify-perfect", &plan, &report).unwrap());
}

#[test]
fn perfect_requires_complete_dolphin_comparisons() {
    let (mut other, mut own) = study();
    other[0] = peer_template("finder").unwrap()[0].clone();
    own[0] = other.clone();
    assert!(verify("verify", &other, &own).unwrap());
    assert!(verify("verify-perfect", &other, &own).is_err());
    let (mut plan, mut report) = study();
    report[2].as_array_mut().unwrap().pop();
    assert!(verify("verify-perfect", &plan, &report).is_err());
    plan[2] = json!([]);
    assert!(verify("verify-perfect", &plan, &json!([plan, [], []])).is_err());
}

#[test]
fn perfect_quality_without_comparisons_cannot_support_superiority() {
    let (plan, mut report) = study();
    report[2] = json!([]);
    assert_eq!(quality(&plan, &report).unwrap().points, [20; 20]);
    assert!(comparisons(&plan, &report).is_err());
}

#[test]
fn nineteen_requires_all_mandatory_checks_across_environments() {
    let (plan, mut report) = study();
    let clean = quality(&plan, &report).unwrap();
    assert!(clean.passed());
    assert_eq!(clean.points, [20; 20]);
    fail(&mut report, 4);
    fail(&mut report, 404);
    let result = quality(&plan, &report).unwrap();
    assert_eq!(result.points[0], 19);
    assert!(result.passed());
    fail(&mut report, 9);
    assert!(!quality(&plan, &report).unwrap().passed());
    let (_, mut report) = study();
    fail(&mut report, 400);
    let result = quality(&plan, &report).unwrap();
    assert_eq!(result.points[0], 19);
    assert!(!result.passed());
}

#[test]
fn reject_unreviewed_duplicate_missing_or_mismatched_rows() {
    let (plan, report) = study();
    for (column, bad) in [(4, json!(" ")), (5, Value::Null), (6, json!(false))] {
        let mut copy = report.clone();
        copy[1][0][column] = bad;
        assert!(quality(&plan, &copy).is_err());
    }
    let mut copy = report.clone();
    copy[1][1] = copy[1][0].clone();
    assert!(quality(&plan, &copy).is_err());
    copy[2].as_array_mut().unwrap().pop();
    assert!(comparisons(&plan, &copy).is_err());
    copy[0][3][0][3] = json!(0);
    assert!(quality(&plan, &copy).is_err());
}

#[test]
fn only_bounded_exact_ties_and_clear_wins_qualify() {
    let (plan, mut report) = study();
    assert!(comparisons(&plan, &report).unwrap().passed());
    report[2][0][7] = json!(["simultaneous-95", -0.02, 0.02]);
    report[2][0][8] = json!([100, 100, 100]);
    let result = comparisons(&plan, &report).unwrap();
    assert!(result.passed());
    assert_eq!(result.perfect, 1);
    report[2][0][8] = json!([99, 99, 100]);
    report[2][0][9] = json!("issue-2");
    assert!(!comparisons(&plan, &report).unwrap().passed());
    report[2][0][8] = json!([100, 100, 0]);
    assert!(comparisons(&plan, &report).is_err());
    report[2][0][8] = json!([1, 1, 1]);
    report[2][0][9] = Value::Null;
    assert!(comparisons(&plan, &report).is_err());
    assert!(
        !Comparison {
            perfect: 400,
            ..Comparison::default()
        }
        .passed()
    );
}

#[test]
fn timing_is_never_a_perfect_tie_and_margin_is_exclusive() {
    let (plan, mut report) = study();
    let time = &mut report[2][3];
    assert_eq!(time[3], "time");
    time[7] = json!(["simultaneous-95", 0.05, 0.09]);
    time[9] = json!("issue-3");
    assert!(!comparisons(&plan, &report).unwrap().passed());
    report[2][3][8] = json!([100, 100, 100]);
    assert!(comparisons(&plan, &report).is_err());
    report[2][3][8] = Value::Null;
    report[2][3][6] = json!(29);
    assert!(comparisons(&plan, &report).is_err());
}

#[test]
fn predeclared_rules_cannot_drop_a_measure_or_lower_the_sample_floor() {
    let (mut plan, _) = study();
    plan[3][0][4] = json!(29);
    assert!(blank(&plan).is_err());
    plan[3][0][4] = json!(100);
    plan[3].as_array_mut().unwrap().pop();
    assert!(blank(&plan).is_err());
    assert!(blank(&template()).is_err());
}

#[test]
fn bounded_error_free_trials_have_a_floor_but_sampled_costs_do_not() {
    for metric in [
        "Wrong-pane actions",
        "approval errors",
        "orphan processes",
        "failed activations",
    ] {
        assert_eq!(unit(metric), "fraction");
    }
    for metric in ["Crashes per hour", "CPU", "time", "p95 input delay"] {
        assert_ne!(unit(metric), "fraction");
    }
}

#[test]
fn worksheets_balance_all_tasks_without_claiming_evidence() {
    let (plan, _) = study();
    let a = worksheet(&plan, "kde", "A").unwrap();
    let b = worksheet(&plan, "kde", "B").unwrap();
    let tasks = array(&a["tasks"]).unwrap();
    assert_eq!(tasks.len(), 80);
    assert_eq!(
        tasks
            .iter()
            .filter(|t| t["order"][0] == "artifact-a")
            .count(),
        40
    );
    for (x, y) in tasks.iter().zip(array(&b["tasks"]).unwrap().iter().rev()) {
        assert_eq!(x["scenario"], y["scenario"]);
        assert_eq!(x["category"], y["category"]);
        assert_eq!(x["task"], y["task"]);
        assert_eq!(x["order"][0], y["order"][1]);
        assert_eq!(x["order"][1], y["order"][0]);
        assert!(x["outcome"].is_null() && y["evidence"].is_null());
    }
    assert!(quality(&plan, &a).is_err());
    assert!(worksheet(&plan, "missing", "A").is_err());
    assert!(worksheet(&plan, "kde", "C").is_err());
    assert!(worksheet(&template(), "kde", "A").is_err());
}

#[test]
fn named_comparisons_bind_every_report_and_worksheet_to_one_peer() {
    let (original, report) = study();
    assert_eq!(peer_template("dolphin").unwrap(), template());
    assert!(peer_template("unknown").is_err());
    for (slug, name) in [
        ("explorer", "Windows File Explorer"),
        ("finder", "macOS Finder"),
        ("nautilus", "GNOME Files"),
    ] {
        let mut plan = original.clone();
        plan[0] = peer_template(slug).unwrap()[0].clone();
        let sheet = worksheet(&plan, "kde", "A").unwrap();
        assert_eq!(sheet["comparator"], name);
        assert_eq!(sheet["tasks"].as_array().unwrap().len(), 80);
        assert!(comparisons(&plan, &report).is_err());
        let mut own = report.clone();
        own[0] = plan.clone();
        assert!(comparisons(&plan, &own).is_ok());
        assert!(comparisons(&plan, &blank(&plan).unwrap()).is_err());
    }
}
