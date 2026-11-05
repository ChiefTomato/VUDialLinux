//! Daemon status file (TOML), written by vudiald and read by the TUI.
//!
//! Unknown keys are ignored so an older TUI can read a newer daemon's file.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::fs::write_atomic;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// Unix time of the write, in seconds.
    pub updated: u64,
    #[serde(default)]
    pub hub: HubStatus,
    #[serde(default)]
    pub dials: Vec<DialStatus>,
    /// Result of the latest provisioning request, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provision: Option<ProvisionStatus>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionStatus {
    /// Id from the request file.
    pub id: u64,
    pub state: ProvisionState,
    /// UIDs of dials that came online during the run.
    #[serde(default)]
    pub added: Vec<String>,
    /// Failure reason, empty unless `state` is `failed`.
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProvisionState {
    #[default]
    Running,
    Done,
    Failed,
}

/// Provisioning request, written by the TUI to
/// [`crate::fs::provision_request_path`] and consumed by vudiald.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionRequest {
    pub id: u64,
}

impl ProvisionRequest {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(toml::from_str(s)?)
    }

    pub fn load(path: &Path) -> Result<Self> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, toml::to_string(self)?.as_bytes())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubStatus {
    /// Device path in use, empty if none.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub connected: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DialStatus {
    /// Bus index at the time of the write.
    pub index: u8,
    pub uid: String,
    #[serde(default)]
    pub name: String,
    /// Last needle value sent, 0–100.
    #[serde(default)]
    pub percent: u8,
    /// Last raw source value, in the source's unit (see
    /// [`crate::source::unit`]); absent until the first sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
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
                    value: Some(42.25),
                    error: String::new(),
                },
                DialStatus {
                    index: 1,
                    uid: "AB01".into(),
                    name: String::new(),
                    percent: 0,
                    value: None,
                    error: "hub returned status DeviceOffline".into(),
                },
            ],
            provision: Some(ProvisionStatus {
                id: 7,
                state: ProvisionState::Done,
                added: vec!["AB01".into()],
                error: String::new(),
            }),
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
    fn provision_section_parses_and_is_optional() {
        let s = Status::parse("updated = 1\n[provision]\nid = 5\nstate = \"failed\"\nerror = \"hub not connected\"").unwrap();
        let p = s.provision.unwrap();
        assert_eq!((p.id, p.state, p.error.as_str()), (5, ProvisionState::Failed, "hub not connected"));
        assert!(p.added.is_empty());
        assert!(!Status::default().to_toml().unwrap().contains("provision"));
    }

    #[test]
    fn provision_request_round_trip() {
        let dir = crate::fs::tests::temp_dir("provision-request");
        let path = dir.join("provision");
        ProvisionRequest { id: 1_793_901_655_123 }.save(&path).unwrap();
        assert_eq!(ProvisionRequest::load(&path).unwrap().id, 1_793_901_655_123);
        assert!(ProvisionRequest::parse("id = \"x\"").is_err());
        let _ = std::fs::remove_dir_all(dir);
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
