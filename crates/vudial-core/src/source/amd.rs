//! AMD GPU metrics from amdgpu sysfs under `/sys/class/drm/cardN/device`.
//!
//! `gpu_busy_percent` is in %, `mem_info_vram_{used,total}` in bytes. From
//! the card's hwmon: `temp1_input` (die temperature) in m°C, `power1_input`
//! or `power1_average` in µW (on APUs it includes the CPU), `fan1_input` in
//! RPM. Source: https://docs.kernel.org/gpu/amdgpu/thermal.html

use std::fs;
use std::path::{Path, PathBuf};

use super::hwmon::{Channel, channel_file, numbered};
use super::{Sampler, ratio_percent, read_f64, source_err};
use crate::config::GpuMetric;
use crate::error::Result;

/// `device` directories of cards bound to amdgpu, in card number order.
pub fn amdgpu_devices(sys: &Path) -> Vec<PathBuf> {
    numbered(&sys.join("class/drm"), "card", "")
        .into_iter()
        .map(|(_, card)| card.join("device"))
        .filter(|dev| {
            fs::read_link(dev.join("driver"))
                .ok()
                .and_then(|p| p.file_name().map(|n| n == "amdgpu"))
                .unwrap_or(false)
        })
        .collect()
}

pub struct AmdGpu {
    device: PathBuf,
    metric: GpuMetric,
}

impl AmdGpu {
    pub fn new(sys: &Path, index: u32, metric: GpuMetric) -> Result<Self> {
        let device = amdgpu_devices(sys)
            .into_iter()
            .nth(index as usize)
            .ok_or_else(|| source_err(format!("no amdgpu card with index {index}")))?;
        let mut g = AmdGpu { device, metric };
        g.sample()?;
        Ok(g)
    }

    /// Channel 1 value file of the card's hwmon directory.
    fn hwmon_file(&self, channel: Channel, what: &str) -> Result<PathBuf> {
        numbered(&self.device.join("hwmon"), "hwmon", "")
            .into_iter()
            .find_map(|(_, d)| channel_file(&d, channel, 1))
            .ok_or_else(|| source_err(format!("{}: no hwmon {what}", self.device.display())))
    }
}

impl Sampler for AmdGpu {
    fn sample(&mut self) -> Result<Option<f64>> {
        let d = &self.device;
        Ok(Some(match self.metric {
            GpuMetric::Load => read_f64(&d.join("gpu_busy_percent"))?,
            GpuMetric::Memory => ratio_percent(
                read_f64(&d.join("mem_info_vram_used"))?,
                read_f64(&d.join("mem_info_vram_total"))?,
                "amdgpu vram",
            )?,
            GpuMetric::Temp => read_f64(&self.hwmon_file(Channel::Temp, "temp1_input")?)? / 1e3,
            GpuMetric::Power => read_f64(&self.hwmon_file(Channel::Power, "power1_input/average")?)? / 1e6,
            GpuMetric::Fan => read_f64(&self.hwmon_file(Channel::Fan, "fan1_input")?)?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn card(root: &Path, n: u32, driver: &str) -> PathBuf {
        let dev = root.join(format!("devices/card{n}"));
        fs::create_dir_all(&dev).unwrap();
        let drv = root.join("bus/pci/drivers").join(driver);
        fs::create_dir_all(&drv).unwrap();
        symlink(&drv, dev.join("driver")).unwrap();
        let class = root.join(format!("class/drm/card{n}"));
        fs::create_dir_all(&class).unwrap();
        symlink(&dev, class.join("device")).unwrap();
        dev
    }

    fn amd_files(dev: &Path, busy: u32, used: u64, total: u64, milli: i64) {
        fs::write(dev.join("gpu_busy_percent"), format!("{busy}\n")).unwrap();
        fs::write(dev.join("mem_info_vram_used"), format!("{used}\n")).unwrap();
        fs::write(dev.join("mem_info_vram_total"), format!("{total}\n")).unwrap();
        let hw = dev.join("hwmon/hwmon7");
        fs::create_dir_all(&hw).unwrap();
        fs::write(hw.join("temp1_input"), format!("{milli}\n")).unwrap();
        fs::write(hw.join("power1_average"), "15250000\n").unwrap();
    }

    fn fake_sys(name: &str) -> PathBuf {
        let root = crate::fs::tests::temp_dir(name);
        amd_files(&card(&root, 0, "amdgpu"), 7, 512, 2048, 45000);
        card(&root, 1, "nvidia");
        amd_files(&card(&root, 2, "amdgpu"), 90, 1, 4, 70000);
        // Connector entries are not cards.
        fs::create_dir_all(root.join("class/drm/card0-DP-1")).unwrap();
        root
    }

    #[test]
    fn lists_only_amdgpu_cards() {
        let root = fake_sys("amd-list");
        let devs = amdgpu_devices(&root);
        assert_eq!(devs.len(), 2);
        assert!(devs[0].starts_with(root.join("class/drm/card0")));
        assert!(devs[1].starts_with(root.join("class/drm/card2")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_metrics() {
        let root = fake_sys("amd-read");
        let s = |i, m| AmdGpu::new(&root, i, m).unwrap().sample().unwrap();
        assert_eq!(s(0, GpuMetric::Load), Some(7.0));
        assert_eq!(s(0, GpuMetric::Memory), Some(25.0));
        assert_eq!(s(0, GpuMetric::Temp), Some(45.0));
        assert_eq!(s(1, GpuMetric::Load), Some(90.0));
        assert_eq!(s(1, GpuMetric::Temp), Some(70.0));
        assert_eq!(s(0, GpuMetric::Power), Some(15.25));
        assert!(AmdGpu::new(&root, 0, GpuMetric::Fan).is_err(), "no fan1_input");
        fs::write(root.join("devices/card0/hwmon/hwmon7/fan1_input"), "1800\n").unwrap();
        assert_eq!(s(0, GpuMetric::Fan), Some(1800.0));
        assert!(AmdGpu::new(&root, 2, GpuMetric::Load).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn zero_vram_total_is_error() {
        let root = fake_sys("amd-zero");
        fs::write(root.join("devices/card0/mem_info_vram_total"), "0\n").unwrap();
        assert!(AmdGpu::new(&root, 0, GpuMetric::Memory).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
