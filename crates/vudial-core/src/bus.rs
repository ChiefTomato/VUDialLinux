//! Bus time budget: the hub bus is shared by all dials, and each update of
//! a dial (needle + backlight) takes bus time. Used by vudiald (warning on
//! config apply) and the TUI (interval explanation).

use std::time::Duration;

/// Bus time per dial and interval when needle and backlight both change:
/// two set commands at ~16 ms each (2026-11-05/06 measurements).
pub const BUS_TIME_PER_DIAL: Duration = Duration::from_millis(32);

/// Fraction of bus time the dials need: sum of `BUS_TIME_PER_DIAL / interval`.
/// Above 1.0 the dials cannot all be updated on time.
pub fn bus_load(intervals: impl IntoIterator<Item = Duration>) -> f64 {
    intervals
        .into_iter()
        .map(|i| BUS_TIME_PER_DIAL.as_secs_f64() / i.as_secs_f64().max(f64::EPSILON))
        .sum()
}

/// Warning for a bus load above 1.0, or `None`.
pub fn bus_load_warning(dials: usize, load: f64) -> Option<String> {
    (load > 1.0).then(|| {
        format!(
            "bus budget exceeded: {dials} dials need {:.0}% of bus time \
             (~{} ms per dial per interval); updates will lag, raise interval_ms",
            load * 100.0,
            BUS_TIME_PER_DIAL.as_millis()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_load_sums_dials() {
        let ms = Duration::from_millis;
        assert_eq!(bus_load([]), 0.0);
        assert!((bus_load([ms(320)]) - 0.1).abs() < 1e-9);
        // 6 dials at 192 ms: exactly the budget, no warning.
        let load = bus_load([ms(192); 6]);
        assert!((load - 1.0).abs() < 1e-9);
        assert_eq!(bus_load_warning(6, load), None);
        // Mixed: 4 at 100 ms (1.28) is over budget.
        let load = bus_load([ms(100), ms(100), ms(100), ms(100), ms(1000)]);
        let w = bus_load_warning(5, load).unwrap();
        assert!(w.starts_with("bus budget exceeded: 5 dials need 131% of bus time"), "{w}");
    }
}
