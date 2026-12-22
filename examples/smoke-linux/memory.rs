//! Measurements from the app's address space. No mapping paths leave the probe.
use super::memory_mib;
use serde_json::{Value, json};
use std::fs;

pub(super) fn snapshot(pid: u32, status: &str) -> Value {
    fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .ok()
        .and_then(|rollup| breakdown(status, &rollup))
        .unwrap_or(Value::Null)
}

fn breakdown(status: &str, rollup: &str) -> Option<Value> {
    let mib = |text: &str, key: &str| {
        let value = memory_mib(text, key).ok()?;
        (value.is_finite() && value >= 0.).then_some(value)
    };
    let private = mib(rollup, "Private_Clean:")? + mib(rollup, "Private_Dirty:")?;
    let shared = mib(rollup, "Shared_Clean:")? + mib(rollup, "Shared_Dirty:")?;
    let rss = mib(rollup, "Rss:")?;
    let pss = mib(rollup, "Pss:")?;
    if rss != private + shared || pss > rss || rss == 0. {
        return None;
    }
    // These are two different partitions. A file-backed page can be private,
    // and shared-memory mappings include more than graphics buffers.
    Some(json!({
        "private_mib": private,
        "shared_mib": shared,
        "pss_mib": pss,
        "anonymous_mib": mib(status, "RssAnon:")?,
        "file_mib": mib(status, "RssFile:")?,
        "shmem_mib": mib(status, "RssShmem:")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "RssAnon: 1024 kB\nRssFile: 2048 kB\nRssShmem: 512 kB\n";
    const ROLLUP: &str = "Rss: 3584 kB\nPss: 2560 kB\nPrivate_Clean: 512 kB\nPrivate_Dirty: 1024 kB\nShared_Clean: 1792 kB\nShared_Dirty: 256 kB\n";

    #[test]
    fn ownership_and_backing_are_separate() {
        assert_eq!(
            breakdown(STATUS, ROLLUP).unwrap(),
            json!({
                "private_mib":1.5,"shared_mib":2.0,"pss_mib":2.5,
                "anonymous_mib":1.0,"file_mib":2.0,"shmem_mib":0.5
            })
        );
    }

    #[test]
    fn incomplete_or_inconsistent_counters_are_unavailable() {
        assert!(breakdown("", ROLLUP).is_none());
        assert!(breakdown(STATUS, "").is_none());
        for value in ["NaN", "-1", "0", "1024", "invalid"] {
            assert!(breakdown(STATUS, &ROLLUP.replace("3584", value)).is_none());
        }
    }
}
