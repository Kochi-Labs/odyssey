//! Whole-machine energy. Keep the same desktop alive in both adjacent idle windows.
use super::*;
use serde_json::{Value, json};

const WINDOW: Duration = Duration::from_secs(60);
const J_PER_UWH: f64 = 0.0036;

#[derive(Default)]
struct Block {
    elapsed: Duration,
    used: u64,
    updates: usize,
    step: u64,
}

impl Block {
    fn add(&mut self, change: u64) {
        if change == 0 {
            return;
        }
        self.updates += 1;
        self.used += change;
        // Observed quantum only. The hardware may report several increments at a time.
        let mut b = change;
        while b != 0 {
            (self.step, b) = (b, self.step % b);
        }
    }

    fn watts(&self) -> Result<f64> {
        if self.elapsed < WINDOW || self.updates < 5 || self.used / self.step < 10 {
            return Err("insufficient discharge samples, increase the launch count".into());
        }
        Ok(self.used as f64 * J_PER_UWH / self.elapsed.as_secs_f64())
    }

    fn report(&self) -> Value {
        json!({"seconds":self.elapsed.as_secs_f64(),"used_uwh":self.used,"updates":self.updates,"observed_step_uwh":self.step})
    }
}

pub(super) struct Meter {
    battery: PathBuf,
    previous: u64,
    last: Instant,
    start: Instant,
    before: Block,
    active: Block,
}

fn read(path: &Path) -> Result<u64> {
    if fs::read_to_string(path.join("status"))?.trim() != "Discharging" {
        return Err("battery must remain discharging".into());
    }
    Ok(fs::read_to_string(path.join("energy_now"))?
        .trim()
        .parse()?)
}

impl Meter {
    pub(super) fn start() -> Result<Self> {
        let mut batteries = Vec::new();
        for supply in fs::read_dir("/sys/class/power_supply")? {
            let path = supply?.path();
            if fs::read_to_string(path.join("type"))?.trim() == "Battery"
                && !fs::read_to_string(path.join("scope"))
                    .is_ok_and(|scope| scope.trim() == "Device")
            {
                batteries.push(path);
            }
        }
        let [battery]: [PathBuf; 1] = batteries
            .try_into()
            .map_err(|_| "need a single system battery with energy_now")?;
        let previous = read(&battery)?;
        let start = Instant::now();
        let mut meter = Self {
            battery,
            previous,
            last: start,
            start,
            before: Block::default(),
            active: Block::default(),
        };
        meter.before = meter.idle()?;
        meter.before.watts()?;
        Ok(meter)
    }

    pub(super) fn sample(&mut self) -> Result<()> {
        let current = read(&self.battery)?;
        let now = Instant::now();
        if now.duration_since(self.last) > Duration::from_secs(5) {
            return Err("battery sample gap exceeded five seconds".into());
        }
        self.active.add(
            self.previous
                .checked_sub(current)
                .ok_or("battery energy increased")?,
        );
        self.previous = current;
        self.last = now;
        self.active.elapsed = now.duration_since(self.start);
        Ok(())
    }

    fn idle(&mut self) -> Result<Block> {
        eprintln!("measuring 60 seconds of idle discharge");
        while self.active.elapsed < WINDOW {
            thread::sleep(Duration::from_millis(250));
            self.sample()?;
        }
        self.start = self.last;
        Ok(std::mem::take(&mut self.active))
    }

    pub(super) fn finish(mut self, runs: NonZeroU64) -> Result<Value> {
        let work = std::mem::take(&mut self.active);
        work.watts()?;
        self.start = self.last;
        let after = self.idle()?;
        summary(&self.before, &work, &after, runs)
    }
}

