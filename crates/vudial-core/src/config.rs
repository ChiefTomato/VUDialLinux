//! User configuration (TOML), keyed by dial hardware UID.
//!
//! Unknown keys are rejected so typos fail loudly. [`Config::parse`] and
//! [`Config::load`] validate; [`Config::save`] validates before writing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Invalid, Result};
use crate::fs::write_atomic;

pub const PORT_AUTO: &str = "auto";
/// Measured 2026-11-06 with 6 dials: one 0x03 + 0x13 pass over all dials
/// takes ~190 ms (~16 ms per set command), no replies lost down to 50 ms.
/// 250 ms leaves headroom for 6 dials changing needle and backlight.
pub const DEFAULT_MIN_INTERVAL_MS: u64 = 250;
pub const DEFAULT_INTERVAL_MS: u64 = 1000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub daemon: DaemonConfig,
    #[serde(default)]
    pub dials: BTreeMap<String, DialConfig>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DaemonConfig {
    /// `"auto"` or an absolute device path.
    pub port: String,
    /// Lower clamp for every dial's `interval_ms`.
    pub min_interval_ms: u64,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        DaemonConfig {
            port: PORT_AUTO.to_string(),
            min_interval_ms: DEFAULT_MIN_INTERVAL_MS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialConfig {
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_interval_ms")]
    pub interval_ms: u64,
    pub source: Source,
    #[serde(default)]
    pub range: Range,
    #[serde(default)]
    pub backlight: Color,
    /// Backlight overrides, ascending by `above`. The highest one whose
    /// `above` is exceeded wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thresholds: Vec<Threshold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<Face>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub easing: Option<Easing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration: Option<Calibration>,
}

fn default_interval_ms() -> u64 {
    DEFAULT_INTERVAL_MS
}

impl DialConfig {
    pub fn new(source: Source) -> Self {
        DialConfig {
            name: String::new(),
            interval_ms: DEFAULT_INTERVAL_MS,
            source,
            range: Range::default(),
            backlight: Color::default(),
            thresholds: Vec::new(),
            face: None,
            easing: None,
            calibration: None,
        }
    }

    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.interval_ms)
    }
}

/// Data source of a dial. Implemented in step 7.
///
/// `Cpu {}` and `Ram {}` are empty struct variants rather than unit variants:
/// serde ignores extra keys on internally tagged unit variants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Source {
    Cpu {},
    Ram {},
    Swap {},
    /// Pressure stall information, %.
    Pressure {
        resource: PressureResource,
        #[serde(default)]
        scope: PressureScope,
        /// Averaging window in seconds: 10, 60 or 300.
        #[serde(default = "default_pressure_window")]
        window: u32,
    },
    Disk { mount: PathBuf },
    /// Block device throughput (bytes/s) or busy time (%).
    Diskio { device: String, metric: DiskIoMetric },
    /// Bytes per second; scaled by `range`.
    Net { iface: String, direction: NetDirection },
    Temp { sensor: String },
    Fan { sensor: String },
    Power { sensor: String },
    Voltage { sensor: String },
    Current { sensor: String },
    Gpu {
        vendor: GpuVendor,
        #[serde(default)]
        index: u32,
        metric: GpuMetric,
    },
    File { path: PathBuf },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetDirection {
    Rx,
    Tx,
}

pub const PRESSURE_WINDOWS: [u32; 3] = [10, 60, 300];

