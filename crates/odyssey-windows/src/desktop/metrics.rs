//! Optional, one-shot Windows process sample after the first populated paint.
//! The wall interval starts in Odyssey. CPU time covers process creation up to
//! the sample, summed over kernel/user time for all threads in this process.
use std::{
    env,
    fs::OpenOptions,
    io::{self, Write},
    path::Path,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::FILETIME,
    System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::{GetCurrentProcess, GetProcessTimes},
    },
};

const TICKS_PER_MS: u64 = 10_000;
const MIB: usize = 1 << 20;
const CPU_LIMIT_MS: u64 = 150;
const WORKING_SET_LIMIT_MIB: usize = 50;

fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

struct Sample {
    elapsed: Duration,
    cpu_ticks: u64,
    memory: PROCESS_MEMORY_COUNTERS_EX,
}

impl Sample {
    fn capture(started: Instant) -> windows::core::Result<Self> {
        let elapsed = started.elapsed();
        let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
        let mut memory = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        // GetCurrentProcess returns a borrowed pseudo-handle. The extended
        // structure has the same C prefix as PROCESS_MEMORY_COUNTERS and the
        // full byte length tells Windows to return PrivateUsage as well.
        unsafe {
            let process = GetCurrentProcess();
            GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user)?;
            K32GetProcessMemoryInfo(process, (&raw mut memory).cast(), memory.cb).ok()?;
        }
        Ok(Self {
            elapsed,
            cpu_ticks: ticks(kernel).saturating_add(ticks(user)),
            memory,
        })
    }

    fn json(&self, count: usize) -> String {
        let ws = self.memory.WorkingSetSize;
        let peak = self.memory.PeakWorkingSetSize;
        // PrivateUsage measures committed private bytes, not private RSS.
        let private = self.memory.PrivateUsage;
        let cpu = self.cpu_ticks;
        // Zero may indicate an unsupported or sub-resolution counter. Do not
        // count such samples as successes. Compare before display rounding.
        let cpu_pass = (1..CPU_LIMIT_MS * TICKS_PER_MS).contains(&cpu);
        let working_set_pass = (1..WORKING_SET_LIMIT_MIB * MIB).contains(&ws);
        format!(
            r#"{{"schema":1,"event":"first_paint","release":{},"count":{count},"wall_ms":{:.6},"cpu_ms":{:.4},"cpu_100ns":{cpu},"working_set_bytes":{ws},"working_set_mib":{},"peak_working_set_bytes":{peak},"peak_working_set_mib":{},"private_commit_bytes":{private},"private_commit_mib":{},"cpu_limit_ms":{CPU_LIMIT_MS},"working_set_limit_mib":{WORKING_SET_LIMIT_MIB},"cpu_pass":{cpu_pass},"working_set_pass":{working_set_pass}}}"#,
            !cfg!(debug_assertions),
            self.elapsed.as_secs_f64() * 1000.,
            cpu as f64 / TICKS_PER_MS as f64,
            ws as f64 / MIB as f64,
            peak as f64 / MIB as f64,
            private as f64 / MIB as f64,
        )
    }
}

fn write_new(path: &Path, data: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    writeln!(file, "{data}")
}

pub(super) fn record(started: Instant, count: usize) {
    let Some(path) = env::var_os("ODYSSEY_METRICS_PATH").filter(|p| !p.is_empty()) else {
        return;
    };
    // Take all measurements before formatting, opening or writing the file.
    // A benchmark runner must reject a missing or incomplete output file.
    if let Ok(sample) = Sample::capture(started) {
        let _ = write_new(Path::new(&path), &sample.json(count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_strict_and_apply_to_the_working_set() {
        let mut sample = Sample {
            elapsed: Duration::from_micros(12_345),
            cpu_ticks: 1_499_999,
            memory: PROCESS_MEMORY_COUNTERS_EX {
                WorkingSetSize: 50 * MIB - 1,
                PrivateUsage: 60 * MIB,
                ..Default::default()
            },
        };
        let line = sample.json(100_000);
        assert!(line.contains(r#""count":100000,"wall_ms":12.345000,"cpu_ms":149.9999"#));
        assert!(line.contains(r#""cpu_pass":true,"working_set_pass":true"#));
        for (cpu, bytes) in [(1_500_000, 50 * MIB), (0, 0)] {
            sample.cpu_ticks = cpu;
            sample.memory.WorkingSetSize = bytes;
            assert!(
                sample
                    .json(1000)
                    .contains(r#""cpu_pass":false,"working_set_pass":false"#)
            );
        }
    }

    #[test]
    fn preserves_both_filetime_words() {
        assert_eq!(
            ticks(FILETIME {
                dwLowDateTime: 7,
                dwHighDateTime: 1
            }),
            (1_u64 << 32) + 7
        );
    }

    #[test]
    fn output_never_replaces_an_existing_measurement() {
        let path = env::temp_dir().join(format!(
            "odyssey-metrics-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write_new(&path, "original").unwrap();
        let error = write_new(&path, "replacement").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        let contents = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(contents.trim_end(), "original");
    }
}
