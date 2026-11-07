//! Editable forms: a flat list of text fields, some with a fixed set of
//! choices, some shown only for certain values of another field. Forms
//! convert to and from [`DialConfig`] and [`DaemonConfig`].
//!
//! Compound values use short text encodings:
//! - colour: `r,g,b` (0–255 each) or a preset name ([`COLOR_PRESETS`]).
//!   The config's `w` is always saved as 0: the W channel has no visible
//!   effect on the dials (2026-11-05).
//!
//! Colour zones are not a text field: the dial form holds them in
//! [`Form::zones`], edited one at a time with [`zone_form`].
//! - easing: `dial_step,dial_period,backlight_step,backlight_period` (empty = unset)
//!
//! Calibration is not editable here: it is persistent on the dial, cannot be
//! read back, and is untested on hardware. [`to_dial`] leaves it unset; the
//! caller keeps the value already in the config.

use std::path::PathBuf;

use vudial_core::config::{
    Color, DaemonConfig, DialConfig, DiskIoMetric, Easing, Face, GpuMetric, GpuVendor,
    NetDirection, PressureResource, PressureScope, Range, Source, Zone,
};
use vudial_core::source::hwmon::Channel;

#[derive(Debug, Clone)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub value: String,
    /// Values cycled with Left/Right.
    pub options: Vec<String>,
    /// Typing is allowed; otherwise only `options` can be chosen.
    pub free: bool,
    /// Shown only while field `.0` has one of the values `.1`.
    pub show_if: Option<(&'static str, &'static [&'static str])>,
    pub help: &'static str,
}

impl Field {
    fn text(key: &'static str, label: &'static str, value: String, help: &'static str) -> Self {
        Field { key, label, value, options: Vec::new(), free: true, show_if: None, help }
    }

    fn choice(key: &'static str, label: &'static str, value: &str, options: &[&str], help: &'static str) -> Self {
        Field {
            key,
            label,
            value: value.to_string(),
            options: options.iter().map(|s| s.to_string()).collect(),
            free: false,
            show_if: None,
            help,
        }
    }

    fn suggest(mut self, options: Vec<String>) -> Self {
        self.options = options;
        self
    }

    fn when(mut self, key: &'static str, values: &'static [&'static str]) -> Self {
        self.show_if = Some((key, values));
        self
    }
}

#[derive(Debug, Clone)]
pub struct Form {
    pub fields: Vec<Field>,
    /// Index into `fields`; always a visible field.
    pub cursor: usize,
    /// Colour zones of a dial form, in order (later wins); empty otherwise.
    pub zones: Vec<Zone>,
}

impl Form {
    fn new(fields: Vec<Field>) -> Self {
        Form { fields, cursor: 0, zones: Vec::new() }
    }

    fn field_mut(&mut self, key: &str) -> Option<&mut Field> {
        self.fields.iter_mut().find(|f| f.key == key)
    }

    /// Replace the zones and refresh the zones row's summary.
    pub fn set_zones(&mut self, zones: Vec<Zone>) {
        let summary = zones_summary(&zones);
        if let Some(f) = self.field_mut("zones") {
            f.value = summary;
        }
        self.zones = zones;
    }

    pub fn get(&self, key: &str) -> &str {
        self.fields
            .iter()
            .find(|f| f.key == key)
            .map_or("", |f| f.value.as_str())
    }

    #[cfg(test)]
    pub fn set(&mut self, key: &str, value: &str) {
        let f = self.fields.iter_mut().find(|f| f.key == key).expect("known key");
        f.value = value.to_string();
    }

    pub fn is_visible(&self, i: usize) -> bool {
        match self.fields[i].show_if {
            None => true,
            Some((key, values)) => values.contains(&self.get(key)),
        }
    }

    pub fn visible(&self) -> Vec<usize> {
        (0..self.fields.len()).filter(|&i| self.is_visible(i)).collect()
    }

    /// Move the cursor by `delta` visible fields, wrapping.
    pub fn move_cursor(&mut self, delta: isize) {
        let v = self.visible();
        let pos = v.iter().position(|&i| i == self.cursor).unwrap_or(0) as isize;
        let n = v.len() as isize;
        self.cursor = v[(pos + delta).rem_euclid(n) as usize];
    }

    /// Select the next (`delta` = 1) or previous option of the current field.
    pub fn cycle(&mut self, delta: isize) {
        let f = &mut self.fields[self.cursor];
        if f.options.is_empty() {
            return;
        }
        let n = f.options.len() as isize;
        let next = match f.options.iter().position(|o| *o == f.value) {
            Some(p) => (p as isize + delta).rem_euclid(n),
            None if delta > 0 => 0,
            None => n - 1,
        };
        f.value = f.options[next as usize].clone();
    }

    pub fn type_char(&mut self, c: char) {
        let f = &mut self.fields[self.cursor];
        if f.free {
            f.value.push(c);
        }
    }

    pub fn backspace(&mut self) {
        let f = &mut self.fields[self.cursor];
        if f.free {
            f.value.pop();
        }
    }

    pub fn clear(&mut self) {
        let f = &mut self.fields[self.cursor];
        if f.free {
            f.value.clear();
        }
    }

    pub fn current(&self) -> &Field {
        &self.fields[self.cursor]
    }

    /// Help for the current field; on the source field, the description of
    /// the selected source.
    pub fn help(&self) -> &'static str {
        let f = self.current();
        if f.key == "source" {
            return SOURCES.iter().find(|(k, _)| *k == f.value).map_or(f.help, |(_, h)| h);
        }
        f.help
    }
}

/// Suggestions for source parameters, read from the running system.
#[derive(Debug, Clone, Default)]
pub struct Suggestions {
    pub ifaces: Vec<String>,
    pub sensors: Vec<String>,
    pub fans: Vec<String>,
    pub power: Vec<String>,
    pub voltage: Vec<String>,
    pub current: Vec<String>,
    pub block_devices: Vec<String>,
}

impl Suggestions {
    pub fn from_system() -> Self {
        let sys = std::path::Path::new(vudial_core::source::SYS_ROOT);
        let mut ifaces: Vec<String> = std::fs::read_dir(sys.join("class/net"))
            .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        ifaces.sort();
        let ids = |c| vudial_core::source::hwmon::sensors(sys, c).into_iter().map(|(id, _)| id).collect();
        Suggestions {
            ifaces,
            sensors: ids(Channel::Temp),
            fans: ids(Channel::Fan),
            power: ids(Channel::Power),
            voltage: ids(Channel::Voltage),
            current: ids(Channel::Current),
            block_devices: vudial_core::source::diskio::devices(sys),
        }
    }
}

/// Source kinds in cycling order, with the help shown on the Source field.
const SOURCES: &[(&str, &str)] = &[
    ("cpu", "cpu: total CPU usage in % across all cores (sysinfo, from /proc/stat)."),
    ("ram", "ram: memory used in % of total (sysinfo)."),
    ("swap", "swap: swap used in % of total (sysinfo). Shows the error 'no swap configured' while no swap is active."),
    (
        "pressure",
        "pressure: % of time tasks were stalled waiting for CPU, memory or IO, averaged over 10/60/300 s \
         (/proc/pressure). some = at least one task stalled; full = all non-idle tasks stalled. \
         Shows contention rather than usage.",
    ),
    ("disk", "disk: space used in % on the filesystem at a mount point (sysinfo)."),
    (
        "diskio",
        "diskio: block device throughput in B/s (read/write) or % of time with I/O in flight (busy), \
         from /sys/block/<dev>/stat. No value on the first sample.",
    ),
    ("net", "net: network throughput in B/s, received or sent (/sys/class/net). No value on the first sample."),
    ("temp", "temp: hwmon temperature in °C (/sys/class/hwmon, tempN_input)."),
    ("fan", "fan: hwmon fan speed in RPM (/sys/class/hwmon, fanN_input). 0 when stopped."),
    ("power", "power: hwmon power draw in W (/sys/class/hwmon, powerN_input or powerN_average)."),
    ("voltage", "voltage: hwmon voltage in V (/sys/class/hwmon, inN_input)."),
    ("current", "current: hwmon current in A (/sys/class/hwmon, currN_input)."),
    (
        "gpu",
        "gpu: GPU load %, memory used %, temperature °C, power W, or fan (RPM on AMD, % of max on NVIDIA). \
         NVIDIA via NVML, AMD via amdgpu sysfs.",
    ),
    ("file", "file: number on the first line of a file, or the last line written to a FIFO. Unit as written."),
];

/// Source parameters shown in the form; defaults for the fields of the
/// sources not selected.
struct SourceFields {
    kind: &'static str,
    mount: String,
    iface: String,
    dir: &'static str,
    sensor: String,
    vendor: &'static str,
    index: u32,
    metric: &'static str,
    path: String,
    resource: &'static str,
    scope: &'static str,
    window: u32,
    device: String,
    io_metric: &'static str,
}

impl SourceFields {
    fn from(source: &Source) -> Self {
        let mut f = SourceFields {
            kind: "cpu",
            mount: "/".into(),
            iface: String::new(),
            dir: "rx",
            sensor: String::new(),
            vendor: "nvidia",
            index: 0,
            metric: "load",
            path: String::new(),
            resource: "cpu",
            scope: "some",
            window: 10,
            device: String::new(),
            io_metric: "read",
        };
        match source {
            Source::Cpu {} => f.kind = "cpu",
            Source::Ram {} => f.kind = "ram",
            Source::Swap {} => f.kind = "swap",
            Source::Pressure { resource, scope, window } => {
                f.kind = "pressure";
                f.resource = match resource {
                    PressureResource::Cpu => "cpu",
                    PressureResource::Memory => "memory",
                    PressureResource::Io => "io",
                };
                f.scope = match scope {
                    PressureScope::Some => "some",
                    PressureScope::Full => "full",
                };
                f.window = *window;
            }
            Source::Disk { mount } => {
                f.kind = "disk";
                f.mount = mount.display().to_string();
            }
            Source::Diskio { device, metric } => {
                f.kind = "diskio";
                f.device = device.clone();
                f.io_metric = match metric {
                    DiskIoMetric::Read => "read",
                    DiskIoMetric::Write => "write",
                    DiskIoMetric::Busy => "busy",
                };
            }
            Source::Net { iface, direction } => {
                f.kind = "net";
                f.iface = iface.clone();
                f.dir = match direction {
                    NetDirection::Rx => "rx",
                    NetDirection::Tx => "tx",
                };
            }
            Source::Temp { sensor } => (f.kind, f.sensor) = ("temp", sensor.clone()),
            Source::Fan { sensor } => (f.kind, f.sensor) = ("fan", sensor.clone()),
            Source::Power { sensor } => (f.kind, f.sensor) = ("power", sensor.clone()),
            Source::Voltage { sensor } => (f.kind, f.sensor) = ("voltage", sensor.clone()),
            Source::Current { sensor } => (f.kind, f.sensor) = ("current", sensor.clone()),
            Source::Gpu { vendor, index, metric } => {
                f.kind = "gpu";
                f.vendor = match vendor {
                    GpuVendor::Nvidia => "nvidia",
                    GpuVendor::Amd => "amd",
                };
                f.index = *index;
                f.metric = match metric {
                    GpuMetric::Load => "load",
                    GpuMetric::Memory => "memory",
                    GpuMetric::Temp => "temp",
                    GpuMetric::Power => "power",
                    GpuMetric::Fan => "fan",
                };
            }
            Source::File { path } => {
                f.kind = "file";
                f.path = path.display().to_string();
            }
        }
        f
    }
}

/// Easing presets: the values read from the dials on 2026-11-03 (default),
/// and two chosen by judgement.
pub const EASING_PRESETS: &[(&str, &str)] =
    &[("default", "2,50,5,100"), ("smooth", "1,50,2,50"), ("snappy", "10,20,20,20")];

/// Named colours offered with Left/Right on colour fields. Values chosen by
/// judgement.
pub const COLOR_PRESETS: &[(&str, [u8; 3])] = &[
    ("white", [255, 255, 255]),
    ("red", [255, 0, 0]),
    ("orange", [255, 128, 0]),
    ("yellow", [255, 255, 0]),
    ("green", [0, 255, 0]),
    ("cyan", [0, 255, 255]),
    ("blue", [0, 0, 255]),
    ("magenta", [255, 0, 255]),
    ("off", [0, 0, 0]),
];

fn preset_names() -> Vec<String> {
    COLOR_PRESETS.iter().map(|(n, _)| n.to_string()).collect()
}

/// Preset name when r,g,b match one, else `r,g,b`.
pub fn fmt_color(c: Color) -> String {
    match COLOR_PRESETS.iter().find(|(_, v)| *v == [c.r, c.g, c.b]) {
        Some((name, _)) => name.to_string(),
        None => format!("{},{},{}", c.r, c.g, c.b),
    }
}

fn fmt_num(v: f64) -> String {
    v.to_string()
}

/// Short description of a zone: bounds, colour, fade.
pub fn describe_zone(z: &Zone) -> String {
    let bounds = match (z.above, z.below) {
        (Some(a), Some(b)) => format!("{} – {}", fmt_num(a), fmt_num(b)),
        (Some(a), None) => format!("above {}", fmt_num(a)),
        (None, Some(b)) => format!("below {}", fmt_num(b)),
        (None, None) => "(no bound)".into(),
    };
    let fade = if z.fade > 0.0 { format!("fade {}", fmt_num(z.fade)) } else { "hard".into() };
    format!("{bounds}  {}  {fade}", fmt_color(z.color))
}

fn zones_summary(zones: &[Zone]) -> String {
    match zones.len() {
        0 => "none".into(),
        n => format!("{n}: {}", zones.iter().map(describe_zone).collect::<Vec<_>>().join("; ")),
    }
}

/// A new zone for `range`: above 80 % of the range, red, hard switch.
pub fn new_zone(range: Range) -> Zone {
    let above = range.min + 0.8 * (range.max - range.min);
    Zone { above: Some(above), below: None, color: Color { r: 255, g: 0, b: 0, w: 0 }, fade: 0.0 }
}

/// Form for one colour zone.
pub fn zone_form(z: &Zone) -> Form {
    let opt = |v: Option<f64>| v.map_or(String::new(), fmt_num);
    Form::new(vec![
        Field::text(
            "above",
            "Above",
            opt(z.above),
            "Zone covers values above this, in the source's unit. Empty = no lower bound.",
        ),
        Field::text(
            "below",
            "Below",
            opt(z.below),
            "Zone covers values below this. Empty = no upper bound. Both set = a band, e.g. above 40, below 60.",
        ),
        Field::text("color", "Colour", fmt_color(z.color), "r,g,b (0-255 each) or a preset name; Left/Right: presets.")
            .suggest(preset_names()),
        Field::text(
            "fade",
            "Fade",
            fmt_num(z.fade),
            "Blend width inside the zone, in the source's unit. 0 = hard switch at the boundary. \
             Example: above 80, fade 20 = colour beneath at 80, full zone colour from 100.",
        ),
    ])
}

fn opt_num(field: &str, s: &str) -> Result<Option<f64>, String> {
    match s.trim() {
        "" => Ok(None),
        v => {
            let n: f64 = parse(field, v)?;
            if !n.is_finite() {
                return Err(format!("{field}: must be finite"));
            }
            Ok(Some(n))
        }
    }
}

/// The zone in a zone form, checked like the config does.
pub fn to_zone(form: &Form) -> Result<Zone, String> {
    let above = opt_num("Above", form.get("above"))?;
    let below = opt_num("Below", form.get("below"))?;
    if above.is_none() && below.is_none() {
        return Err("Above/Below: set at least one".into());
    }
    if let (Some(a), Some(b)) = (above, below)
        && a >= b
    {
        return Err("Above/Below: above must be less than below".into());
    }
    let fade: f64 = match form.get("fade").trim() {
        "" => 0.0,
        v => parse("Fade", v)?,
    };
    if !fade.is_finite() || fade < 0.0 {
        return Err("Fade: must be 0 or more".into());
    }
    Ok(Zone { above, below, color: parse_color("Colour", form.get("color"))?, fade })
}

fn fmt_list<T: ToString>(v: &[T]) -> String {
    v.iter().map(T::to_string).collect::<Vec<_>>().join(",")
}

/// Form for one dial, filled from `cfg`.
pub fn dial_form(cfg: &DialConfig, s: &Suggestions) -> Form {
    let src = SourceFields::from(&cfg.source);
    let (face, label, unit, image) = match &cfg.face {
        None => ("none", String::new(), String::new(), String::new()),
        Some(Face::Generated { label, unit }) => ("generated", label.clone(), unit.clone(), String::new()),
        Some(Face::Image { path }) => ("image", String::new(), String::new(), path.display().to_string()),
    };
    let easing = cfg.easing.map_or(String::new(), |e| {
        fmt_list(&[e.dial_step, e.dial_period, e.backlight_step, e.backlight_period])
    });

    let mut form = Form::new(vec![
        Field::text("name", "Name", cfg.name.clone(), "Name shown in the dial list and status. Free text; not sent to the dial."),
        Field::text(
            "interval_ms",
            "Interval (ms)",
            cfg.interval_ms.to_string(),
            "How often the source is sampled and needle and backlight are updated, in ms (500 = twice a second). \
             At least the daemon's min interval. Shorter = more responsive, more bus time.",
        ),
        Field::choice("source", "Source", src.kind, &SOURCES.iter().map(|(k, _)| *k).collect::<Vec<_>>(), "Left/Right: data source."),
        Field::choice("resource", "Resource", src.resource, &["cpu", "memory", "io"], "Resource whose stall time is shown.")
            .when("source", &["pressure"]),
        Field::choice("scope", "Scope", src.scope, &["some", "full"], "some = at least one task stalled; full = all non-idle tasks stalled (not for cpu).")
            .when("source", &["pressure"]),
        Field::choice("window", "Window (s)", &src.window.to_string(), &["10", "60", "300"], "Averaging window in seconds; longer = smoother.")
            .when("source", &["pressure"]),
        Field::text("mount", "Mount point", src.mount.clone(), "Absolute mount point, e.g. /.").when("source", &["disk"]),
        Field::text("device", "Block device", src.device.clone(), "Device name in /sys/block, e.g. nvme0n1 or sda; Left/Right: devices found.")
            .suggest(s.block_devices.clone())
            .when("source", &["diskio"]),
        Field::choice("io_metric", "I/O metric", src.io_metric, &["read", "write", "busy"], "read/write = bytes/s; busy = % of time with I/O in flight.")
            .when("source", &["diskio"]),
        Field::text("iface", "Interface", src.iface.clone(), "Network interface; Left/Right: interfaces found in /sys/class/net.")
            .suggest(s.ifaces.clone())
            .when("source", &["net"]),
        Field::choice("direction", "Direction", src.dir, &["rx", "tx"], "rx = received, tx = sent; value in bytes/s.").when("source", &["net"]),
        sensor_field("sensor", &src, s.sensors.clone(), "temp"),
        sensor_field("fan_sensor", &src, s.fans.clone(), "fan"),
        sensor_field("power_sensor", &src, s.power.clone(), "power"),
        sensor_field("voltage_sensor", &src, s.voltage.clone(), "voltage"),
        sensor_field("current_sensor", &src, s.current.clone(), "current"),
        Field::choice("vendor", "GPU vendor", src.vendor, &["nvidia", "amd"], "Left/Right: GPU vendor.").when("source", &["gpu"]),
        Field::text("gpu_index", "GPU index", src.index.to_string(), "NVML device index, or Nth amdgpu card.").when("source", &["gpu"]),
        Field::choice("metric", "GPU metric", src.metric, &["load", "memory", "temp", "power", "fan"],
            "load %, memory used %, temp °C, power W, fan (RPM on AMD, % of max on NVIDIA).").when("source", &["gpu"]),
        Field::text("path", "File path", src.path.clone(), "Absolute path of a file or FIFO holding a number.").when("source", &["file"]),
        Field::text(
            "min",
            "Range min",
            cfg.range.min.to_string(),
            "Source value at needle 0 %, in the source's unit (see Source line). Lower values are clamped to 0 %. \
             A generated face prints this scale: a change redraws it.",
        ),
        Field::text(
            "max",
            "Range max",
            cfg.range.max.to_string(),
            "Source value at needle 100 %, in the source's unit. Higher values are clamped to 100 %. \
             A generated face prints this scale: a change redraws it.",
        ),
        Field::text(
            "backlight",
            "Backlight",
            fmt_color(cfg.backlight),
            "Base colour, shown where no zone applies: r,g,b (0-255 each) or a preset; Left/Right: presets.",
        )
        .suggest(preset_names()),
        Field {
            key: "zones",
            label: "Zones",
            value: String::new(),
            options: Vec::new(),
            free: false,
            show_if: None,
            help: "Enter: edit colour zones. A zone recolours the backlight above and/or below a value, \
                   with an optional fade; later zones win.",
        },
        Field::choice(
            "face",
            "Face",
            face,
            &["none", "generated", "image"],
            "E-ink face. none = nothing sent, the panel keeps what it shows; generated = label, unit and the range's \
             scale; image = your own picture. Redrawn (~1-2 s) only when its content changes.",
        ),
        Field::text("label", "Face label", label, "Text at the top of the generated face, e.g. CPU LOAD.").when("face", &["generated"]),
        Field::text(
            "unit",
            "Face unit",
            unit,
            "Unit printed on the generated face, e.g. % or °C; text only, values are not converted. Left/Right: common units.",
        )
            .suggest(["%", "°C", "B/s", "RPM", "W", "V", "A"].map(String::from).to_vec())
            .when("face", &["generated"]),
        Field::text(
            "image",
            "Face image",
            image,
            "Absolute path of a PNG or JPEG; scaled and cropped to 200x144, shown in black and white.",
        )
        .when("face", &["image"]),
        Field::text(
            "easing",
            "Easing",
            easing,
            "Smoothing done by the dial: needle_step,needle_period,backlight_step,backlight_period. Step = largest \
             change in % per period, period in ms. Empty = not sent, the dial keeps its setting. \
             Left/Right: presets default, smooth, snappy (smooth/snappy by judgement).",
        )
        .suggest(EASING_PRESETS.iter().map(|(_, v)| v.to_string()).collect()),
    ]);
    form.set_zones(cfg.zones.clone());
    form
}

/// Sensor field for hwmon source `kind`, shown only for that kind. Each kind
/// has its own field so Left/Right cycles that kind's sensors.
fn sensor_field(key: &'static str, src: &SourceFields, options: Vec<String>, kind: &'static str) -> Field {
    let value = if src.kind == kind { src.sensor.clone() } else { String::new() };
    let show: &'static [&'static str] = match kind {
        "temp" => &["temp"],
        "fan" => &["fan"],
        "power" => &["power"],
        "voltage" => &["voltage"],
        _ => &["current"],
    };
    Field::text(key, "Sensor", value, "hwmon sensor \"<chip> <label>\"; Left/Right: sensors found.")
        .suggest(options)
        .when("source", show)
}

