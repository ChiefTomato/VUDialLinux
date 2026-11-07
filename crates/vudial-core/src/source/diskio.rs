//! Block device I/O from `/sys/block/<dev>/stat`.
//!
//! Fields used (0-based): 2 read sectors, 6 write sectors, 9 io_ticks (ms
//! with I/O in flight). Sectors are 512 bytes regardless of the device's
//! block size. Source: https://docs.kernel.org/block/stat.html
//!
//! `read`/`write`: bytes/s. `busy`: io_ticks delta / elapsed time, in %
//! (often called utilization; the kernel docs do not use that word).

use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{Sampler, read_trimmed, source_err};
use crate::config::DiskIoMetric;
use crate::error::Result;

const SECTOR: f64 = 512.0;

pub struct DiskIo {
    path: PathBuf,
    metric: DiskIoMetric,
    prev: Option<(u64, Instant)>,
}

/// Block devices in `/sys/block`, sorted; loop and RAM devices left out.
pub fn devices(sys: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(sys.join("block"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with("loop") && !n.starts_with("ram") && !n.starts_with("zram"))
        .collect();
    v.sort();
    v
}

impl DiskIo {
    pub fn new(sys: &Path, device: &str, metric: DiskIoMetric) -> Result<Self> {
        if device.is_empty() || device.contains('/') || device == "." || device == ".." {
            return Err(source_err(format!("invalid block device name {device:?}")));
        }
        let d = DiskIo { path: sys.join("block").join(device).join("stat"), metric, prev: None };
        // Check the counter is readable; the baseline is taken by the first
        // sample, so the first rate covers a whole interval.
        d.counter()?;
        Ok(d)
    }

    fn counter(&self) -> Result<u64> {
        let text = read_trimmed(&self.path)?;
        let field = match self.metric {
            DiskIoMetric::Read => 2,
            DiskIoMetric::Write => 6,
            DiskIoMetric::Busy => 9,
        };
        text.split_whitespace()
            .nth(field)
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| source_err(format!("{}: field {field} missing or not an integer", self.path.display())))
    }

    fn sample_at(&mut self, now: Instant) -> Result<Option<f64>> {
        let c = self.counter()?;
        Ok(match self.prev.replace((c, now)) {
            Some((c0, t0)) if c >= c0 => {
                let dt = now.saturating_duration_since(t0).as_secs_f64();
                (dt > 0.0).then(|| {
                    let d = (c - c0) as f64;
                    match self.metric {
                        DiskIoMetric::Read | DiskIoMetric::Write => d * SECTOR / dt,
                        // io_ticks is in ms.
                        DiskIoMetric::Busy => (d / 1000.0 / dt * 100.0).min(100.0),
                    }
                })
            }
            _ => None,
        })
    }
}

impl Sampler for DiskIo {
    fn sample(&mut self) -> Result<Option<f64>> {
        self.sample_at(Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    fn stat(read_sectors: u64, write_sectors: u64, io_ticks: u64) -> String {
        format!("  100 0 {read_sectors} 50  200 0 {write_sectors} 80  0 {io_ticks} 130  0 0 0 0  0 0\n")
    }

    fn fake_sys(name: &str) -> PathBuf {
        let root = crate::fs::tests::temp_dir(name);
        for dev in ["nvme0n1", "loop0", "sda"] {
            fs::create_dir_all(root.join("block").join(dev)).unwrap();
            fs::write(root.join("block").join(dev).join("stat"), stat(0, 0, 0)).unwrap();
        }
        root
    }

    fn set(root: &Path, s: String) {
        fs::write(root.join("block/nvme0n1/stat"), s).unwrap();
    }

    #[test]
    fn lists_devices() {
        let root = fake_sys("diskio-list");
        assert_eq!(devices(&root), ["nvme0n1", "sda"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rates_and_busy() {
        let root = fake_sys("diskio-rate");
        let t0 = Instant::now();
        let mut r = DiskIo::new(&root, "nvme0n1", DiskIoMetric::Read).unwrap();
        let mut w = DiskIo::new(&root, "nvme0n1", DiskIoMetric::Write).unwrap();
        let mut b = DiskIo::new(&root, "nvme0n1", DiskIoMetric::Busy).unwrap();
        for d in [&mut r, &mut w, &mut b] {
            d.prev = Some((0, t0));
        }
        set(&root, stat(4000, 1000, 500));
        let t1 = t0 + Duration::from_secs(2);
        assert_eq!(r.sample_at(t1).unwrap(), Some(1_024_000.0));
        assert_eq!(w.sample_at(t1).unwrap(), Some(256_000.0));
        assert_eq!(b.sample_at(t1).unwrap(), Some(25.0));
        set(&root, stat(4000, 1000, 5000));
        assert_eq!(b.sample_at(t1 + Duration::from_secs(1)).unwrap(), Some(100.0), "clamped");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn first_sample_after_open_is_none() {
        let root = fake_sys("diskio-first");
        let mut b = DiskIo::new(&root, "nvme0n1", DiskIoMetric::Busy).unwrap();
        set(&root, stat(4000, 1000, 500));
        assert_eq!(b.sample().unwrap(), None, "no rate without a baseline");
        assert!(b.prev.is_some());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn counter_reset_and_bad_input() {
        let root = fake_sys("diskio-reset");
        let t0 = Instant::now();
        let mut r = DiskIo::new(&root, "nvme0n1", DiskIoMetric::Read).unwrap();
        r.prev = Some((9000, t0));
        assert_eq!(r.sample_at(t0 + Duration::from_secs(1)).unwrap(), None);
        assert!(DiskIo::new(&root, "../nvme0n1", DiskIoMetric::Read).is_err());
        assert!(DiskIo::new(&root, "sdz", DiskIoMetric::Read).is_err());
        set(&root, "1 2\n".into());
        assert!(r.sample().is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
