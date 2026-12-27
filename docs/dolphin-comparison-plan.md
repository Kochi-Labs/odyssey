# Odyssey engineering plan for a 10/10 desktop

**Decision at RC.3** · Hold any overall leadership claim. The integration base is `123fe60`, which includes the published RC.3 source and its download sizes. The [stable release plan](stable-1.0.md) still owns packaging, qualification and rollout. This plan adds a stricter comparative decision and identifies the work required for each workflow. Track owners and evidence in the [release register](stable-1.0.csv). Leave a row open until its named reviewer verifies the evidence.

See the [recovery, installation, reliability and performance results](benchmarks/2026-12-27-phase-two.md) for the follow-up implementation. The resource limits and independent usage requirements remain in force.

## Definition of done

The [existing register](benchmarks/quality-register.json) defines 20 categories with four tasks each. Each task must pass correctness, safe failure, accessibility, efficiency and independent use in **every** declared environment. That yields 400 observations per environment and 20 out of 20 in each category. A single missed requirement blocks the target. Never average away lost files or an inaccessible workflow.

[KDE describes Dolphin](https://apps.kde.org/dolphin/) as supporting split views, tabs, direct file actions, extensions and integrated tools. Compare complete outcomes against a frozen installed Dolphin build with the appropriate KIO helpers, codecs and user configuration. A task completed by the desktop or a helper still counts. Report dependencies, feature flags and total resource cost for both. Run identical tasks from fresh disposable profiles, alternate order and include rejected or failed attempts. The [historical counts](performance.md) come from different signals. Measure the first usable sorted view and an independently verified operation result on both desktops.

Require a clear win on **each** registered measure, allowing equality only for fully successful fraction endpoints. Before observing data, register margins, hardware, workloads and all supported combinations. Keep at least 30 paired trials per rule and 100 for input p95. Require the simultaneous 95% lower bound to exceed the chosen margin, at least 5% for relative costs. Keep evidence for all 300 comparisons per environment. A 100% success tie says nothing about latency. Do not treat absent tasks, zero samples, or shared failures as perfect ties. Independent reviewers must inspect the observations and the intervals.

## Execution order

1. **Measure and protect data first (A, B, C).** Freeze RC.3, candidate and probe hashes separately. Rehearse restores on copies. Enable no new background services by default. Block the release on a confirmed performance loss, an unsupported recovery promise or a missing comparison.
2. **Complete user workflows (D, E).** Work in single-subsystem changes with a fixture reproducing the failure, a negative test and a cost measurement. Preserve existing file identities, settings and rollback paths. Carry unresolved defects into the next private candidate.
3. **Qualify (F, G).** Run the desktop and Orca pilot, resolve defects, then freeze the actual installers. Repeat on signed artifact hashes, in both power modes, and after upgrades. An artifact change invalidates its previous qualification.
4. **Release (H).** Obtain owner approval, stage a limited rollout and monitor incidents at 24 hours, 72 hours and day seven. Stop distribution on data loss, failed rollback, startup failure or a confirmed regression. Preserve journals, both sides of incomplete transfers and the last verified package. Do not replay destructive work during rollback.

## Implementation checkpoint

| Scope | In this branch | Next acceptance test |
|---|---|---|
| Transfers and recovery | Local Duplicate joins the protected copy history. Warnings and Operations expose uncovered items. | Fault testing on real volumes and an independent recovery drill. Directory trees and links still have no Duplicate undo. |
| Operations | The open panel updates a single running row on progress. Notifications read new completions only. Errors and partial history surface for review. | Test two windows under sustained transfers with Orca, translated labels and large text. Measure CPU with the panel open and closed. |
| Search | Pack pending sibling names under a shared path. Preserve raw bytes and traversal order. | Compare peak process memory, first hit and cancellation under concurrent filesystem changes. |
| Performance and release | Check tail latency, CPU and memory, require both power modes for qualification, and add a strict perfect-score decision. | The [development screen](benchmarks/2026-12-27-quality-screen.md) missed targets. Profile startup CPU and file-backed mappings before the next release candidate. Run the controlled protocol and independent study. |

**Automated verification on Fedora 44.** At `4fba91d`, `scripts/test-profile.sh default` passed 803 tests including 671 in the application. The `full` profile with VTE and indexing passed 826 including 694 in the application. Each profile ran under Xvfb with a private session bus, included ignored desktop tests, and passed Clippy with warnings denied. The four translation catalogs each passed the 574-message check. The mock screen runner, formatting and whitespace checks passed. These counts include shared tests across the two profiles. All 20 independent scores remain unverified.

**Next work in priority order**

1. Keep destructive operations blocked on uncertain identity. Rehearse interrupted moves and partial history on real filesystems before adding wider Undo coverage. Capture the original path, identity, journal state and outcome for each failure.
2. Profile startup on the same machine. Split mapped files, shared memory and private allocations. Trace directory enumeration and work continuing after the counter appears. Retain only changes that improve the problem cost without increasing another protected measure.
3. Run 12 desktop sessions and six separate Orca sessions, then native-language review. Fix any keyboard trap, clipped critical action or incorrect reading before freezing the candidate.
4. Complete the remaining workflows in the table below using the [release sequence and staffing assumptions](stable-1.0.md#sequence-and-staffing). Confirm package upgrades, rollback, sustained use, AC and battery tests and independent comparisons on frozen final builds.

## Work by subsystem

The IDs below match the scenario register. Run all four tasks in each row. The acceptance examples identify the failures most likely to be missed by happy-path testing.

| ID | Responsible team and code | Change or experiment | Evidence required |
|---|---|---|---|
| 1 | UX · commands, selection | Expose the next safe action where a task stalls. Keep keyboard and pointer routes equivalent. | Independent users find a file, create a folder, undo a move and switch views unaided. Record time and wrong actions. |
| 2 | Design · GTK style and toolbar | Reflow labels and actions before reducing text. Preserve focus and contrast. | Light, dark, high contrast and 200% text at compact widths. No clipped critical control in five languages. |
| 3 | Navigation · directory and file views | Keep selection by identity through resort, rename, refresh and back navigation. | Compare selected byte paths before and after every transition, including duplicate display names. |
| 4 | Navigation · tabs and columns | Preserve each pane's folder, selection, focus and history across narrow layouts, closure and reopening. | Copy between panes at each layout breakpoint. No wrong destination, stranded focus or stale selection. |
| 5 | Storage · footer and sidebar | Share volume readings and suppress hidden queries. Refresh on completed work and mount changes. | Compare with filesystem readings on two mounts. No stale capacity in virtual views or duplicate reads on byte updates. |
| 6 | Storage · jobs and transfer | Bound in-flight work. Check I/O errors, cancellation and collisions at every publication step. | Compare paths, bytes, links, required metadata and unrelated sentinels. Include disk full, read-only and disappearing mounts. |
| 7 | Recovery · undo and local recovery | Keep bounded receipts for verified regular files. Extend tree recovery only with durable descendant identities and a reviewed conflict policy. | Run B02 fault trials. If both copies match after an interrupted move, **ask before completing it**. Preserve both on ambiguity. Test edit, rename, replacement and cancellation. |
| 8 | Storage · bulk rename | Preflight collisions and case changes, persist progress and show the exact remaining set on restart. | Numbered, case-only, cyclic and interrupted batches on case-sensitive and insensitive filesystems. No overwrite or unrelated changes. |
| 9 | Search · walk and optional index | Share parent paths in the pending directory stack. Bound indexing under pressure and verify hits against live files. | Exact recall against an independent manifest. Cold, stale, corrupt and absent indexes. Record cancellation latency, queue bytes and process peak separately. |
| 10 | Library · tags and saved searches | Reconcile tag identity after verified moves. Journal interrupted changes and show conflicts for review. | Reopen bookmarks, tags, ratings and saved filters after move, replacement and restart. Never assign a note to an unrelated replacement. |
| 11 | Media · preview workers | Cancel stale reads, cap aggregate decoder memory and stop helpers when a pane closes. | Rapidly switch image, PDF and video inputs including truncated and oversized media. No stale frame or orphan process. |
| 12 | Archive · readers and writer | Stream listings, extract only reviewed targets and keep partial output private until completion. | Compare manifests and resource peaks for large ZIP, selected extraction, TAR creation and corrupt input. |
| 13 | Network · GIO and transfer review | Make resume conditional on identity, expose recovery choices and bound reconnect attempts. | SFTP, SMB and WebDAV with lost connection, expired access, altered remote and resumed copy. Verify bytes on the server. |
| 14 | Performance · listing and rendering | Profile startup allocations, item reuse and lazy panels. Change one measured bottleneck at a time. | Satisfy both power profiles, folder sizes, stress and mixed-load requirements below. Check helper costs and idle CPU. |
| 15 | UX · customization | Make changes reversible by scope, preserve defaults across migrations and isolate per-folder settings. | Reorder, hide, persist and reset one setting without affecting the others. Verify after reopening and downgrading. |
| 16 | Integrations · action packs | Test authoring, explicit approval, update, disable, rollback and removal. Keep disabled packs dormant. | Independent author completes lifecycle. Changed packs need review. No command execution on install or startup. |
| 17 | Terminal · optional VTE | Create on demand, keep pane ownership explicit and confirm closure with a running child. | Check actual working directory, insertion and focus after pane changes. No stranded child or default-profile cost. |
| 18 | Desktop · installers and Shell | Exercise activation, file associations, upgrades and rollback in clean accounts. Maintain a separate Windows feature matrix. | Seven current x86-64 targets. Verify package contents, two real logins per Linux claim and native Windows DPI, Unicode paths and Shell transfers. |
| 19 | Accessibility · GTK and gettext | Translate complete messages, associate progress with its operation and preserve focus as rows move. | Catalog and placeholder checks plus native speaker and Orca review in English, German, Spanish, French and Malayalam. Test cancellation and destructive prompts. |
| 20 | Release · reliability and operations | Track failures per attempt, retained memory after quiescence and recovery time across upgrades. | Complete the 72-hour soak, independent usage period, archive of failures and rollback drill on the actual signed build. |

## Performance contract

Keep the [existing limits](stable-1.0.md#c-reduce-cost-without-moving-the-delay). Every measured launch count must arrive in under 200 ms for 1,000 and 100,000 files. Median process CPU at count and after settling must each be below 150 ms, and median settled RSS below 50 MiB. Require a populated frame, correct target and zero observed idle ticks. Compare 12 costs at both sizes with RC.3, including after navigation and scrolling. A repeatable slowdown within a percentage allowance still fails. Tail checks add protection against intermittent stalls.

- Start with `scripts/screen-performance.sh BASELINE CANDIDATE NEW_DIRECTORY` on AC. Repeat on battery with `--battery`. The default is 20 alternating pairs per size, five million-entry launches and 1,000 stress launches. Shorter runs are diagnostic only.
- Run [two independent controls and a new 30-pair trial](quality-evidence.md#controlled-launch-procedure) per power mode. The joint assessment requires the same declared setup, binaries and tools across both modes. Collect physical power and thermal traces separately. Test mixed input under rendering, search, copies and background indexing. Keep loaded p95 at most 50 ms, its increase at most 20 ms and the worst heartbeat and paint gaps at most 100 ms.
- Report main-process RSS, private memory, PSS, whole-process-tree peak, CPU and idle separately. A smaller internal buffer does not prove a process-wide decrease. Preserve every failure. A missing run, noisy control or unmeasurable budget remains open.

## Decision commands

Build the probes in release mode and follow the linked protocols to create independent inputs. Keep separate evidence directories for AC and battery. The study plan and the controlled trial manifests must identify the same candidate executable in the applicable environment. Have a reviewer check that mapping before accepting the results.

```sh
cargo build --locked --release --example smoke-linux --example compare-launch --example quality-gate
target/release/examples/compare-launch --assess-power \
  ac/first.jsonl ac/second.jsonl ac/trial.jsonl \
  battery/first.jsonl battery/second.jsonl battery/trial.jsonl
target/release/examples/quality-gate verify-perfect plan.json report.json
```

Both commands must pass. A hold or incomplete evidence on either blocks the claim. These tools evaluate submitted evidence. They cannot establish reviewer independence, recruit participants, sign a build or substitute for a real desktop session. Publish a comparison only for the environments actually tested. Keep claims about the native Windows preview separate from Linux.
