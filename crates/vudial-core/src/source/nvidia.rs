//! NVIDIA GPU metrics via NVML (`libnvidia-ml.so`, loaded at runtime).
//!
//! `power_usage` is in mW (reported in W); `fan_speed(0)` is the intended
//! speed of fan 0 in % of its maximum. Source:
//! https://docs.rs/nvml-wrapper/latest/nvml_wrapper/device/struct.Device.html

use nvml_wrapper::Nvml;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;

use super::{Sampler, ratio_percent, source_err};
use crate::config::GpuMetric;
use crate::error::Result;

/// The `Device` handle borrows `Nvml`, so it is looked up by index on each
/// sample.
pub struct NvidiaGpu {
    nvml: Nvml,
    index: u32,
    metric: GpuMetric,
}

impl NvidiaGpu {
    pub fn new(index: u32, metric: GpuMetric) -> Result<Self> {
        let nvml = Nvml::init().map_err(|e| source_err(format!("NVML init: {e}")))?;
        let mut g = NvidiaGpu { nvml, index, metric };
        g.sample()?;
        Ok(g)
    }
}

impl Sampler for NvidiaGpu {
    fn sample(&mut self) -> Result<Option<f64>> {
        let err = |e| source_err(format!("NVML device {}: {e}", self.index));
        let d = self.nvml.device_by_index(self.index).map_err(err)?;
        Ok(Some(match self.metric {
            GpuMetric::Load => d.utilization_rates().map_err(err)?.gpu as f64,
            GpuMetric::Memory => {
                let m = d.memory_info().map_err(err)?;
                ratio_percent(m.used as f64, m.total as f64, "nvidia memory")?
            }
            GpuMetric::Temp => d.temperature(TemperatureSensor::Gpu).map_err(err)? as f64,
            GpuMetric::Power => d.power_usage().map_err(err)? as f64 / 1e3,
            GpuMetric::Fan => d.fan_speed(0).map_err(err)? as f64,
        }))
    }
}
