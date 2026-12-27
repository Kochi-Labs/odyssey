//! Sample Linux system pressure only during a requested build. These probes
//! are optional. The writer still yields on machines without PSI or ACPI.
use std::{
    fs,
    time::{Duration, Instant},
};

pub(super) fn busy(psi: &str) -> bool {
    psi.lines()
        .next()
        .and_then(|line| line.strip_prefix("some avg10="))
        .and_then(|avg| avg.split_whitespace().next()?.parse::<f32>().ok())
        .is_some_and(|percent| percent >= 10.)
}

fn under_pressure() -> bool {
    [
        "/proc/pressure/io",
        "/proc/pressure/cpu",
        "/proc/pressure/memory",
    ]
    .iter()
    .any(|file| fs::read_to_string(file).is_ok_and(|text| busy(&text)))
        || fs::read_to_string("/sys/firmware/acpi/platform_profile")
            .is_ok_and(|s| s.trim() == "low-power")
}

pub(super) struct Throttle {
    probe: Instant,
    slice: Instant,
    cpu: Option<Duration>,
    delay: Duration,
}

// System pressure can be low on many-core machines even while foreground
// Odyssey jobs are busy. Sample only on the index worker's slice boundaries.
fn process_cpu() -> Option<Duration> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: time points to a writable timespec for the duration of this call.
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) } != 0 {
        return None;
    }
    Some(Duration::new(time.tv_sec as u64, time.tv_nsec as u32))
}

fn backoff(slice: Duration, cpu: Option<Duration>, normal: Duration) -> Duration {
    // A lone writer can consume at most one core. Leave room for short
    // bursts of UI work before slowing down to roughly 1/8 of one core.
    if cpu.is_some_and(|used| used > slice + slice / 3) {
        Duration::from_millis(175)
    } else {
        normal
    }
}

impl Throttle {
    pub(super) fn new() -> Self {
        let now = Instant::now();
        Self {
            probe: now,
            slice: now,
            cpu: process_cpu(),
            delay: Duration::ZERO,
        }
    }

    pub(super) fn yield_if_needed(&mut self, cancel: &gtk::gio::Cancellable) {
        use gtk::prelude::CancellableExt;
        let slice = self.slice.elapsed();
        if slice < Duration::from_millis(25) {
            return;
        }
        let used = self.cpu.and_then(|start| process_cpu()?.checked_sub(start));
        if Instant::now() >= self.probe {
            self.delay = Duration::from_millis(if under_pressure() { 25 } else { 1 });
            self.probe = Instant::now() + Duration::from_secs(1);
        }
        let delay = backoff(slice, used, self.delay);
        let started = Instant::now();
        while let Some(remaining) = delay.checked_sub(started.elapsed()) {
            if cancel.is_cancelled() {
                return;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
        self.cpu = process_cpu();
        self.slice = Instant::now();
    }
}

#[test]
fn a_busy_foreground_job_slows_the_writer_only_while_it_competes() {
    let ms = Duration::from_millis;
    assert_eq!(backoff(ms(25), Some(ms(25)), ms(1)), ms(1));
    assert_eq!(backoff(ms(25), Some(ms(43)), ms(1)), ms(175));
    assert_eq!(backoff(ms(50), Some(ms(43)), ms(1)), ms(1));
    assert_eq!(backoff(ms(25), None, ms(25)), ms(25));
}