fn summary(before: &Block, work: &Block, after: &Block, runs: NonZeroU64) -> Result<Value> {
    let before_w = before.watts()?;
    let after_w = after.watts()?;
    let idle = before_w.midpoint(after_w);
    let per_launch = work.elapsed.as_secs_f64() / runs.get() as f64;
    let gross = work.watts()? * per_launch;
    let idle_per_launch = idle * per_launch;
    let drift = (before_w - after_w).abs() * 0.5 * per_launch;
    Ok(json!({
        "power_source": "Discharging",
        "before": before.report(),
        "work": work.report(),
        "after": after.report(),
        "idle_w": idle,
        "gross_j_per_launch": gross,
        "idle_j_per_launch": idle_per_launch,
        "incremental_j_per_launch": gross - idle_per_launch,
        "idle_half_range_j_per_launch": drift,
        "work_step_j_per_launch": work.step as f64 * J_PER_UWH / runs.get() as f64,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn block(change: u64) -> Block {
        let mut b = Block {
            elapsed: WINDOW,
            ..Default::default()
        };
        for _ in 0..10 {
            b.add(change);
        }
        b
    }
    #[test]
    fn subtracts_mean_idle_power_at_actual_work_duration() {
        let mut work = block(60_000);
        work.elapsed = Duration::from_secs(120);
        let result = summary(
            &block(10_000),
            &work,
            &block(20_000),
            NonZeroU64::new(120).unwrap(),
        )
        .unwrap();
        assert_eq!(result["power_source"], "Discharging");
        assert_eq!(result["gross_j_per_launch"], 18.);
        assert_eq!(result["idle_j_per_launch"], 9.);
        assert_eq!(result["work_step_j_per_launch"], 1.8);
        assert_eq!(result["incremental_j_per_launch"], 9.);
        assert_eq!(result["idle_half_range_j_per_launch"], 3.);
    }
    #[test]
    fn replay_discharge_with_different_idle_windows() {
        // The observed step is the common divisor of the changes, not
        // necessarily the energy of a typical battery update.
        let window = |seconds, used, updates| Block {
            elapsed: Duration::from_secs_f64(seconds),
            used,
            updates,
            step: 10_000,
        };
        let result = summary(
            &window(60.061371092, 500_000, 17),
            &window(179.275030159, 1_850_000, 51),
            &window(60.06325478, 540_000, 17),
            NonZeroU64::new(1_000).unwrap(),
        )
        .unwrap();
        for (field, expected) in [
            ("gross_j_per_launch", 6.66),
            ("idle_j_per_launch", 5.587575),
            ("incremental_j_per_launch", 1.072425),
            ("work_step_j_per_launch", 0.036),
            ("idle_half_range_j_per_launch", 0.214819),
        ] {
            assert!(
                (result[field].as_f64().unwrap() - expected).abs() < 1e-6,
                "{field}"
            );
        }
    }

    #[test]
    fn samples_count_deltas_once_and_reject_power_transitions() {
        let dir = tempfile::tempdir().unwrap();
        let battery = dir.path().to_owned();
        fs::write(battery.join("status"), "Discharging\n").unwrap();
        let start = Instant::now();
        let mut meter = Meter {
            battery: battery.clone(),
            previous: 1_000_000,
            last: start,
            start,
            before: Block::default(),
            active: Block::default(),
        };
        for sample in [980_000, 980_000, 950_000] {
            fs::write(battery.join("energy_now"), sample.to_string()).unwrap();
            meter.sample().unwrap();
        }
        assert_eq!(
            (meter.active.used, meter.active.updates, meter.active.step),
            (50_000, 2, 10_000)
        );
        fs::write(battery.join("energy_now"), "960000").unwrap();
        assert!(meter.sample().is_err());
        fs::write(battery.join("energy_now"), "940000").unwrap();
        fs::write(battery.join("status"), "Charging").unwrap();
        assert!(meter.sample().is_err());
    }

    #[test]
    fn rejects_short_flat_and_charging_samples() {
        let mut short = block(10_000);
        short.elapsed = Duration::from_secs(59);
        assert!(short.watts().is_err());
        assert!(block(0).watts().is_err());
        let path = tempfile::tempdir().unwrap();
        fs::write(path.path().join("status"), "Charging\n").unwrap();
        fs::write(path.path().join("energy_now"), "1000000\n").unwrap();
        assert!(read(path.path()).is_err());
    }
}