fn parse<T: std::str::FromStr>(field: &str, s: &str) -> Result<T, String> {
    s.trim().parse().map_err(|_| format!("{field}: not a valid number: {s:?}"))
}

fn parse_nums<T: std::str::FromStr>(field: &str, s: &str, n: usize) -> Result<Vec<T>, String> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != n {
        return Err(format!("{field}: expected {n} comma-separated numbers"));
    }
    parts.iter().map(|p| parse(field, p)).collect()
}

fn parse_color(field: &str, s: &str) -> Result<Color, String> {
    let s = s.trim();
    if let Some((_, [r, g, b])) = COLOR_PRESETS.iter().find(|(n, _)| n.eq_ignore_ascii_case(s)) {
        return Ok(Color { r: *r, g: *g, b: *b, w: 0 });
    }
    let v: Vec<u8> = parse_nums(field, s, 3)?;
    Ok(Color { r: v[0], g: v[1], b: v[2], w: 0 })
}

fn non_empty(field: &str, s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err(format!("{field}: required"));
    }
    Ok(s.to_string())
}

/// The source selected in a dial form.
pub fn to_source(form: &Form) -> Result<Source, String> {
    let g = |k| form.get(k);
    Ok(match g("source") {
        "cpu" => Source::Cpu {},
        "ram" => Source::Ram {},
        "swap" => Source::Swap {},
        "pressure" => Source::Pressure {
            resource: match g("resource") {
                "memory" => PressureResource::Memory,
                "io" => PressureResource::Io,
                _ => PressureResource::Cpu,
            },
            scope: if g("scope") == "full" { PressureScope::Full } else { PressureScope::Some },
            window: parse("Window", g("window"))?,
        },
        "disk" => Source::Disk { mount: PathBuf::from(non_empty("Mount point", g("mount"))?) },
        "diskio" => Source::Diskio {
            device: non_empty("Block device", g("device"))?,
            metric: match g("io_metric") {
                "write" => DiskIoMetric::Write,
                "busy" => DiskIoMetric::Busy,
                _ => DiskIoMetric::Read,
            },
        },
        "fan" => Source::Fan { sensor: non_empty("Sensor", g("fan_sensor"))? },
        "power" => Source::Power { sensor: non_empty("Sensor", g("power_sensor"))? },
        "voltage" => Source::Voltage { sensor: non_empty("Sensor", g("voltage_sensor"))? },
        "current" => Source::Current { sensor: non_empty("Sensor", g("current_sensor"))? },
        "net" => Source::Net {
            iface: non_empty("Interface", g("iface"))?,
            direction: if g("direction") == "tx" { NetDirection::Tx } else { NetDirection::Rx },
        },
        "temp" => Source::Temp { sensor: non_empty("Sensor", g("sensor"))? },
        "gpu" => Source::Gpu {
            vendor: if g("vendor") == "amd" { GpuVendor::Amd } else { GpuVendor::Nvidia },
            index: parse("GPU index", g("gpu_index"))?,
            metric: match g("metric") {
                "memory" => GpuMetric::Memory,
                "temp" => GpuMetric::Temp,
                "power" => GpuMetric::Power,
                "fan" => GpuMetric::Fan,
                _ => GpuMetric::Load,
            },
        },
        "file" => Source::File { path: PathBuf::from(non_empty("File path", g("path"))?) },
        other => return Err(format!("Source: unknown {other:?}")),
    })
}

