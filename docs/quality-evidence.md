# Odyssey release evidence

**Decision — hold.** The current work adds safeguards and test coverage. No score, installed-build performance claim or advantage over Dolphin is established. Use the [quality register](quality-gate.md) and [desktop matrix](release-matrix.md) independently. A passing launch screen only permits further testing.

The [RC.3 engineering screen](benchmarks/2026-12-27-quality-screen.md) records a missed memory target and a stopped run. See the [comparison plan](dolphin-comparison-plan.md) for the required follow-up.

## What the launch numbers mean

The [two original on-demand series](benchmarks/2026-12-22-launch.csv) have 100,000-entry count medians of 164.10 → 176.05 ms and 171.10 → 183.55 ms. Both increases round to 7.3%. A synthetic increase of those sizes in every pair passed the old 10% check. The regression test now rejects both. In the actual data the paired differences span both signs. The historical rows lack the complete navigation counters and identical-build controls required for qualification. Keep the original reference.

The fresh historical reproduction uses the archived binaries and harness, with SHA-256 identifiers below. It does not measure changes made after those binaries were built.

| Artifact | SHA-256 |
| --- | --- |
| Reference | `d82be5f287a0fcfa644cf93e7d284fe5c736027d0ffb65eeb88e6eade3f4a003` |
| Archived candidate | `a920c6ee35670acd99f549f7fcd9b2de27965529ed245317b8bc278c1378643b` |
| Original compare-launch | `3ffedc3753caaf4a1c22fa52f484b4ec5641c42d38cbb8f398c85907005af810` |
| Original smoke-linux | `b817ac4992dc5186667a1cc37c53e7439c74b8183963b67803787846fbc54075` |

The [40 archived-binary launches](benchmarks/archived-launch-recheck.jsonl) used Fedora 44, Linux 7.3.9, Core Ultra 5 125H, Btrfs and the original ready-desktop harness. The platform profile remained balanced and the battery reported “Not charging”. Each size used ten alternating pairs. The original screen exited 1. Cache warmth, other desktop activity and temperature were uncontrolled. Raw JSONL SHA-256 was `268a07823e17b43db6670f488216a5e5ae30f5083eebd362f84c6df229730bdb`.

| Files | Count ms | Navigation ms | Launch CPU ms | Settled RSS MiB |
| --- | --- | --- | --- | --- |
| 1,000 | 191.15 → 218.00 | 392.05 → 381.75 | 175 → 200 | 62.47 → 62.09 |
| 100,000 | 243.20 → 218.60 | 347.70 → 402.80 | 260 → 215 | 63.95 → 63.66 |

These are separate medians. For the 100,000-entry count, the median paired difference was −6.05 ms with a range of −122.4 to +199.3 ms. The earlier slowdown did not recur consistently. Navigation differences ranged from −16.0 to +109.8 ms. The failed budgets and variability preclude promoting the archived candidate.

## Controlled launch procedure

1. Freeze the accepted reference, candidate, source manifests, build flags, dependency lockfiles and tools in separate directories. Include untracked build inputs. Check the binaries against the build records independently. A source manifest hash identifies the supplied manifest and cannot prove what built a binary.
2. Predeclare the physical machine, kernel, filesystem, power and thermal conditions, session, renderer, cache treatment, package and feature profile. Keep a separate thermal trace. Reject a whole set if conditions drift, a helper fails or any observation is missing. Keep invalid runs. Never append to a partial file.
3. Build both probes once with `cargo build --release --locked --example compare-launch --example smoke-linux`. Run twenty alternating pairs per size without a context as a quick screen. Repeatable costs fail even within percentage allowances. For the controlled test use two independent reference-against-itself series, then a fresh trial. Each series uses 30 pairs per size with a random permutation of 15 starts per arm. Repeat the entire procedure in a separate directory with `--battery` while discharging.
4. Run the following from the project directory. Set `BASE`, `NEW`, `BASE_MANIFEST` and `NEW_MANIFEST` to frozen inputs. Adjust the lab labels to the actual setup. Use a new evidence directory for each attempt. Stop after a failed command and preserve the log.

```bash
set -eu
tools=target/release/examples
out=$(mktemp -d target/launch.XXXXXXXX)
settings=(--host lab-01 --session kwin-wayland-cairo --filesystem btrfs-nvme
          --features default --package native --cache generated --thermal-policy lab-protocol-1)
context() {
    "$tools/compare-launch" --write-context "$out/$1.json" \
        "$BASE_MANIFEST" "$BASE" "$2" "$3" "${settings[@]}"
}
series() {
    "$tools/compare-launch" "$BASE" "$2" --context "$out/$1.json" \
        --ready-desktop --pairs 30 --output "$out/$3.jsonl" > "$out/$3.txt"
}
context control "$BASE_MANIFEST" "$BASE"
series control "$BASE" first
series control "$BASE" second
context trial "$NEW_MANIFEST" "$NEW"
series trial "$NEW" trial
"$tools/compare-launch" --assess "$out/first.jsonl" "$out/second.jsonl" "$out/trial.jsonl"
```

