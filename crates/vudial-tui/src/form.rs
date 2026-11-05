//! Editable forms: a flat list of text fields, some with a fixed set of
//! choices, some shown only for certain values of another field. Forms
//! convert to and from [`DialConfig`] and [`DaemonConfig`].
//!
//! Compound values use short text encodings:
//! - colour: `r,g,b` (0–255 each). The config's `w` is always saved as 0:
//!   the W channel has no visible effect on the dials (2026-11-05).
//! - thresholds: `above=r,g,b; above=r,g,b` (empty = none)
//! - easing: `dial_step,dial_period,backlight_step,backlight_period` (empty = unset)
//! - calibration: `max,half` (empty = unset)

use std::path::PathBuf;

use vudial_core::config::{
    Calibration, Color, DaemonConfig, DialConfig, Easing, Face, GpuMetric, GpuVendor,
    NetDirection, Range, Source, Threshold,
};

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
}

impl Form {
    fn new(fields: Vec<Field>) -> Self {
        Form { fields, cursor: 0 }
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
}

/// Suggestions for source parameters, read from the running system.
#[derive(Debug, Clone, Default)]
pub struct Suggestions {
    pub ifaces: Vec<String>,
    pub sensors: Vec<String>,
}

impl Suggestions {
    pub fn from_system() -> Self {
        let sys = std::path::Path::new(vudial_core::source::SYS_ROOT);
        let mut ifaces: Vec<String> = std::fs::read_dir(sys.join("class/net"))
            .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        ifaces.sort();
        let sensors = vudial_core::source::hwmon::temp_sensors(sys)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        Suggestions { ifaces, sensors }
    }
}

const SOURCES: &[&str] = &["cpu", "ram", "disk", "net", "temp", "gpu", "file"];

fn fmt_color(c: Color) -> String {
    format!("{},{},{}", c.r, c.g, c.b)
}

fn fmt_list<T: ToString>(v: &[T]) -> String {
    v.iter().map(T::to_string).collect::<Vec<_>>().join(",")
}

/// Form for one dial, filled from `cfg`.
pub fn dial_form(cfg: &DialConfig, s: &Suggestions) -> Form {
    let (kind, mount, iface, dir, sensor, vendor, index, metric, path) = match &cfg.source {
        Source::Cpu {} => ("cpu", "/".into(), String::new(), "rx", String::new(), "nvidia", 0, "load", String::new()),
        Source::Ram {} => ("ram", "/".into(), String::new(), "rx", String::new(), "nvidia", 0, "load", String::new()),
        Source::Disk { mount } => ("disk", mount.display().to_string(), String::new(), "rx", String::new(), "nvidia", 0, "load", String::new()),
        Source::Net { iface, direction } => {
            let d = match direction {
                NetDirection::Rx => "rx",
                NetDirection::Tx => "tx",
            };
            ("net", "/".into(), iface.clone(), d, String::new(), "nvidia", 0, "load", String::new())
        }
        Source::Temp { sensor } => ("temp", "/".into(), String::new(), "rx", sensor.clone(), "nvidia", 0, "load", String::new()),
        Source::Gpu { vendor, index, metric } => {
            let v = match vendor {
                GpuVendor::Nvidia => "nvidia",
                GpuVendor::Amd => "amd",
            };
            let m = match metric {
                GpuMetric::Load => "load",
                GpuMetric::Memory => "memory",
                GpuMetric::Temp => "temp",
            };
            ("gpu", "/".into(), String::new(), "rx", String::new(), v, *index, m, String::new())
        }
        Source::File { path } => ("file", "/".into(), String::new(), "rx", String::new(), "nvidia", 0, "load", path.display().to_string()),
    };
    let (face, label, unit, image) = match &cfg.face {
        None => ("none", String::new(), String::new(), String::new()),
        Some(Face::Generated { label, unit }) => ("generated", label.clone(), unit.clone(), String::new()),
        Some(Face::Image { path }) => ("image", String::new(), String::new(), path.display().to_string()),
    };
    let thresholds = cfg
        .thresholds
        .iter()
        .map(|t| format!("{}={}", t.above, fmt_color(t.color)))
        .collect::<Vec<_>>()
        .join("; ");
    let easing = cfg.easing.map_or(String::new(), |e| {
        fmt_list(&[e.dial_step, e.dial_period, e.backlight_step, e.backlight_period])
    });
    let calibration = cfg.calibration.map_or(String::new(), |c| fmt_list(&[c.max, c.half]));

    Form::new(vec![
        Field::text("name", "Name", cfg.name.clone(), "Display name, free text."),
        Field::text("interval_ms", "Interval (ms)", cfg.interval_ms.to_string(), "Update interval; at least daemon min_interval_ms."),
        Field::choice("source", "Source", kind, SOURCES, "Left/Right: data source."),
        Field::text("mount", "Mount point", mount, "Absolute mount point, e.g. /.").when("source", &["disk"]),
        Field::text("iface", "Interface", iface, "Network interface; Left/Right: interfaces found in /sys/class/net.")
            .suggest(s.ifaces.clone())
            .when("source", &["net"]),
        Field::choice("direction", "Direction", dir, &["rx", "tx"], "rx = received, tx = sent; value in bytes/s.").when("source", &["net"]),
        Field::text("sensor", "Sensor", sensor, "hwmon sensor \"<chip> <label>\"; Left/Right: sensors found.")
            .suggest(s.sensors.clone())
            .when("source", &["temp"]),
        Field::choice("vendor", "GPU vendor", vendor, &["nvidia", "amd"], "Left/Right: GPU vendor.").when("source", &["gpu"]),
        Field::text("gpu_index", "GPU index", index.to_string(), "NVML device index, or Nth amdgpu card.").when("source", &["gpu"]),
        Field::choice("metric", "GPU metric", metric, &["load", "memory", "temp"], "Left/Right: GPU metric.").when("source", &["gpu"]),
        Field::text("path", "File path", path, "Absolute path of a file or FIFO holding a number.").when("source", &["file"]),
        Field::text("min", "Range min", cfg.range.min.to_string(), "Source value shown at 0 %, in the source's unit (see Source line)."),
        Field::text("max", "Range max", cfg.range.max.to_string(), "Source value shown at 100 %, in the source's unit (see Source line)."),
        Field::text("backlight", "Backlight", fmt_color(cfg.backlight), "r,g,b (0-255 each). White = equal r,g,b; higher = brighter."),
        Field::text("thresholds", "Thresholds", thresholds, "above=r,g,b; ... ascending; colour used when value > above."),
        Field::choice("face", "Face", face, &["none", "generated", "image"], "Left/Right: e-ink face."),
        Field::text("label", "Face label", label, "Text at the top of the generated face.").when("face", &["generated"]),
        Field::text("unit", "Face unit", unit, "Unit at the bottom of the generated face; Left/Right: common units.")
            .suggest(["%", "°C", "B/s"].map(String::from).to_vec())
            .when("face", &["generated"]),
        Field::text("image", "Face image", image, "Absolute path of a PNG or JPEG.").when("face", &["image"]),
        Field::text("easing", "Easing", easing, "dial_step,dial_period,backlight_step,backlight_period; empty = dial default."),
        Field::text("calibration", "Calibration", calibration, "max,half; empty = unset. Persistent on the dial; untested on hardware."),
    ])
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
        "disk" => Source::Disk { mount: PathBuf::from(non_empty("Mount point", g("mount"))?) },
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
                _ => GpuMetric::Load,
            },
        },
        "file" => Source::File { path: PathBuf::from(non_empty("File path", g("path"))?) },
        other => return Err(format!("Source: unknown {other:?}")),
    })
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
    cfg.thresholds = g("thresholds")
        .split(';')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| {
            let (above, color) = t
                .split_once('=')
                .ok_or_else(|| format!("Thresholds: expected above=r,g,b in {t:?}"))?;
            Ok(Threshold { above: parse("Thresholds", above)?, color: parse_color("Thresholds", color)? })
        })
        .collect::<Result<_, String>>()?;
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
    cfg.calibration = match g("calibration").trim() {
        "" => None,
        s => {
            let v: Vec<u32> = parse_nums("Calibration", s, 2)?;
            Some(Calibration { max: v[0], half: v[1] })
        }
    };
    Ok(cfg)
}

