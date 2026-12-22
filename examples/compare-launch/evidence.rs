//! Paired launch screening. A percentage is a backstop, never permission to
//! accept a repeatable slowdown. Keep small samples separate from qualification.
use super::{MEMORY, TIMES, Value};

pub(super) const COMPARISONS: usize = 2 * (TIMES.len() + 2 + MEMORY.len());

// Invert the two-sided sign test for a distribution-free median interval.
// Bonferroni covers all metrics and both folder sizes. Include ties in n,
// using strict comparisons at the endpoints. Accumulate in log space so
// large --pairs values cannot underflow the initial mass permanently.
pub(super) fn interval(base: &[Value], new: &[Value], key: &str) -> Option<(f64, f64)> {
    assert_eq!(base.len(), new.len());
    let n = base.len();
    let mut log_mass = -(n as f64) * std::f64::consts::LN_2;
    let mut tail = 0.;
    let mut index = None;
    for k in 0..n / 2 {
        tail += log_mass.exp();
        if tail > 0.025 / COMPARISONS as f64 {
            break;
        }
        index = Some(k);
        log_mass += ((n - k) as f64 / (k + 1) as f64).ln();
    }
    let k = index?;
    let mut deltas: Vec<_> = base
        .iter()
        .zip(new)
        .map(|(a, b)| super::measurement(b, key) - super::measurement(a, key))
        .collect();
    deltas.sort_unstable_by(f64::total_cmp);
    Some((deltas[k], deltas[n - k - 1]))
}

// The generated fixture contains only empty regular files. Encode names as
// NUL-terminated bytes in creation order, independent of the temporary root.
pub(super) fn corpus(files: u32) -> String {
    let mut hash = gtk::glib::Checksum::new(gtk::glib::ChecksumType::Sha256).unwrap();
    for i in 0..files {
        hash.update(format!("entry-{i:06}\0").as_bytes());
    }
    hash.update(b".hidden\0");
    hash.string().unwrap()
}

#[cfg(test)]
#[test]
fn historical_medians_are_not_paired_evidence_of_a_loss_or_a_win() {
    let csv = include_str!("../../docs/benchmarks/2026-12-22-launch.csv");
    for (series, expected) in [("on_demand", (164.1, 176.05)), ("repeat", (171.1, 183.55))] {
        let mut arms = [Vec::new(), Vec::new()];
        for row in csv.lines().skip(1) {
            let fields: Vec<_> = row.split(',').collect();
            if fields[0] == series && fields[2] == "100000" {
                let arm = &mut arms[usize::from(fields[4] == "candidate")];
                assert_eq!(fields[3].parse::<usize>().unwrap(), arm.len() + 1);
                arm.push(serde_json::json!({"ms":fields[7].parse::<f64>().unwrap()}));
            }
        }
        let [a, b] = arms;
        assert_eq!(a.len(), 10);
        assert!((super::median(&a, "ms") - expected.0).abs() < 0.001);
        assert!((super::median(&b, "ms") - expected.1).abs() < 0.001);
        let (lo, hi) = interval(&a, &b, "ms").unwrap();
        assert!(lo < 0. && hi > 0.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn confidence_depends_on_pairs_and_spread() {
        let base = vec![json!({"ms": 100}); 30];
        let mut new = vec![json!({"ms": 101}); 30];
        assert_eq!(interval(&base[..9], &new[..9], "ms"), None);
        assert_eq!(interval(&base[..10], &new[..10], "ms"), Some((1., 1.)));
        new[3]["ms"] = json!(90);
        assert_eq!(interval(&base[..10], &new[..10], "ms"), Some((-10., 1.)));
        assert_eq!(interval(&base, &new, "ms"), Some((1., 1.)));
        assert_eq!(interval(&new, &base, "ms"), Some((-1., -1.)));
    }
}