The JSONL schema records context, run ID, arm, order, pair, workload, binary, power samples, outcomes and reasons. The workload digest covers NUL-terminated empty-file names in creation order, then `.hidden`. Timing and CPU values use ms, memory uses MiB with raw settled and peak bytes. A probe failure stops collection. No row can stand in for a missing measurement. Context-free screens cannot qualify.

**Decision rule.** For each of 12 costs at two sizes compute candidate minus reference within each pair. Report median, nearest-rank p95 and worst difference. Use 32,768 deterministic resamples of paired differences, seeded with `0x4f445953534559`. Widen the percentile interval to include the exact sign-test interval. Bonferroni correction protects a simultaneous 95% family of 24 median comparisons within one condition, assuming independent comparable pairs. Paired tail differences are descriptive. Separately, a candidate p95 above the allowed relative increase over the reference p95 blocks the run. A tail claim needs its own study of at least 100 pairs.

A control interval excluding zero makes the study inconclusive. The noise band uses the pooled median absolute control difference per cost, capped by the original relative budget. A wholly positive trial interval fails even inside this band. A wholly negative interval passes. A zero-containing interval must fit completely inside the band. Preserve strict absolute targets of every count under 200 ms, both median CPU measurements under 150 ms and median settled RSS under 50 MiB. Exit 1 means a regression or missed target. Exit 2 means incomplete or inconclusive. Exit 0 on assessment covers only that launch condition. Whole-process-tree, installed, million-entry, sustained-load and battery qualification remain separate.

### Final power check

Assess both power modes together after collecting all six series. Keep the same builds, host and workload for every series. Use distinct run IDs, explicit online mains for AC and offline mains with a discharging battery for battery runs.

```sh
target/release/examples/compare-launch --assess-power \
  ac/first.jsonl ac/second.jsonl ac/trial.jsonl \
  battery/first.jsonl battery/second.jsonl battery/trial.jsonl
```

Each group requires two independent 30-pair control series and one 30-pair trial per size. A relative p95 check also covers time, CPU and memory. Exit 0 permits the next qualification step. Exit 1 means a regression or missed budget. Exit 2 means incomplete or inconclusive evidence. Preserve every attempt.

## Integration record

The initial development snapshot was taken at `55ba9d6697cd9a01358b0e389758beb7d119895e` with existing local changes. The local source inventory digest was `69e408b68f577e9014cd4a6f338855ec452881b3111614bc527291f9afe2fa84`. The lockfile digest was `290bfb4c9ebd94ad56341e4abc6030eaf2ad286c946c44fa24b74dad5378d117`. Preserve those inputs independently of later working-tree changes. Use a fresh Cargo output directory to prevent stale dependency artifacts.

| Area | Implemented boundary | Evidence still required |
| --- | --- | --- |
| 0 · Performance | Paired screen, controlled assessment, original launch fixtures | Current release artifacts on controlled AC and battery, thermal and process-tree measurements, interaction budgets |
| 1 · Operations | Opt-in cross-drive checkpoints, location review, Keep Both and Decide Later | Durable descendant manifest, byte verification, safe explicit Finish Move, power-loss and full fault matrix |
| 2 · Languages | Status, remote progress and new move prompts, extraction and placeholder checks | Complete UI inventory, five-language native review, keyboard and Orca sessions |
| 3 · Linux | Six-desktop and package manifest validation | Actual installation, two logins, upgrades, handler restoration and rollback on every target |
| 4 · Interface | Remove unavailable sidebar and sharing choices while preserving setting IDs | Scaled text, themes, compact layouts and focus audit |
| 5 · Search and shares | Protect exclusion policy and test stale hints | Live remote interruption and reconnect matrix, large index pressure tests |
| 6 · Extensions | Existing pack and preference tests remain required | Independent author workflow, rollback, integration and resource measurements |
| 7 · Media | Bind cached thumbnails to the opened selection and reject cancelled work | Codec matrix, decoder load and shutdown evidence |
| 8–9 · Quality | Scoring tool and register | Frozen study, all paired evidence, independent replication, 72-hour soak and release decision |

**Rollback.** Invalidate scores that used a bad probe and keep the raw data. Disable new interruption recording in Operations before rolling back the writer. Preserve existing state and both copies, retain a reader for pending ODL3 records, and resolve them before downgrading. A change to a source or destination during cleanup can still race the final system call. Never infer consent to remove files from an old record.