pub fn daemon_form(d: &DaemonConfig) -> Form {
    Form::new(vec![
        Field::text("port", "Port", d.port.clone(), "\"auto\" or an absolute device path; a change reconnects.")
            .suggest(vec![vudial_core::config::PORT_AUTO.to_string()]),
        Field::text("min_interval_ms", "Min interval (ms)", d.min_interval_ms.to_string(), "Lower bound for every dial's interval."),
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
        Source::Disk { mount } => format!("disk {}", mount.display()),
        Source::Net { iface, direction } => format!("net {iface} {direction:?}").to_lowercase(),
        Source::Temp { sensor } => format!("temp {sensor}"),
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
            Source::File { path: "/run/x".into() },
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
        c.thresholds = vec![
            Threshold { above: 60.0, color: Color { r: 255, g: 160, b: 0, w: 0 } },
            Threshold { above: 80.5, color: Color { r: 255, g: 0, b: 0, w: 0 } },
        ];
        c.face = Some(Face::Generated { label: "CPU".into(), unit: "%".into() });
        c.easing = Some(Easing { dial_step: 2, dial_period: 50, backlight_step: 5, backlight_period: 100 });
        c.calibration = Some(Calibration { max: 1000, half: 500 });
        round_trip(c.clone());
        c.face = Some(Face::Image { path: "/img.png".into() });
        round_trip(c);
    }

    #[test]
    fn existing_w_is_shown_without_and_saved_as_zero() {
        let mut c = DialConfig::new(Source::Cpu {});
        c.backlight = Color { r: 50, g: 50, b: 50, w: 50 };
        c.thresholds = vec![Threshold { above: 1.0, color: Color { r: 9, g: 0, b: 0, w: 9 } }];
        let f = dial_form(&c, &Suggestions::default());
        assert_eq!((f.get("backlight"), f.get("thresholds")), ("50,50,50", "1=9,0,0"));
        let d = to_dial(&f).unwrap();
        assert_eq!((d.backlight.w, d.thresholds[0].color.w), (0, 0));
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
        assert_eq!(f.current().key, "calibration");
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
        let s = Suggestions { ifaces: vec!["eno1".into(), "wlan0".into()], sensors: vec![] };
        let mut f = dial_form(&DialConfig::new(Source::Net { iface: "".into(), direction: NetDirection::Rx }), &s);
        f.cursor = f.fields.iter().position(|x| x.key == "iface").unwrap();
        f.cycle(1);
        assert_eq!(f.get("iface"), "eno1");
        f.type_char('x');
        assert_eq!(f.get("iface"), "eno1x");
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
        f.set("backlight", "0,0,0");
        f.set("thresholds", "50=1,2,3,4");
        assert!(to_dial(&f).unwrap_err().starts_with("Thresholds"));
        f.set("thresholds", "50:1,2,3");
        assert!(to_dial(&f).unwrap_err().starts_with("Thresholds"));
        f.set("thresholds", "");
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
