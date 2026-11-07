//! CPU, RAM, swap and disk usage via sysinfo.

use std::path::{Path, PathBuf};
use std::time::Instant;

use sysinfo::{
    CpuRefreshKind, DiskRefreshKind, Disks, MINIMUM_CPU_UPDATE_INTERVAL, MemoryRefreshKind,
    RefreshKind, System,
};

use super::{Sampler, ratio_percent, source_err};
use crate::error::Result;

/// Total CPU usage in %. Usage is a difference between two refreshes, so a
/// sample closer than `MINIMUM_CPU_UPDATE_INTERVAL` to the previous one is
/// `None`.
pub struct Cpu {
    sys: System,
    last: Instant,
}

impl Cpu {
    pub fn new() -> Result<Self> {
        let sys = System::new_with_specifics(
            RefreshKind::nothing().with_cpu(CpuRefreshKind::nothing().with_usage()),
        )
        .map_err(|e| source_err(format!("cpu: {e}")))?;
        Ok(Cpu { sys, last: Instant::now() })
    }
}

impl Sampler for Cpu {
    fn sample(&mut self) -> Result<Option<f64>> {
        if self.last.elapsed() < MINIMUM_CPU_UPDATE_INTERVAL {
            return Ok(None);
        }
        self.sys.refresh_cpu_usage();
        self.last = Instant::now();
        Ok(Some(self.sys.global_cpu_usage() as f64))
    }
}

/// RAM used in %.
pub struct Ram {
    sys: System,
}

fn ram_kind() -> MemoryRefreshKind {
    MemoryRefreshKind::nothing().with_ram()
}

impl Ram {
    pub fn new() -> Result<Self> {
        let sys = System::new_with_specifics(RefreshKind::nothing().with_memory(ram_kind()))
            .map_err(|e| source_err(format!("ram: {e}")))?;
        Ok(Ram { sys })
    }
}

impl Sampler for Ram {
    fn sample(&mut self) -> Result<Option<f64>> {
        self.sys.refresh_memory_specifics(ram_kind());
        let p = ratio_percent(self.sys.used_memory() as f64, self.sys.total_memory() as f64, "ram")?;
        Ok(Some(p))
    }
}

/// Swap used in %. An error while no swap is configured (total 0), so the
/// dial's status shows it instead of keeping the last value silently.
pub struct Swap {
    sys: System,
}

fn swap_kind() -> MemoryRefreshKind {
    MemoryRefreshKind::nothing().with_swap()
}

impl Swap {
    pub fn new() -> Result<Self> {
        let sys = System::new_with_specifics(RefreshKind::nothing().with_memory(swap_kind()))
            .map_err(|e| source_err(format!("swap: {e}")))?;
        Ok(Swap { sys })
    }
}

impl Sampler for Swap {
    fn sample(&mut self) -> Result<Option<f64>> {
        self.sys.refresh_memory_specifics(swap_kind());
        Ok(Some(swap_percent(self.sys.used_swap(), self.sys.total_swap())?))
    }
}

fn swap_percent(used: u64, total: u64) -> Result<f64> {
    if total == 0 {
        return Err(source_err("no swap configured"));
    }
    ratio_percent(used as f64, total as f64, "swap")
}

/// Space used on the filesystem mounted at `mount`, in %: (total − available)
/// / total. "Available" is the space usable by unprivileged users.
pub struct Disk {
    disks: Disks,
    mount: PathBuf,
}

fn disk_kind() -> DiskRefreshKind {
    DiskRefreshKind::nothing().with_storage()
}

impl Disk {
    pub fn new(mount: &Path) -> Result<Self> {
        let disks = Disks::new_with_refreshed_list_specifics(disk_kind())
            .map_err(|e| source_err(format!("disk: {e}")))?;
        let mut d = Disk { disks, mount: mount.to_path_buf() };
        d.used()?;
        Ok(d)
    }

    fn used(&mut self) -> Result<f64> {
        let disk = self
            .disks
            .iter()
            .find(|d| d.mount_point() == self.mount)
            .ok_or_else(|| source_err(format!("no disk mounted at {}", self.mount.display())))?;
        let total = disk.total_space();
        let used = total.saturating_sub(disk.available_space());
        ratio_percent(used as f64, total as f64, "disk")
    }
}

impl Sampler for Disk {
    fn sample(&mut self) -> Result<Option<f64>> {
        // Re-reads the mount list, so a remount is picked up.
        self.disks.refresh_specifics(true, disk_kind());
        Ok(Some(self.used()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_percent_and_no_swap() {
        assert_eq!(swap_percent(1, 4).unwrap(), 25.0);
        assert_eq!(swap_percent(0, 4).unwrap(), 0.0);
        assert_eq!(swap_percent(0, 0).unwrap_err().to_string(), "source: no swap configured");
    }
}
