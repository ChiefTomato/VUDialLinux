//! Network throughput from `/sys/class/net/<iface>/statistics/{rx,tx}_bytes`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{Sampler, read_u64, source_err};
use crate::config::NetDirection;
use crate::error::Result;

/// Bytes per second since the previous sample. The first sample after
/// opening, or after the counter goes backwards (interface reset), is `None`.
pub struct Net {
    path: PathBuf,
    prev: Option<(u64, Instant)>,
}

impl Net {
    pub fn new(sys: &Path, iface: &str, direction: NetDirection) -> Result<Self> {
        if iface.is_empty() || iface.contains('/') || iface == "." || iface == ".." {
            return Err(source_err(format!("invalid interface name {iface:?}")));
        }
        let file = match direction {
            NetDirection::Rx => "rx_bytes",
            NetDirection::Tx => "tx_bytes",
        };
        let path = sys.join("class/net").join(iface).join("statistics").join(file);
        // Check the counter is readable; the baseline is taken by the first
        // sample, so the first rate covers a whole interval.
        read_u64(&path)?;
        Ok(Net { path, prev: None })
    }

    fn sample_at(&mut self, now: Instant) -> Result<Option<f64>> {
        let bytes = read_u64(&self.path)?;
        Ok(match self.prev.replace((bytes, now)) {
            Some((b0, t0)) if bytes >= b0 => {
                let dt = now.saturating_duration_since(t0).as_secs_f64();
                (dt > 0.0).then(|| (bytes - b0) as f64 / dt)
            }
            _ => None,
        })
    }
}

impl Sampler for Net {
    fn sample(&mut self) -> Result<Option<f64>> {
        self.sample_at(Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    fn fake_sys(name: &str, rx: u64) -> PathBuf {
        let root = crate::fs::tests::temp_dir(name);
        let stats = root.join("class/net/eth0/statistics");
        fs::create_dir_all(&stats).unwrap();
        fs::write(stats.join("rx_bytes"), format!("{rx}\n")).unwrap();
        fs::write(stats.join("tx_bytes"), "0\n").unwrap();
        root
    }

    fn set_rx(root: &Path, rx: u64) {
        fs::write(root.join("class/net/eth0/statistics/rx_bytes"), format!("{rx}\n")).unwrap();
    }

    #[test]
    fn rate_between_samples() {
        let root = fake_sys("net-rate", 1000);
        let mut n = Net::new(&root, "eth0", NetDirection::Rx).unwrap();
        let t0 = Instant::now();
        n.prev = Some((1000, t0));

        set_rx(&root, 3000);
        assert_eq!(n.sample_at(t0 + Duration::from_secs(2)).unwrap(), Some(1000.0));
        set_rx(&root, 3500);
        assert_eq!(n.sample_at(t0 + Duration::from_millis(2500)).unwrap(), Some(1000.0));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn counter_reset_skips_one_sample() {
        let root = fake_sys("net-reset", 5000);
        let mut n = Net::new(&root, "eth0", NetDirection::Rx).unwrap();
        let t0 = Instant::now();
        n.prev = Some((5000, t0));

        set_rx(&root, 100);
        assert_eq!(n.sample_at(t0 + Duration::from_secs(1)).unwrap(), None);
        set_rx(&root, 600);
        assert_eq!(n.sample_at(t0 + Duration::from_secs(2)).unwrap(), Some(500.0));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn first_sample_after_open_is_none() {
        let root = fake_sys("net-open", 10);
        let mut n = Net::new(&root, "eth0", NetDirection::Rx).unwrap();
        set_rx(&root, 1_000_000);
        assert_eq!(n.sample().unwrap(), None, "no rate without a baseline");
        assert!(n.prev.is_some());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn first_sample_and_zero_interval_are_none() {
        let root = fake_sys("net-first", 10);
        let mut n = Net::new(&root, "eth0", NetDirection::Tx).unwrap();
        let t0 = Instant::now();
        n.prev = Some((0, t0));
        assert_eq!(n.sample_at(t0).unwrap(), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_or_invalid_iface() {
        let root = fake_sys("net-missing", 0);
        assert!(Net::new(&root, "wlan9", NetDirection::Rx).is_err());
        assert!(Net::new(&root, "../eth0", NetDirection::Rx).is_err());
        assert!(Net::new(&root, "", NetDirection::Rx).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
