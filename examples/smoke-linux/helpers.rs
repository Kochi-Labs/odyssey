//! Only live participants on the benchmark's private bus are visible. Helpers
//! that already exited or never connected cannot be charged to the workload.
//! Shared services (including the compositor) may also do unrelated work.
use super::{Accessible, Result, call, gio, glib, memory_mib};
use glib::prelude::ToVariant;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs};

struct Usage {
    name: String,
    started: u64,
    ticks: u64,
    pss_mib: f64,
}

pub(super) struct Snapshot {
    uptime_s: f64,
    processes: BTreeMap<u32, Usage>,
}

fn usage(stat: &str, rollup: &str) -> Option<Usage> {
    // Field 2 can contain spaces and ')'. Fields 14, 15 and 22 are user
    // ticks, system ticks and process start time in ticks since boot.
    let (prefix, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_ascii_whitespace();
    let user = fields.nth(11)?.parse::<u64>().ok()?;
    let system = fields.next()?.parse::<u64>().ok()?;
    Some(Usage {
        name: prefix.split_once('(')?.1.into(),
        started: fields.nth(6)?.parse().ok()?,
        ticks: user.checked_add(system)?,
        pss_mib: memory_mib(rollup, "Pss:").ok()?,
    })
}

pub(super) fn snapshot(bus: &gio::DBusConnection) -> Result<Snapshot> {
    const DBUS: &str = "org.freedesktop.DBus";
    let broker: Accessible = (DBUS.into(), "/org/freedesktop/DBus".try_into()?);
    let uptime_s = fs::read_to_string("/proc/uptime")?
        .split_ascii_whitespace()
        .next()
        .ok_or("missing uptime")?
        .parse()?;
    let (names,) = call(bus, &broker, DBUS, "ListNames", None)?
        .get::<(Vec<String>,)>()
        .ok_or("invalid private bus name list")?;
    let mut processes = BTreeMap::new();
    for name in names.into_iter().filter(|s| s.starts_with(':')) {
        // A service can disappear during either the D-Bus or the proc read.
        let owner = call(
            bus,
            &broker,
            DBUS,
            "GetConnectionUnixProcessID",
            Some(&(name,).to_variant()),
        );
        let Some((pid,)) = owner.ok().and_then(|v| v.get::<(u32,)>()) else {
            continue;
        };
        if pid == std::process::id() || processes.contains_key(&pid) {
            continue;
        }
        if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat"))
            && let Ok(rollup) = fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
            && let Some(sample) = usage(&stat, &rollup)
        {
            processes.insert(pid, sample);
        }
    }
    Ok(Snapshot {
        uptime_s,
        processes,
    })
}

pub(super) fn report(before: &Snapshot, after: &Snapshot, app_pid: u32, hz: u64) -> Value {
    let mut helpers = Vec::new();
    let mut total_cpu = Some(0.);
    let mut total_pss = 0.;
    for (&pid, sample) in &after.processes {
        if pid == app_pid {
            continue;
        }
        let ticks = match before.processes.get(&pid) {
            Some(old) if old.started == sample.started => sample.ticks.checked_sub(old.ticks),
            // A newly connected, older process has no known baseline.
            _ if sample.started as f64 >= before.uptime_s * hz as f64 => Some(sample.ticks),
            _ => None,
        };
        let cpu_ms = ticks.map(|t| t as f64 * 1000. / hz as f64);
        total_cpu = total_cpu.zip(cpu_ms).map(|(sum, ms)| sum + ms);
        total_pss += sample.pss_mib;
        helpers.push(
            json!({"pid":pid, "name":sample.name, "cpu_ms":cpu_ms, "pss_mib":sample.pss_mib}),
        );
    }
    json!({
        "app_pss_mib": after.processes.get(&app_pid).map(|p| p.pss_mib),
        "helper_pss_mib": total_pss,
        "helper_cpu_ms": total_cpu,
        "helpers": helpers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_handles_parentheses_and_reads_proportional_memory() {
        let stat = "7 (a) b) S 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23";
        let u = usage(stat, "Rss: 3072 kB\nPss: 512 kB\n").unwrap();
        assert_eq!(u.name, "a) b");
        assert_eq!((u.started, u.ticks, u.pss_mib), (22, 29, 0.5));
        assert!(usage(stat, "Rss: 3072 kB\n").is_none());
    }

    #[test]
    fn excludes_app_and_handles_reused_pid_and_unknown_baseline() {
        let usage = |started, ticks| Usage {
            name: "worker".into(),
            started,
            ticks,
            pss_mib: 1.,
        };
        let before = Snapshot {
            uptime_s: 5.,
            processes: BTreeMap::from([(1, usage(10, 50)), (2, usage(20, 30))]),
        };
        let mut after = Snapshot {
            uptime_s: 10.,
            processes: BTreeMap::from([
                (1, usage(10, 52)),
                (2, usage(600, 3)),
                (3, usage(700, 20)),
            ]),
        };
        let result = report(&before, &after, 3, 100);
        assert_eq!(result["helper_cpu_ms"], 50.);
        assert_eq!(result["helper_pss_mib"], 2.);
        assert_eq!(result["app_pss_mib"], 1.);
        after.processes.insert(4, usage(40, 200));
        assert!(report(&before, &after, 3, 100)["helper_cpu_ms"].is_null());
    }
}