/// The base backlight in a dial form.
pub fn base_color(form: &Form) -> Result<Color, String> {
    parse_color("Backlight", form.get("backlight"))
}

/// The range in a dial form.
pub fn to_range(form: &Form) -> Result<Range, String> {
    Ok(Range { min: parse("Range min", form.get("min"))?, max: parse("Range max", form.get("max"))? })
}

/// Build the dial config from `form`. Syntax errors only; the caller runs
/// the config validation.
pub fn to_dial(form: &Form) -> Result<DialConfig, String> {
    let g = |k| form.get(k);
    let mut cfg = DialConfig::new(to_source(form)?);
    cfg.name = g("name").trim().to_string();
    cfg.interval_ms = parse("Interval", g("interval_ms"))?;
    cfg.range = to_range(form)?;
    cfg.backlight = parse_color("Backlight", g("backlight"))?;
    cfg.zones = form
        .zones
        .iter()
        .map(|z| Zone { color: Color { w: 0, ..z.color }, ..*z })
        .collect();
    cfg.face = match g("face") {
        "generated" => Some(Face::Generated { label: g("label").to_string(), unit: g("unit").to_string() }),
        "image" => Some(Face::Image { path: PathBuf::from(non_empty("Face image", g("image"))?) }),
        _ => None,
    };
    cfg.easing = match g("easing").trim() {
        "" => None,
        s => {
            let v: Vec<u32> = parse_nums("Easing", s, 4)?;
            Some(Easing { dial_step: v[0], dial_period: v[1], backlight_step: v[2], backlight_period: v[3] })
        }
    };
    Ok(cfg)
}

