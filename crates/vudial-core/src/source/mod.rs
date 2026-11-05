//! Data sources: one [`Sampler`] per dial, built from its [`Source`] config.
//!
//! Values are in the source's own unit, scaled to the needle by [`percent`]:
//!
//! | Source | Unit |
//! |---|---|
//! | cpu, ram, disk | % used |
//! | net | bytes/s |
//! | temp | °C |
//! | gpu load, gpu memory | % |
//! | gpu temp | °C |
//! | file | as written |

mod amd;
mod file;
pub mod hwmon;
mod net;
mod nvidia;
mod system;

use std::fmt::Display;
use std::path::Path;

use crate::config::{GpuMetric, GpuVendor, Range, Source};
use crate::error::{Error, Result};

pub const SYS_ROOT: &str = "/sys";

pub trait Sampler: Send {
    /// Current value, or `None` while no value is available yet (rate
    /// sources before their second sample, an empty file, an idle FIFO).
    fn sample(&mut self) -> Result<Option<f64>>;
}

/// Build the sampler for `source`. Fails if the source does not exist.
pub fn open(source: &Source) -> Result<Box<dyn Sampler>> {
    let sys = Path::new(SYS_ROOT);
    Ok(match source {
        Source::Cpu {} => Box::new(system::Cpu::new()?),
        Source::Ram {} => Box::new(system::Ram::new()?),
        Source::Disk { mount } => Box::new(system::Disk::new(mount)?),
        Source::Net { iface, direction } => Box::new(net::Net::new(sys, iface, *direction)?),
        Source::Temp { sensor } => Box::new(hwmon::Temp::new(sys, sensor)?),
        Source::Gpu { vendor: GpuVendor::Amd, index, metric } => {
            Box::new(amd::AmdGpu::new(sys, *index, *metric)?)
        }
        Source::Gpu { vendor: GpuVendor::Nvidia, index, metric } => {
            Box::new(nvidia::NvidiaGpu::new(*index, *metric)?)
        }
        Source::File { path } => Box::new(file::ValueFile::new(path)),
    })
}

/// Unit of the values `source` produces, as shown to the operator; empty
/// for `file` (the file defines it).
pub fn unit(source: &Source) -> &'static str {
    match source {
        Source::Cpu {} | Source::Ram {} | Source::Disk { .. } => "%",
        Source::Gpu { metric: GpuMetric::Load | GpuMetric::Memory, .. } => "%",
        Source::Temp { .. } | Source::Gpu { metric: GpuMetric::Temp, .. } => "°C",
        Source::Net { .. } => "B/s",
        Source::File { .. } => "",
    }
}

/// A starting point for `range`, chosen by judgement, not measured: the
/// full scale for percentages, 20–90 °C for temperatures, 1 Gbit/s
/// (125 MB/s) for network. `None` for `file`.
pub fn example_range(source: &Source) -> Option<Range> {
    let r = |min, max| Some(Range { min, max });
    match unit(source) {
        "%" => r(0.0, 100.0),
        "°C" => r(20.0, 90.0),
        "B/s" => r(0.0, 125_000_000.0),
        _ => None,
    }
}

/// Map `value` linearly from `range` to 0–100, clamped and rounded.
pub fn percent(value: f64, range: &Range) -> Result<u8> {
    if !value.is_finite() {
        return Err(source_err(format!("value {value} is not finite")));
    }
    if range.max.partial_cmp(&range.min) != Some(std::cmp::Ordering::Greater) {
        return Err(source_err("range min must be below max"));
    }
    let p = (value - range.min) / (range.max - range.min) * 100.0;
    Ok(p.round().clamp(0.0, 100.0) as u8)
}

pub(crate) fn source_err(why: impl Display) -> Error {
    Error::Source(why.to_string())
}

fn read_trimmed(path: &Path) -> Result<String> {
    std::fs::read_to_string(path)
        .map(|s| s.trim().to_string())
        .map_err(|e| source_err(format!("{}: {e}", path.display())))
}

fn read_f64(path: &Path) -> Result<f64> {
    let s = read_trimmed(path)?;
    s.parse()
        .map_err(|_| source_err(format!("{}: not a number: {s:?}", path.display())))
}

fn read_u64(path: &Path) -> Result<u64> {
    let s = read_trimmed(path)?;
    s.parse()
        .map_err(|_| source_err(format!("{}: not an integer: {s:?}", path.display())))
}

fn ratio_percent(used: f64, total: f64, what: &str) -> Result<f64> {
    if total <= 0.0 {
        return Err(source_err(format!("{what}: total is 0")));
    }
    Ok(used / total * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_and_example_ranges() {
        use crate::config::NetDirection;
        let gpu = |metric| Source::Gpu { vendor: GpuVendor::Amd, index: 0, metric };
        assert_eq!(unit(&Source::Cpu {}), "%");
        assert_eq!(unit(&gpu(GpuMetric::Memory)), "%");
        assert_eq!(unit(&gpu(GpuMetric::Temp)), "°C");
        assert_eq!(unit(&Source::Temp { sensor: "x".into() }), "°C");
        let net = Source::Net { iface: "eno1".into(), direction: NetDirection::Rx };
        assert_eq!(unit(&net), "B/s");
        assert_eq!(example_range(&net).unwrap().max, 125_000_000.0);
        assert_eq!(example_range(&Source::Temp { sensor: "x".into() }).unwrap().min, 20.0);
        assert!(example_range(&Source::File { path: "/x".into() }).is_none());
    }

    fn r(min: f64, max: f64) -> Range {
        Range { min, max }
    }

    #[test]
    fn percent_scales_and_clamps() {
        let def = Range::default();
        assert_eq!(percent(0.0, &def).unwrap(), 0);
        assert_eq!(percent(42.4, &def).unwrap(), 42);
        assert_eq!(percent(42.5, &def).unwrap(), 43);
        assert_eq!(percent(100.0, &def).unwrap(), 100);
        assert_eq!(percent(-5.0, &def).unwrap(), 0);
        assert_eq!(percent(250.0, &def).unwrap(), 100);
        assert_eq!(percent(60.0, &r(30.0, 90.0)).unwrap(), 50);
        assert_eq!(percent(-10.0, &r(-20.0, 0.0)).unwrap(), 50);
    }

    #[test]
    fn percent_rejects_bad_input() {
        let def = Range::default();
        assert!(percent(f64::NAN, &def).is_err());
        assert!(percent(f64::INFINITY, &def).is_err());
        assert!(percent(1.0, &r(5.0, 5.0)).is_err());
        assert!(percent(1.0, &r(10.0, 0.0)).is_err());
        assert!(percent(1.0, &r(0.0, f64::NAN)).is_err());
    }

    #[test]
    fn ratio_rejects_zero_total() {
        assert_eq!(ratio_percent(1.0, 4.0, "x").unwrap(), 25.0);
        assert!(ratio_percent(1.0, 0.0, "x").is_err());
    }
}
