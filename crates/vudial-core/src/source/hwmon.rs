//! Temperatures from hwmon sysfs (`/sys/class/hwmon/hwmon*`).
//!
//! A sensor is identified as `"<name> <label>"`: `name` is the chip name,
//! `label` is `tempN_label`, or `tempN` when the driver provides no label.
//! When several chips share a name, the second and later ones (in hwmon
//! number order) are `name#2`, `name#3`, ...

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

/// All temperature inputs as `(identifier, tempN_input path)`.
pub fn temp_sensors(sys: &Path) -> Vec<(String, PathBuf)> {
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut out = Vec::new();
    for (_, dev) in numbered(&sys.join("class/hwmon"), "hwmon", "") {
        let Ok(name) = read_trimmed(&dev.join("name")) else {
            continue;
        };
        let count = seen.entry(name.clone()).or_default();
        *count += 1;
        let chip = if *count == 1 { name } else { format!("{name}#{count}") };
        for (n, input) in numbered(&dev, "temp", "_input") {
            let label = read_trimmed(&dev.join(format!("temp{n}_label")))
                .ok()
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| format!("temp{n}"));
            out.push((format!("{chip} {label}"), input));
        }
    }
    out
}

/// One hwmon temperature in °C (`tempN_input` is in millidegrees).
pub struct Temp {
    sys: PathBuf,
    sensor: String,
    input: PathBuf,
}

fn find(sys: &Path, sensor: &str) -> Result<PathBuf> {
    temp_sensors(sys)
        .into_iter()
        .find(|(id, _)| id == sensor)
        .map(|(_, p)| p)
        .ok_or_else(|| source_err(format!("temperature sensor {sensor:?} not found")))
}

impl Temp {
    pub fn new(sys: &Path, sensor: &str) -> Result<Self> {
        Ok(Temp {
            sys: sys.to_path_buf(),
            sensor: sensor.to_string(),
            input: find(sys, sensor)?,
        })
    }
}

impl Sampler for Temp {
    fn sample(&mut self) -> Result<Option<f64>> {
        let milli = match read_f64(&self.input) {
            Ok(v) => v,
            // hwmon numbers can change when a driver reloads; resolve again once.
            Err(_) => {
                self.input = find(&self.sys, &self.sensor)?;
                read_f64(&self.input)?
            }
        };
        Ok(Some(milli / 1000.0))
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
        assert_eq!(Temp::new(&root, "k10temp Tctl").unwrap().sample().unwrap(), Some(55.25));
        assert_eq!(Temp::new(&root, "nvme#2 Composite").unwrap().sample().unwrap(), Some(41.85));
        assert!(Temp::new(&root, "k10temp Tdie").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn re_resolves_after_renumbering() {
        let root = fake_sys("hwmon-renumber");
        let mut t = Temp::new(&root, "spd5118 temp1").unwrap();
        fs::rename(root.join("class/hwmon/hwmon5"), root.join("class/hwmon/hwmon7")).unwrap();
        assert_eq!(t.sample().unwrap(), Some(38.0));
        fs::remove_dir_all(root.join("class/hwmon/hwmon7")).unwrap();
        assert!(t.sample().is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
