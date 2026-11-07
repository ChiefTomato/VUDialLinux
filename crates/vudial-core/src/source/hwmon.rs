//! hwmon sysfs channels (`/sys/class/hwmon/hwmon*`): temperature, fan,
//! power, voltage and current.
//!
//! A sensor is identified as `"<name> <label>"`: `name` is the chip name,
//! `label` is `<prefix>N_label`, or `<prefix>N` (e.g. `temp1`, `fan2`, `in0`)
//! when the driver provides no label. When several chips share a name, the
//! second and later ones (in hwmon number order) are `name#2`, `name#3`, ...
//!
//! Units (sysfs → value): temp m°C → °C, fan RPM → RPM, power µW → W,
//! in mV → V, curr mA → A. Source:
//! https://raw.githubusercontent.com/torvalds/linux/master/Documentation/ABI/testing/sysfs-class-hwmon

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::{Sampler, read_f64, read_trimmed, source_err};
use crate::error::Result;

/// Entries `<prefix><N><suffix>` in `dir`, sorted by N.
pub(super) fn numbered(dir: &Path, prefix: &str, suffix: &str) -> Vec<(u32, PathBuf)> {
    let mut out: Vec<(u32, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let n = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
            if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((n.parse().ok()?, e.path()))
        })
        .collect();
    out.sort_by_key(|(n, _)| *n);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Temp,
    Fan,
    Power,
    Voltage,
    Current,
}

impl Channel {
    pub const ALL: [Channel; 5] = [Channel::Temp, Channel::Fan, Channel::Power, Channel::Voltage, Channel::Current];

    /// sysfs attribute prefix.
    fn prefix(self) -> &'static str {
        match self {
            Channel::Temp => "temp",
            Channel::Fan => "fan",
            Channel::Power => "power",
            Channel::Voltage => "in",
            Channel::Current => "curr",
        }
    }

    /// Divisor from the sysfs unit to the reported unit.
    fn scale(self) -> f64 {
        match self {
            Channel::Temp | Channel::Voltage | Channel::Current => 1e3,
            Channel::Fan => 1.0,
            Channel::Power => 1e6,
        }
    }

    /// Value files, in order of preference: power has `powerN_input`
    /// (instantaneous) and/or `powerN_average`; the others `_input` only.
    fn suffixes(self) -> &'static [&'static str] {
        match self {
            Channel::Power => &["_input", "_average"],
            _ => &["_input"],
        }
    }

    fn name(self) -> &'static str {
        match self {
            Channel::Temp => "temperature",
            Channel::Fan => "fan",
            Channel::Power => "power",
            Channel::Voltage => "voltage",
            Channel::Current => "current",
        }
    }
}

/// Value file of channel `n` on `dev`, preferring the first suffix present.
pub(super) fn channel_file(dev: &Path, channel: Channel, n: u32) -> Option<PathBuf> {
    channel
        .suffixes()
        .iter()
        .map(|s| dev.join(format!("{}{n}{s}", channel.prefix())))
        .find(|p| p.exists())
}

/// Sensors of every channel in one pass over the hwmon devices, as
/// `(channel, identifier, value file)`, in hwmon number order per chip.
pub fn all_sensors(sys: &Path) -> Vec<(Channel, String, PathBuf)> {
    scan(sys, &Channel::ALL)
}

/// One pass over the hwmon devices, reading only `channels`.
fn scan(sys: &Path, channels: &[Channel]) -> Vec<(Channel, String, PathBuf)> {
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut out = Vec::new();
    for (_, dev) in numbered(&sys.join("class/hwmon"), "hwmon", "") {
        let Ok(name) = read_trimmed(&dev.join("name")) else {
            continue;
        };
        let count = seen.entry(name.clone()).or_default();
        *count += 1;
        let chip = if *count == 1 { name } else { format!("{name}#{count}") };
        for &channel in channels {
            let prefix = channel.prefix();
            let mut ns: Vec<u32> = channel
                .suffixes()
                .iter()
                .flat_map(|s| numbered(&dev, prefix, s))
                .map(|(n, _)| n)
                .collect();
            ns.sort_unstable();
            ns.dedup();
            for n in ns {
                let Some(file) = channel_file(&dev, channel, n) else { continue };
                let label = read_trimmed(&dev.join(format!("{prefix}{n}_label")))
                    .ok()
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| format!("{prefix}{n}"));
                out.push((channel, format!("{chip} {label}"), file));
            }
        }
    }
    out
}

/// All sensors of `channel` as `(identifier, value file)`.
pub fn sensors(sys: &Path, channel: Channel) -> Vec<(String, PathBuf)> {
    scan(sys, &[channel])
        .into_iter()
        .filter(|(c, _, _)| *c == channel)
        .map(|(_, id, file)| (id, file))
        .collect()
}

/// All temperature inputs as `(identifier, tempN_input path)`.
pub fn temp_sensors(sys: &Path) -> Vec<(String, PathBuf)> {
    sensors(sys, Channel::Temp)
}

/// One hwmon channel value in °C, RPM, W, V or A.
pub struct Hwmon {
    sys: PathBuf,
    channel: Channel,
    sensor: String,
    input: PathBuf,
}

fn find(sys: &Path, channel: Channel, sensor: &str) -> Result<PathBuf> {
    sensors(sys, channel)
        .into_iter()
        .find(|(id, _)| id == sensor)
        .map(|(_, p)| p)
        .ok_or_else(|| source_err(format!("{} sensor {sensor:?} not found", channel.name())))
}