fn default_pressure_window() -> u32 {
    PRESSURE_WINDOWS[0]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PressureResource {
    Cpu,
    Memory,
    Io,
}

/// `some`: at least one task stalled; `full`: all non-idle tasks stalled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PressureScope {
    #[default]
    Some,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiskIoMetric {
    Read,
    Write,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuVendor {
    Nvidia,
    Amd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuMetric {
    Load,
    Memory,
    Temp,
    Power,
    Fan,
}

/// Source values mapped to 0 % and 100 %.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    pub min: f64,
    pub max: f64,
}

impl Default for Range {
    fn default() -> Self {
        Range { min: 0.0, max: 100.0 }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub w: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Threshold {
    /// Source value, in the same unit as `range`.
    pub above: f64,
    pub color: Color,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Face {
    Generated {
        #[serde(default)]
        label: String,
        #[serde(default)]
        unit: String,
    },
    Image { path: PathBuf },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Easing {
    pub dial_step: u32,
    pub dial_period: u32,
    pub backlight_step: u32,
    pub backlight_period: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Calibration {
    pub max: u32,
    pub half: u32,
}

impl Config {
    /// Parse and validate.
    pub fn parse(s: &str) -> Result<Self> {
        let c: Config = toml::from_str(s)?;
        c.validate()?;
        Ok(c)
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    /// Validate, then write atomically.
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        write_atomic(path, self.to_toml()?.as_bytes())
    }

    pub fn validate(&self) -> std::result::Result<(), Invalid> {
        let file = |field, reason| Invalid { dial: None, field, reason };
        let d = &self.daemon;
        if d.port != PORT_AUTO && !Path::new(&d.port).is_absolute() {
            return Err(file("daemon.port", "must be \"auto\" or an absolute path"));
        }
        if d.min_interval_ms == 0 {
            return Err(file("daemon.min_interval_ms", "must be greater than 0"));
        }
        for (uid, dial) in &self.dials {
            if uid.is_empty() || !uid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')) {
                return Err(Invalid {
                    dial: Some(uid.clone()),
                    field: "uid",
                    reason: "must be non-empty uppercase hex",
                });
            }
            dial.validate(d.min_interval_ms).map_err(|(field, reason)| Invalid {
                dial: Some(uid.clone()),
                field,
                reason,
            })?;
        }
        Ok(())
    }
}

impl DialConfig {
    fn validate(&self, min_interval_ms: u64) -> std::result::Result<(), (&'static str, &'static str)> {
        if self.interval_ms < min_interval_ms {
            return Err(("interval_ms", "below daemon.min_interval_ms"));
        }
        let absolute = |p: &Path| p.is_absolute();
        match &self.source {
            Source::Cpu {} | Source::Ram {} | Source::Swap {} | Source::Gpu { .. } => {}
            Source::Pressure { window, .. } if !PRESSURE_WINDOWS.contains(window) => {
                return Err(("source.window", "must be 10, 60 or 300"));
            }
            // System-wide CPU "full" is undefined; the kernel reports 0.
            Source::Pressure { resource: PressureResource::Cpu, scope: PressureScope::Full, .. } => {
                return Err(("source.scope", "full is undefined for cpu"));
            }
            Source::Pressure { .. } => {}
            Source::Diskio { device, .. } if device.is_empty() => {
                return Err(("source.device", "must not be empty"));
            }
            Source::Fan { sensor }
            | Source::Power { sensor }
            | Source::Voltage { sensor }
            | Source::Current { sensor }
                if sensor.is_empty() =>
            {
                return Err(("source.sensor", "must not be empty"));
            }
            Source::Disk { mount } if !absolute(mount) => {
                return Err(("source.mount", "must be an absolute path"));
            }
            Source::File { path } if !absolute(path) => {
                return Err(("source.path", "must be an absolute path"));
            }
            Source::Net { iface, .. } if iface.is_empty() => {
                return Err(("source.iface", "must not be empty"));
            }
            Source::Temp { sensor } if sensor.is_empty() => {
                return Err(("source.sensor", "must not be empty"));
            }
            Source::Disk { .. }
            | Source::Diskio { .. }
            | Source::File { .. }
            | Source::Net { .. }
            | Source::Temp { .. }
            | Source::Fan { .. }
            | Source::Power { .. }
            | Source::Voltage { .. }
            | Source::Current { .. } => {}
        }
        if !self.range.min.is_finite() || !self.range.max.is_finite() {
            return Err(("range", "min and max must be finite"));
        }
        if self.range.min >= self.range.max {
            return Err(("range", "min must be below max"));
        }
        if self.thresholds.iter().any(|t| !t.above.is_finite()) {
            return Err(("thresholds.above", "must be finite"));
        }
        if self.thresholds.windows(2).any(|w| w[0].above >= w[1].above) {
            return Err(("thresholds", "must be strictly ascending by above"));
        }
        if let Some(Face::Image { path }) = &self.face
            && !absolute(path)
        {
            return Err(("face.path", "must be an absolute path"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    const UID: &str = "240063000750524834313020";

    const FULL: &str = r#"
[daemon]
port = "/dev/serial/by-id/usb-FTDI_FT230X_Basic_UART_DQ0148OI-if00-port0"
min_interval_ms = 250

[dials."240063000750524834313020"]
name = "CPU"
interval_ms = 1000
source = { kind = "cpu" }
range = { min = 0.0, max = 100.0 }
backlight = { r = 0, g = 0, b = 0, w = 64 }
thresholds = [
    { above = 60.0, color = { r = 255, g = 160 } },
    { above = 80.0, color = { r = 255 } },
]
face = { kind = "generated", label = "CPU", unit = "%" }
easing = { dial_step = 2, dial_period = 50, backlight_step = 5, backlight_period = 100 }
calibration = { max = 1000, half = 500 }

[dials."AB01"]
source = { kind = "net", iface = "eth0", direction = "rx" }
range = { min = 0, max = 125000000 }

[dials."AB02"]
source = { kind = "gpu", vendor = "amd", metric = "temp" }
range = { min = 30, max = 90 }
face = { kind = "image", path = "/home/u/face.png" }

[dials."AB03"]
source = { kind = "file", path = "/run/user/1000/value" }

[dials."AB04"]
source = { kind = "disk", mount = "/" }

[dials."AB05"]
source = { kind = "temp", sensor = "k10temp Tctl" }
"#;

    fn invalid(e: Error) -> Invalid {
        match e {
            Error::Invalid(i) => i,
            other => panic!("expected Invalid, got {other:?}"),
        }
    }

    fn one_dial(body: &str) -> String {
        format!("[dials.\"{UID}\"]\n{body}\n")
    }

    #[test]
    fn parses_full_example() {
        let c = Config::parse(FULL).unwrap();
        assert_eq!(c.daemon.min_interval_ms, 250);
        assert_eq!(c.dials.len(), 6);

        let d = &c.dials[UID];
        assert_eq!(d.name, "CPU");
        assert_eq!(d.source, Source::Cpu {});
        assert_eq!(d.backlight, Color { r: 0, g: 0, b: 0, w: 64 });
        assert_eq!(d.thresholds[0].color, Color { r: 255, g: 160, b: 0, w: 0 });
        assert_eq!(d.face, Some(Face::Generated { label: "CPU".into(), unit: "%".into() }));
        assert_eq!(d.calibration, Some(Calibration { max: 1000, half: 500 }));

        assert_eq!(
            c.dials["AB01"].source,
            Source::Net { iface: "eth0".into(), direction: NetDirection::Rx }
        );
        assert_eq!(
            c.dials["AB02"].source,
            Source::Gpu { vendor: GpuVendor::Amd, index: 0, metric: GpuMetric::Temp }
        );
        // Integers are accepted where floats are expected.
        assert_eq!(c.dials["AB02"].range, Range { min: 30.0, max: 90.0 });
    }

    #[test]
    fn defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.daemon.port, "auto");
        assert_eq!(c.daemon.min_interval_ms, DEFAULT_MIN_INTERVAL_MS);

        let c = Config::parse(&one_dial("source = { kind = \"ram\" }")).unwrap();
        assert_eq!(c.dials[UID], DialConfig::new(Source::Ram {}));
        assert_eq!(c.dials[UID].interval(), Duration::from_secs(1));
    }

    #[test]
    fn parses_added_sources() {
        let p = |body: &str| Config::parse(&one_dial(body)).unwrap().dials[UID].source.clone();
        assert_eq!(p("source = { kind = \"swap\" }"), Source::Swap {});
        assert_eq!(
            p("source = { kind = \"pressure\", resource = \"memory\" }"),
            Source::Pressure { resource: PressureResource::Memory, scope: PressureScope::Some, window: 10 }
        );
        assert_eq!(
            p("source = { kind = \"pressure\", resource = \"io\", scope = \"full\", window = 300 }"),
            Source::Pressure { resource: PressureResource::Io, scope: PressureScope::Full, window: 300 }
        );
        assert_eq!(
            p("source = { kind = \"diskio\", device = \"nvme0n1\", metric = \"write\" }"),
            Source::Diskio { device: "nvme0n1".into(), metric: DiskIoMetric::Write }
        );
        assert_eq!(p("source = { kind = \"fan\", sensor = \"nct6798 fan2\" }"), Source::Fan { sensor: "nct6798 fan2".into() });
        assert_eq!(p("source = { kind = \"power\", sensor = \"amdgpu PPT\" }"), Source::Power { sensor: "amdgpu PPT".into() });
        assert_eq!(p("source = { kind = \"voltage\", sensor = \"x in0\" }"), Source::Voltage { sensor: "x in0".into() });
        assert_eq!(p("source = { kind = \"current\", sensor = \"x curr1\" }"), Source::Current { sensor: "x curr1".into() });
        assert_eq!(
            p("source = { kind = \"gpu\", vendor = \"nvidia\", metric = \"power\" }"),
            Source::Gpu { vendor: GpuVendor::Nvidia, index: 0, metric: GpuMetric::Power }
        );
        assert!(Config::parse(&one_dial("source = { kind = \"pressure\", resource = \"gpu\" }")).is_err());
        assert!(Config::parse(&one_dial("source = { kind = \"diskio\", device = \"sda\", metric = \"iops\" }")).is_err());
    }

    #[test]
    fn round_trip() {
        let c = Config::parse(FULL).unwrap();
        let s = c.to_toml().unwrap();
        assert_eq!(Config::parse(&s).unwrap(), c);
        assert_eq!(Config::parse(&Config::default().to_toml().unwrap()).unwrap(), Config::default());
    }

    #[test]
    fn rejects_unknown_keys() {
        for s in [
            "[daemon]\nprot = \"auto\"".to_string(),
            "colour = 1".to_string(),
            one_dial("source = { kind = \"cpu\" }\nintervall_ms = 1000"),
            one_dial("source = { kind = \"cpu\", core = 1 }"),
            one_dial("source = { kind = \"cpu\" }\nbacklight = { red = 1 }"),
            one_dial("source = { kind = \"cpu\" }\nface = { kind = \"image\", path = \"/a\", x = 1 }"),
        ] {
            assert!(matches!(Config::parse(&s), Err(Error::Parse(_))), "accepted: {s}");
        }
    }

    #[test]
    fn rejects_bad_types_and_variants() {
        for s in [
            one_dial(""),
            one_dial("source = { kind = \"shell\", cmd = \"ls\" }"),
            one_dial("source = { kind = \"net\", iface = \"eth0\", direction = \"up\" }"),
            one_dial("source = { kind = \"cpu\" }\nbacklight = { r = 256 }"),
            one_dial("source = { kind = \"cpu\" }\ninterval_ms = -1"),
        ] {
            assert!(matches!(Config::parse(&s), Err(Error::Parse(_))), "accepted: {s}");
        }
    }

    #[test]
    fn validation_errors() {
        let cases: &[(&str, Option<&str>, &str)] = &[
            ("[daemon]\nport = \"ttyUSB0\"", None, "daemon.port"),
            ("[daemon]\nmin_interval_ms = 0", None, "daemon.min_interval_ms"),
            ("[dials.\"ab01\"]\nsource = { kind = \"cpu\" }", Some("ab01"), "uid"),
            ("[dials.\"\"]\nsource = { kind = \"cpu\" }", Some(""), "uid"),
            ("[dials.\"XY\"]\nsource = { kind = \"cpu\" }", Some("XY"), "uid"),
        ];
        for (s, dial, field) in cases {
            let i = invalid(Config::parse(s).unwrap_err());
            assert_eq!((i.dial.as_deref(), i.field), (*dial, *field), "{s}");
        }

        let dial_cases: &[(&str, &str)] = &[
            ("source = { kind = \"cpu\" }\ninterval_ms = 249", "interval_ms"),
            ("source = { kind = \"disk\", mount = \"home\" }", "source.mount"),
            ("source = { kind = \"file\", path = \"value.txt\" }", "source.path"),
            ("source = { kind = \"net\", iface = \"\", direction = \"tx\" }", "source.iface"),
            ("source = { kind = \"temp\", sensor = \"\" }", "source.sensor"),
            ("source = { kind = \"fan\", sensor = \"\" }", "source.sensor"),
            ("source = { kind = \"current\", sensor = \"\" }", "source.sensor"),
            ("source = { kind = \"diskio\", device = \"\", metric = \"busy\" }", "source.device"),
            ("source = { kind = \"pressure\", resource = \"io\", window = 30 }", "source.window"),
            ("source = { kind = \"pressure\", resource = \"cpu\", scope = \"full\" }", "source.scope"),
            ("source = { kind = \"cpu\" }\nrange = { min = 50, max = 50 }", "range"),
            ("source = { kind = \"cpu\" }\nrange = { min = 0, max = inf }", "range"),
            ("source = { kind = \"cpu\" }\nrange = { min = nan, max = 1 }", "range"),
            (
                "source = { kind = \"cpu\" }\nthresholds = [{ above = 80, color = {} }, { above = 60, color = {} }]",
                "thresholds",
            ),
            (
                "source = { kind = \"cpu\" }\nthresholds = [{ above = 60, color = {} }, { above = 60, color = {} }]",
                "thresholds",
            ),
            ("source = { kind = \"cpu\" }\nthresholds = [{ above = nan, color = {} }]", "thresholds.above"),
            ("source = { kind = \"cpu\" }\nface = { kind = \"image\", path = \"face.png\" }", "face.path"),
        ];
        for (body, field) in dial_cases {
            let i = invalid(Config::parse(&one_dial(body)).unwrap_err());
            assert_eq!((i.dial.as_deref(), i.field), (Some(UID), *field), "{body}");
        }
    }

    #[test]
    fn error_message_names_dial_and_field() {
        let e = Config::parse(&one_dial("source = { kind = \"cpu\" }\ninterval_ms = 10")).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!("invalid config: dial {UID}: interval_ms: below daemon.min_interval_ms")
        );
    }

    #[test]
    fn save_and_load() {
        let d = crate::fs::tests::temp_dir("config");
        let path = d.join("vudial").join("config.toml");
        let c = Config::parse(FULL).unwrap();
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn save_refuses_invalid() {
        let d = crate::fs::tests::temp_dir("config-invalid");
        let path = d.join("config.toml");
        let mut c = Config::default();
        c.daemon.min_interval_ms = 0;
        assert!(matches!(c.save(&path), Err(Error::Invalid(_))));
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
