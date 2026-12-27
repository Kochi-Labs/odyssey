# Odyssey quality and file manager comparison checks

Use this offline example to score a reviewed study. The [register](benchmarks/quality-register.json) defines 20 categories with four numbered scenarios each. Both modes require 400 quality observations per environment. The comparative mode also requires 300 paired comparisons per environment. The tool reads local JSON and has no effect on the installed application.

## Desktop and Orca pilot

Run this discovery study before freezing the formal study. Use a disposable profile on each desktop, obtain consent and keep participant IDs pseudonymous. Recruit a different regular desktop user for each of the twelve sessions, including assistive technology users. Use experienced Orca listeners for the separate speech records. Keep the participant key outside the report.

```sh
cargo run --locked --example quality-gate -- pilot blank > pilot.json
# Fill the observations, preserving the order in the template.
cargo run --locked --example quality-gate -- pilot verify pilot.json
```

The three fields are the version, two rounds of six desktop sessions and six Orca sessions. In each session supply the anonymous participant ID, artifact reference and environment reference in that order. Keep the exact installed executable hash, desktop, session, locale, configuration and fixture in the referenced records. For Orca include the version, voice, output device, verbosity and keyboard layout.

Rotate task order between sessions. Keep the worksheet keys fixed. For each task, enter the first-attempt outcome, elapsed milliseconds (positive integer), a unique observation reference and defect ID. Use `unaided` with a null defect on success. Record `assisted`, `failed`, `blocked` or `unsafe` with a defect on failure. Stop a harmful action before it completes. Preserve corrections, wrong destinations, assistance, focus losses and independently checked file outcomes with each observation.

| Task | Goal to give the participant | Check independently |
|---|---|---|
| download | Find the most recent itinerary. | Right revision among similarly named files. |
| selection | Send only the three starred receipts to Archive. | Exactly the three expected copies, intact originals. |
| density | Fit more photos on screen, then return to the starting layout. | More visible items, restored size and spacing. |
| quick-actions | Locate the available shortcuts for this document without opening it. | Correct document and menu, no unintended action. |
| interrupted-copy | Check a transfer that stopped yesterday and preserve both versions. | Compare both files against the fixture. No overwrite. |
| restore | Return a discarded draft to its project. | Exact path and contents. |

For each Orca row enter a summary of what the listener heard, whether they completed the task unaided with correct speech (boolean), a unique observation reference and a defect ID on failure. Record key sequence and focus transitions in each observation. Cover recycled filenames, range selection and sorting in both views, pane switches and empty search, keyboard navigation into and out of Quick Actions, slider units, conflict choices, operation outcome and recovery. Any focus trap, missed critical state or wrong item counts as a failure. Automated accessibility queries or speech logs alone cannot fill these fields.

Exit 0 means each routine task reached five of six unaided completions in round two and there were no critical or speech failures. Exit 1 holds the pilot. Exit 2 means evidence is missing or malformed. Check every desktop-specific defect even when the threshold passes. Keep failed reports and retest in a separate report. A reviewer must verify consent, independence and evidence manually. The pilot supplies no formal score.

## Odyssey-only study

Use `odyssey-v1` to assess a 10/10 target for Odyssey alone. Choose the environments and sign the study protocol before gathering results. Run these commands from the workspace root and keep the files in a fresh directory.

```sh
study=$(mktemp -d "$HOME/odyssey-study.XXXXXXXX")
cargo run --locked --example quality-gate -- odyssey template > "$study/plan.json"
# Replace placeholders and freeze the reviewed plan before collecting evidence.
sha256sum "$study/plan.json"
cargo run --locked --example quality-gate -- odyssey blank "$study/plan.json" > "$study/report.json"
# Have independent reviewers enter observations against the frozen plan.
cargo run --locked --example quality-gate -- odyssey verify "$study/plan.json" "$study/report.json"
```

The plan is `["odyssey-v1", protocol_id, setups, register_sha256, checks]`. Keep the generated register digest and five check names intact. Each setup is `[environment_id, environment_sha256, artifact_sha256]`. Use a unique ID and the lowercase SHA-256 digests of the environment description and tested Odyssey executable. Preserve the files, digests and signed protocol independently. Include the desktop, session, OS, language, configuration and workload in the description. Define task outcomes, safe failure, accessible use, efficiency thresholds and independent unaided use in the protocol.