impl Hwmon {
    pub fn new(sys: &Path, channel: Channel, sensor: &str) -> Result<Self> {
        Ok(Hwmon {
            sys: sys.to_path_buf(),
            channel,
            sensor: sensor.to_string(),
            input: find(sys, channel, sensor)?,
        })
    }
}

impl Sampler for Hwmon {
    fn sample(&mut self) -> Result<Option<f64>> {
        let raw = match read_f64(&self.input) {
            Ok(v) => v,
            // hwmon numbers can change when a driver reloads; resolve again once.
            Err(_) => {
                self.input = find(&self.sys, self.channel, &self.sensor)?;
                read_f64(&self.input)?
            }
        };
        Ok(Some(raw / self.channel.scale()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(root: &Path, n: u32, name: &str, temps: &[(u32, Option<&str>, i64)]) -> PathBuf {
        let dev = root.join(format!("class/hwmon/hwmon{n}"));
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("name"), format!("{name}\n")).unwrap();
        for (i, label, milli) in temps {
            fs::write(dev.join(format!("temp{i}_input")), format!("{milli}\n")).unwrap();
            if let Some(l) = label {
                fs::write(dev.join(format!("temp{i}_label")), format!("{l}\n")).unwrap();
            }
        }
        dev
    }

    fn fake_sys(name: &str) -> PathBuf {
        let root = crate::fs::tests::temp_dir(name);
        chip(&root, 10, "nvme", &[(1, Some("Composite"), 41850)]);
        chip(&root, 2, "k10temp", &[(1, Some("Tctl"), 55250), (3, Some("Tccd1"), 50000)]);
        chip(&root, 3, "nvme", &[(1, Some("Composite"), 39850)]);
        chip(&root, 5, "spd5118", &[(1, None, 38000)]);
        // Not a hwmon entry; ignored.
        fs::create_dir_all(root.join("class/hwmon/hwmonX")).unwrap();
        root
    }

    #[test]
    fn lists_sensors_with_names_and_duplicates() {
        let root = fake_sys("hwmon-list");
        let ids: Vec<String> = temp_sensors(&root).into_iter().map(|(id, _)| id).collect();
        assert_eq!(
            ids,
            ["k10temp Tctl", "k10temp Tccd1", "nvme Composite", "spd5118 temp1", "nvme#2 Composite"]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reads_degrees() {
        let root = fake_sys("hwmon-read");
        assert_eq!(Hwmon::new(&root, Channel::Temp, "k10temp Tctl").unwrap().sample().unwrap(), Some(55.25));
        assert_eq!(Hwmon::new(&root, Channel::Temp, "nvme#2 Composite").unwrap().sample().unwrap(), Some(41.85));
        assert!(Hwmon::new(&root, Channel::Temp, "k10temp Tdie").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn other_channels_and_units() {
        let root = crate::fs::tests::temp_dir("hwmon-channels");
        let dev = chip(&root, 0, "nct6798", &[]);
        let w = |f: &str, v: &str| fs::write(dev.join(f), format!("{v}\n")).unwrap();
        w("fan1_input", "1250");
        w("fan2_input", "0");
        w("fan2_label", "PUMP");
        w("in0_input", "1104");
        w("curr1_input", "2500");
        w("power1_average", "45500000");
        w("power2_input", "1000000");
        w("power2_average", "2000000");
        let ids = |c| sensors(&root, c).into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(ids(Channel::Fan), ["nct6798 fan1", "nct6798 PUMP"]);
        assert_eq!(ids(Channel::Power), ["nct6798 power1", "nct6798 power2"]);
        assert_eq!(ids(Channel::Voltage), ["nct6798 in0"]);
        assert!(ids(Channel::Temp).is_empty());
        let s = |c, id| Hwmon::new(&root, c, id).unwrap().sample().unwrap().unwrap();
        assert_eq!(s(Channel::Fan, "nct6798 fan1"), 1250.0);
        assert_eq!(s(Channel::Voltage, "nct6798 in0"), 1.104);
        assert_eq!(s(Channel::Current, "nct6798 curr1"), 2.5);
        assert_eq!(s(Channel::Power, "nct6798 power1"), 45.5);
        assert_eq!(s(Channel::Power, "nct6798 power2"), 1.0, "_input preferred over _average");
        assert!(Hwmon::new(&root, Channel::Fan, "nct6798 in0").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn all_sensors_match_per_channel_lists() {
        let root = fake_sys("hwmon-all");
        fs::write(root.join("class/hwmon/hwmon2/fan1_input"), "900\n").unwrap();
        let all = all_sensors(&root);
        for channel in Channel::ALL {
            let from_all: Vec<_> =
                all.iter().filter(|(c, _, _)| *c == channel).map(|(_, id, f)| (id.clone(), f.clone())).collect();
            assert_eq!(from_all, sensors(&root, channel), "{channel:?}");
        }
        assert_eq!(sensors(&root, Channel::Fan)[0].0, "k10temp fan1");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn re_resolves_after_renumbering() {
        let root = fake_sys("hwmon-renumber");
        let mut t = Hwmon::new(&root, Channel::Temp, "spd5118 temp1").unwrap();
        fs::rename(root.join("class/hwmon/hwmon5"), root.join("class/hwmon/hwmon7")).unwrap();
        assert_eq!(t.sample().unwrap(), Some(38.0));
        fs::remove_dir_all(root.join("class/hwmon/hwmon7")).unwrap();
        assert!(t.sample().is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