pub fn daemon_form(d: &DaemonConfig) -> Form {
    Form::new(vec![
        Field::text(
            "port",
            "Port",
            d.port.clone(),
            "Hub serial port: auto = first FTDI 0403:6015 device, or an absolute path such as \
             /dev/serial/by-id/usb-FTDI_.... A change makes vudiald reconnect.",
        )
            .suggest(vec![vudial_core::config::PORT_AUTO.to_string()]),
        Field::text("min_interval_ms", "Min interval (ms)", d.min_interval_ms.to_string(), "Lower limit for every dial's interval, in ms. Default 250, measured with 6 dials (2026-11-06). \
             Dials with a shorter interval are rejected."),
    ])
}

pub fn to_daemon(form: &Form) -> Result<DaemonConfig, String> {
    Ok(DaemonConfig {
        port: non_empty("Port", form.get("port"))?,
        min_interval_ms: parse("Min interval", form.get("min_interval_ms"))?,
    })
}

/// One-line description of a source, for the dial list.
pub fn describe(source: &Source) -> String {
    match source {
        Source::Cpu {} => "cpu".into(),
        Source::Ram {} => "ram".into(),
        Source::Swap {} => "swap".into(),
        Source::Pressure { resource, scope, window } => {
            format!("pressure {resource:?} {scope:?} {window}s").to_lowercase()
        }
        Source::Disk { mount } => format!("disk {}", mount.display()),
        Source::Diskio { device, metric } => format!("diskio {device} {}", format!("{metric:?}").to_lowercase()),
        Source::Net { iface, direction } => format!("net {iface} {direction:?}").to_lowercase(),
        Source::Temp { sensor } => format!("temp {sensor}"),
        Source::Fan { sensor } => format!("fan {sensor}"),
        Source::Power { sensor } => format!("power {sensor}"),
        Source::Voltage { sensor } => format!("voltage {sensor}"),
        Source::Current { sensor } => format!("current {sensor}"),
        Source::Gpu { vendor, index, metric } => format!("gpu {vendor:?} {index} {metric:?}").to_lowercase(),
        Source::File { path } => format!("file {}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(cfg: DialConfig) {
        let f = dial_form(&cfg, &Suggestions::default());
        assert_eq!(to_dial(&f).unwrap(), cfg);
    }

    #[test]
    fn round_trips_every_source() {
        for source in [
            Source::Cpu {},
            Source::Ram {},
            Source::Disk { mount: "/home".into() },
            Source::Net { iface: "eno1".into(), direction: NetDirection::Tx },
            Source::Temp { sensor: "k10temp Tctl".into() },
            Source::Gpu { vendor: GpuVendor::Amd, index: 1, metric: GpuMetric::Memory },
            Source::Gpu { vendor: GpuVendor::Nvidia, index: 0, metric: GpuMetric::Power },
            Source::Gpu { vendor: GpuVendor::Amd, index: 0, metric: GpuMetric::Fan },
            Source::File { path: "/run/x".into() },
            Source::Swap {},
            Source::Pressure { resource: PressureResource::Io, scope: PressureScope::Full, window: 60 },
            Source::Pressure { resource: PressureResource::Memory, scope: PressureScope::Some, window: 300 },
            Source::Diskio { device: "nvme0n1".into(), metric: DiskIoMetric::Busy },
            Source::Diskio { device: "sda".into(), metric: DiskIoMetric::Write },
            Source::Fan { sensor: "nct6798 fan2".into() },
            Source::Power { sensor: "amdgpu PPT".into() },
            Source::Voltage { sensor: "nct6798 in0".into() },
            Source::Current { sensor: "x curr1".into() },
        ] {
            round_trip(DialConfig::new(source));
        }
    }

    #[test]
    fn round_trips_all_options() {
        let mut c = DialConfig::new(Source::Cpu {});
        c.name = "CPU".into();
        c.interval_ms = 750;
        c.range = Range { min: -10.5, max: 90.0 };
        c.backlight = Color { r: 1, g: 2, b: 3, w: 0 };
        c.zones = vec![
            Zone { above: Some(60.0), below: None, color: Color { r: 255, g: 160, b: 0, w: 0 }, fade: 0.0 },
            Zone { above: Some(20.0), below: Some(40.5), color: Color { r: 0, g: 0, b: 255, w: 0 }, fade: 2.5 },
        ];
        c.face = Some(Face::Generated { label: "CPU".into(), unit: "%".into() });
        c.easing = Some(Easing { dial_step: 2, dial_period: 50, backlight_step: 5, backlight_period: 100 });
        round_trip(c.clone());
        c.face = Some(Face::Image { path: "/img.png".into() });
        round_trip(c);
    }

    #[test]
    fn existing_w_is_shown_without_and_saved_as_zero() {
        let mut c = DialConfig::new(Source::Cpu {});
        c.backlight = Color { r: 50, g: 50, b: 50, w: 50 };
        c.zones = vec![Zone { above: Some(1.0), below: None, color: Color { r: 9, g: 0, b: 0, w: 9 }, fade: 0.0 }];
        let f = dial_form(&c, &Suggestions::default());
        assert_eq!((f.get("backlight"), f.get("zones")), ("50,50,50", "1: above 1  9,0,0  hard"));
        let d = to_dial(&f).unwrap();
        assert_eq!((d.backlight.w, d.zones[0].color.w), (0, 0));
    }

    #[test]
    fn hidden_fields_follow_source() {
        let mut f = dial_form(&DialConfig::new(Source::Cpu {}), &Suggestions::default());
        let keys = |f: &Form| f.visible().iter().map(|&i| f.fields[i].key).collect::<Vec<_>>();
        assert!(!keys(&f).contains(&"iface"));
        f.set("source", "net");
        assert!(keys(&f).contains(&"iface") && keys(&f).contains(&"direction"));
        assert!(!keys(&f).contains(&"mount"));
    }

    #[test]
    fn cursor_skips_hidden_and_wraps() {
        let mut f = dial_form(&DialConfig::new(Source::Cpu {}), &Suggestions::default());
        f.move_cursor(2);
        assert_eq!(f.current().key, "source");
        f.move_cursor(1);
        assert_eq!(f.current().key, "min", "source params hidden for cpu");
        f.cursor = 0;
        f.move_cursor(-1);
        assert_eq!(f.current().key, "easing");
    }

    #[test]
    fn choice_cycles_and_rejects_typing() {
        let mut f = dial_form(&DialConfig::new(Source::Cpu {}), &Suggestions::default());
        f.move_cursor(2);
        f.cycle(1);
        assert_eq!(f.get("source"), "ram");
        f.cycle(-1);
        f.cycle(-1);
        assert_eq!(f.get("source"), "file");
        f.type_char('x');
        assert_eq!(f.get("source"), "file");
    }

    #[test]
    fn suggestions_cycle_on_free_field() {
        let s = Suggestions { ifaces: vec!["eno1".into(), "wlan0".into()], ..Default::default() };
        let mut f = dial_form(&DialConfig::new(Source::Net { iface: "".into(), direction: NetDirection::Rx }), &s);
        f.cursor = f.fields.iter().position(|x| x.key == "iface").unwrap();
        f.cycle(1);
        assert_eq!(f.get("iface"), "eno1");
        f.type_char('x');
        assert_eq!(f.get("iface"), "eno1x");
    }

    #[test]
    fn sensor_fields_per_hwmon_kind() {
        let s = Suggestions { sensors: vec!["k10temp Tctl".into()], fans: vec!["nct fan1".into()], ..Default::default() };
        let mut f = dial_form(&DialConfig::new(Source::Fan { sensor: "nct fan1".into() }), &s);
        let keys = |f: &Form| f.visible().iter().map(|&i| f.fields[i].key).collect::<Vec<_>>();
        assert!(keys(&f).contains(&"fan_sensor") && !keys(&f).contains(&"sensor"));
        assert_eq!((f.get("fan_sensor"), f.get("sensor")), ("nct fan1", ""));
        f.set("source", "temp");
        assert!(keys(&f).contains(&"sensor") && !keys(&f).contains(&"fan_sensor"));
        f.cursor = f.fields.iter().position(|x| x.key == "sensor").unwrap();
        f.cycle(1);
        assert_eq!(f.get("sensor"), "k10temp Tctl");
        assert_eq!(to_source(&f).unwrap(), Source::Temp { sensor: "k10temp Tctl".into() });
    }

    #[test]
    fn source_field_help_describes_selected_source() {
        let mut f = dial_form(&DialConfig::new(Source::Cpu {}), &Suggestions::default());
        f.cursor = f.fields.iter().position(|x| x.key == "source").unwrap();
        assert!(f.help().starts_with("cpu:"));
        f.set("source", "pressure");
        assert!(f.help().starts_with("pressure:"));
        f.move_cursor(1);
        assert_eq!(f.current().key, "resource");
        assert_eq!(f.help(), f.current().help);
    }

    #[test]
    fn zone_form_round_trip_and_errors() {
        let z = Zone { above: Some(40.0), below: Some(60.0), color: Color { r: 255, g: 128, b: 0, w: 0 }, fade: 5.0 };
        let mut f = zone_form(&z);
        assert_eq!(f.get("color"), "orange");
        assert_eq!(to_zone(&f).unwrap(), z);
        f.set("below", "");
        f.set("fade", "");
        assert_eq!(to_zone(&f).unwrap(), Zone { below: None, fade: 0.0, ..z });
        f.set("above", "");
        assert!(to_zone(&f).unwrap_err().starts_with("Above/Below"));
        f.set("above", "70");
        f.set("below", "60");
        assert!(to_zone(&f).unwrap_err().starts_with("Above/Below"));
        f.set("below", "x");
        assert!(to_zone(&f).unwrap_err().starts_with("Below"));
        f.set("below", "");
        f.set("fade", "-1");
        assert!(to_zone(&f).unwrap_err().starts_with("Fade"));
        f.set("fade", "0");
        f.set("color", "1,2");
        assert!(to_zone(&f).unwrap_err().starts_with("Colour"));
    }

    #[test]
    fn zone_descriptions_and_summary() {
        let red = Color { r: 255, g: 0, b: 0, w: 0 };
        let z = |above, below, fade| Zone { above, below, color: red, fade };
        assert_eq!(describe_zone(&z(Some(80.0), None, 20.0)), "above 80  red  fade 20");
        assert_eq!(describe_zone(&z(None, Some(20.5), 0.0)), "below 20.5  red  hard");
        assert_eq!(describe_zone(&z(Some(40.0), Some(60.0), 0.0)), "40 – 60  red  hard");
        let mut f = dial_form(&DialConfig::new(Source::Cpu {}), &Suggestions::default());
        assert_eq!(f.get("zones"), "none");
        f.set_zones(vec![new_zone(Range::default())]);
        assert_eq!(f.get("zones"), "1: above 80  red  hard");
        assert_eq!(to_dial(&f).unwrap().zones.len(), 1);
    }

    #[test]
    fn syntax_errors_name_the_field() {
        let mut f = dial_form(&DialConfig::new(Source::Cpu {}), &Suggestions::default());
        f.set("backlight", "1,2");
        assert!(to_dial(&f).unwrap_err().starts_with("Backlight"));
        f.set("backlight", "1,2,3,4");
        assert!(to_dial(&f).unwrap_err().starts_with("Backlight"), "w is not accepted");
        f.set("backlight", "1,2,256");
        assert!(to_dial(&f).unwrap_err().starts_with("Backlight"), "0-255 only");
        f.set("backlight", "Orange");
        assert_eq!(to_dial(&f).unwrap().backlight, Color { r: 255, g: 128, b: 0, w: 0 });
        f.set("backlight", "purple");
        assert!(to_dial(&f).unwrap_err().starts_with("Backlight"));
        f.set("backlight", "0,0,0");
        f.set("interval_ms", "fast");
        assert!(to_dial(&f).unwrap_err().starts_with("Interval"));
        f.set("interval_ms", "1000");
        f.set("source", "net");
        assert!(to_dial(&f).unwrap_err().starts_with("Interface"));
    }

    #[test]
    fn daemon_round_trip() {
        let d = DaemonConfig { port: "/dev/ttyUSB0".into(), min_interval_ms: 250 };
        assert_eq!(to_daemon(&daemon_form(&d)).unwrap(), d);
    }
}
