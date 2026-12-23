# Odyssey quality and Dolphin comparison checks

Use this offline example to score a reviewed study. The [register](benchmarks/quality-register.json) defines 20 categories with four numbered scenarios each. Every declared environment requires 400 quality observations and 300 paired comparisons. The tool reads local JSON and has no effect on the installed application.

## Prepare the study

Run from the workspace root in a fresh evidence directory of your choosing. Keep raw measurements, the signed study protocol, and their immutable identifiers with the report.

```sh
cargo test --locked --example quality-gate
cargo run --locked --example quality-gate -- template > plan.json
# Complete, independently review and freeze plan.json before gathering results.
cargo run --locked --example quality-gate -- blank plan.json > report.json
# Enter the reviewed observations in report.json.
cargo run --locked --example quality-gate -- verify plan.json report.json
```

The plan is a JSON array `["quality-v1", protocol_id, environments, rules]`. Replace the null placeholders. Use a separate environment row `[environment_id, odyssey_artifact_id, dolphin_artifact_id]` for every required session, language and workload condition in the protocol. Keep identifiers nonempty and free of personal data. Use digest references to immutable artifacts. List all required environments before measuring.

Each generated rule has the form `[category_id, measure, unit, margin, pairs]`. Keep the generated order, IDs, names and units. Supply a positive practical margin and fixed pair count for each rule. Use at least 30 pairs, at least 100 for p95, and more where the study design requires it. Specify the fixture, exact success criteria, sampling and multiplicity correction, reviewer, expected outcome, units and handling of ties in the signed protocol. For measures spanning multiple costs, retain all component results and use the least favorable improvement with simultaneous coverage. If a required component cannot be assessed, leave the row incomplete.

All intervals express improvement for Odyssey, with positive numbers favoring Odyssey.

| Unit | Improvement | Margin |
| --- | --- | --- |
| `relative-cost` | (Dolphin − Odyssey) / Dolphin for positive Dolphin cost | At least 0.05 |
| `absolute-lower` | Dolphin − Odyssey in the protocol's units | Positive, in those units |
| `absolute-higher` | Odyssey − Dolphin in the protocol's units | Positive, in those units |
| `fraction` | Odyssey success fraction minus Dolphin success fraction | Greater than 0 and below 1 |

For error measures marked `fraction`, count trials completed without that error. Keep the raw event counts as supporting evidence. For example, 100 correct pane choices out of 100 in each application are a perfect observed tie. A measured crash rate of zero over a finite period cannot establish a perfect tie.

For a relative measure with a zero reference, hold the study until a separately reviewed protocol and tool revision support an absolute rule. A zero timer reading cannot establish a perfect result.

## Prepare independent sessions

After the protocol is frozen, generate two facilitator worksheets per environment. For an environment named `kde` run the following commands.

```sh
cargo run --locked --example quality-gate -- worksheet plan.json kde A > kde-a.json
cargo run --locked --example quality-gate -- worksheet plan.json kde B > kde-b.json
```

Each worksheet lists the 80 scenario prompts with the two artifact IDs in trial order. Within each category both applications go first twice. Cohort B reverses the scenario order and swaps the first application for every scenario. Assign cohorts before testing. Divide long sessions into blocks with rest breaks. Give each application the same starting dataset and permissions in a fresh disposable account. Never use participants' own files for destructive tasks.

Get consent before recording. Keep anonymous trial IDs and record assistance, failures, aborted tasks and unexpected changes alongside successes. Preserve evidence separately. Repeat on the frozen desktop matrix after upgrades and extended use. Record active hours, backup and recovery outcomes, build IDs and any change in configuration for every interval. Missing observation time, participants or environments leave those checks open.

Worksheets contain no scores. A completed worksheet cannot substitute for a verified report. An independent reviewer must check observations and enter them against the frozen plan.

## Enter observations

The generated report is `[frozen_plan, checks, comparisons]`. Keep the plan and row order intact. Scenario numbers start at 1 in register order. Each reviewer and evidence field requires a nonempty ID. Evidence must identify the underlying raw observations. Supply a defect ID for a failing check or blocked comparison and JSON `null` for a successful one.

- Checks use `[environment_id, category_id, scenario_number, check, reviewer, evidence, passed, defect]`. Enter a JSON boolean for `passed`. Verify the task outcome, safe failure, accessible use, and efficiency against Odyssey's frozen baseline. The independent use check requires an uninvolved reviewer to complete the task unaided.
- Comparisons use `[environment_id, category_id, scenario_number, measure, reviewer, evidence, pairs, interval, counts, defect]`. The observed pair count must equal the frozen plan. Supply `["simultaneous-95", lower, upper]` from a reviewed analysis covering the full family of comparisons.
- For `fraction`, enter `[odyssey_successes, dolphin_successes, common_denominator]` in counts. Require at least one opportunity per pair and at most 2⁵³ total. For lost or replaced entries, count preserved entries as successes. The observed difference must fall inside the interval. Other measures require `null` for counts.

## Interpret the result

Each quality check earns 0.5 points only if it passes in every declared environment. Each category needs 19 of 20 checks and every mandatory check. Only independent use is optional for scoring, and it still needs evidence.

Each comparison needs a lower confidence bound strictly above the margin. A perfect observed tie counts separately when both applications meet every expected outcome for a registered fraction measure. Every comparison must win or tie perfectly, with at least one win across the study.

Verification exits 0 when both decisions pass, 1 on a complete study with a hold, and 2 for missing, malformed or mismatched evidence. Check both printed decisions. This tool trusts the supplied identifiers, signatures, reviewer independence, environment coverage, study design and interval calculations. Verify them separately. A pass alone cannot authorize a release or establish an advantage outside the study.