One setup generates 400 rows. One setup each for KDE, GNOME, XFCE, CINNAMON, HYPRLAND and SWAY generates 2,400 rows. Results apply only to the declared setups. Check [release matrix](release-matrix.md) coverage separately.

The report is `["odyssey-v1", plan_sha256, rows]`. Even a whitespace change to the frozen plan invalidates its digest. Keep every generated row in order, with category IDs and scenario numbers starting at 1.

```text
[environment_id, environment_sha256, artifact_sha256, category_id, scenario_number, check, reviewer_id, observation_id, evidence_id, passed, defect_id]
```

Enter anonymous references to the reviewer, observation and supporting raw evidence. Enter a JSON boolean for `passed`. A failure requires a defect ID. A pass requires `null` in that field. For `independent_use`, an uninvolved reviewer must complete the scenario unaided. The tool checks reference fields and consistency with the plan. Reviewers must verify the actual evidence, files, independence and signatures separately.

| Result | Exit | Meaning |
| --- | --- | --- |
| PASS | 0 | Every check passed on every declared setup. Each category earned 10/10. |
| HOLD | 1 | The study is complete and at least one check failed, including any unaided-use failure. A scenario check earns its half-point only if it passes everywhere. |
| INCOMPLETE | 2 | Evidence is missing, duplicated, out of order, malformed or inconsistent with the frozen plan. |

An Odyssey-only result leaves the Dolphin comparison unassessed. It cannot establish superiority or qualify a release. The remaining instructions cover comparative studies.

## Choose a comparison

Generate a separate plan for each peer with `cargo run --locked --example quality-gate -- template explorer`, `template finder`, `template nautilus` or `template dolphin`. The first three set the version field to `quality-v1-explorer`, `quality-v1-finder` or `quality-v1-nautilus`. Dolphin keeps the original `quality-v1` format. The comparator travels with the plan, appears on worksheets and labels the final verdict. A report submitted with another plan is rejected.

The example below uses Dolphin. Substitute your selected peer throughout, including its artifact ID. Identify both platforms and versions in the environment description. For cross-platform trials, keep identical file contents, match hardware and cache conditions, and define one observable completion signal before testing. Compare the full desktop experience where the systems differ. Leave an unavailable measure incomplete. Never combine timings from incompatible environments.

## Prepare the comparative study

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

Each quality check earns 0.5 points only if it passes in every declared environment. The standard `verify` command requires 19 of 20 checks per category and every mandatory check. Only independent use is optional for scoring, and it still needs evidence.

Each comparison needs a lower confidence bound strictly above the margin. A perfect observed tie counts separately when both applications meet every expected outcome for a registered fraction measure. Every comparison must win or tie perfectly, with at least one win across the study.

Verification exits 0 when both decisions pass, 1 on a complete study with a hold, and 2 for missing, malformed or mismatched evidence. Check both printed decisions. This tool trusts the supplied identifiers, signatures, reviewer independence, environment coverage, study design and interval calculations. Verify them separately. A pass alone cannot authorize a release or establish an advantage outside the study.

## Require 10/10 against Dolphin

Use the same frozen Dolphin plan and comparative report for the stricter decision.

```sh
cargo run --locked --example quality-gate -- verify-perfect plan.json report.json
```

The command requires all 20 checks in each of 20 categories on every declared setup. A single unaided-use failure anywhere puts the study on hold. Each comparison must still clear the predeclared margin or show an exact perfect tie, with at least one clear win overall. For example, 100 correct outcomes out of 100 for both applications qualifies as a perfect tie. Matching 99 out of 100 blocks the claim. Equal timings, memory readings or other sampled costs cannot establish perfection, even if both counters read zero.

The exit codes above apply. A different peer, an empty environment list or missing evidence yields exit 2. Preserve the separate baseline performance checks and the independent review records alongside a passing report. The score covers only the tested builds and conditions.
