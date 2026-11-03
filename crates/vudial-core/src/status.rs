//! Daemon status file (TOML), written by vudiald and read by the TUI.
//!
//! Unknown keys are ignored so an older TUI can read a newer daemon's file.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::fs::write_atomic;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Unix time of the write, in seconds.
    pub updated: u64,
    #[serde(default)]
    pub hub: HubStatus,
    #[serde(default)]
    pub dials: Vec<DialStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubStatus {
    /// Device path in use, empty if none.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub connected: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialStatus {
    /// Bus index at the time of the write.
    pub index: u8,
    pub uid: String,
    #[serde(default)]
    pub name: String,
    /// Last needle value sent, 0–100.
    #[serde(default)]
    pub percent: u8,
    /// Last error, empty if none.
    #[serde(default)]
    pub error: String,
}

impl Status {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(toml::from_str(s)?)
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, self.to_toml()?.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;

    fn sample() -> Status {
        Status {
            updated: 1_793_750_400,
            hub: HubStatus { path: "/dev/ttyUSB0".into(), connected: true },
            dials: vec![
                DialStatus {
                    index: 0,
                    uid: "240063000750524834313020".into(),
                    name: "CPU".into(),
                    percent: 42,
                    error: String::new(),
                },
                DialStatus {
                    index: 1,
                    uid: "AB01".into(),
                    name: String::new(),
                    percent: 0,
                    error: "hub returned status DeviceOffline".into(),
                },
            ],
        }
    }

    #[test]
    fn parses_documented_layout() {
        let s = Status::parse(
            r#"
updated = 1793750400
[hub]
path = "/dev/ttyUSB0"
connected = true
[[dials]]
index = 0
uid = "240063000750524834313020"
name = "CPU"
percent = 42
error = ""
"#,
        )
        .unwrap();
        assert_eq!(s.hub.path, "/dev/ttyUSB0");
        assert_eq!(s.dials.len(), 1);
        assert_eq!(s.dials[0].percent, 42);
    }

    #[test]
    fn round_trip() {
        let s = sample();
        assert_eq!(Status::parse(&s.to_toml().unwrap()).unwrap(), s);
        assert_eq!(Status::parse(&Status::default().to_toml().unwrap()).unwrap(), Status::default());
    }

    #[test]
    fn ignores_unknown_keys_and_defaults_missing() {
        let s = Status::parse("updated = 1\nversion = 2\n[[dials]]\nindex = 3\nuid = \"AB\"\nfuture = true").unwrap();
        assert!(!s.hub.connected);
        assert_eq!(s.dials[0].index, 3);
        assert_eq!(s.dials[0].percent, 0);
    }

    #[test]
    fn rejects_missing_required() {
        assert!(matches!(Status::parse(""), Err(Error::Parse(_))));
        assert!(matches!(Status::parse("updated = 1\n[[dials]]\nindex = 0"), Err(Error::Parse(_))));
    }

    #[test]
    fn save_and_load() {
        let d = crate::fs::tests::temp_dir("status");
        let path = d.join("vudial").join("status");
        sample().save(&path).unwrap();
        assert_eq!(Status::load(&path).unwrap(), sample());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
