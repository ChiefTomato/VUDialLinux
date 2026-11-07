//! Pressure stall information from `/proc/pressure/{cpu,memory,io}`.
//!
//! Each file has a `some` and a `full` line with `avg10`, `avg60` and
//! `avg300`: the share of time (%) tasks were stalled on the resource over
//! that window. `some`: at least one task stalled; `full`: all non-idle
//! tasks stalled at once. System-wide CPU `full` is undefined (reads 0).
//! Source: https://docs.kernel.org/accounting/psi.html

use std::path::{Path, PathBuf};

use super::{Sampler, read_trimmed, source_err};
use crate::config::{PressureResource, PressureScope};
use crate::error::Result;

pub struct Pressure {
    path: PathBuf,
    scope: &'static str,
    key: String,
}

impl Pressure {
    pub fn new(proc: &Path, resource: PressureResource, scope: PressureScope, window: u32) -> Result<Self> {
        let file = match resource {
            PressureResource::Cpu => "cpu",
            PressureResource::Memory => "memory",
            PressureResource::Io => "io",
        };
        let scope = match scope {
            PressureScope::Some => "some",
            PressureScope::Full => "full",
        };
        let mut p = Pressure { path: proc.join("pressure").join(file), scope, key: format!("avg{window}") };
        p.sample()?;
        Ok(p)
    }
}

/// The `key=` value on the line starting with `scope` in `text`.
fn parse(text: &str, scope: &str, key: &str) -> Option<f64> {
    let line = text.lines().find(|l| l.split_whitespace().next() == Some(scope))?;
    line.split_whitespace()
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .and_then(|(_, v)| v.parse().ok())
}

impl Sampler for Pressure {
    fn sample(&mut self) -> Result<Option<f64>> {
        let text = read_trimmed(&self.path)?;
        let v = parse(&text, self.scope, &self.key)
            .ok_or_else(|| source_err(format!("{}: no {} {}", self.path.display(), self.scope, self.key)))?;
        Ok(Some(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const IO: &str = "some avg10=1.50 avg60=0.75 avg300=0.10 total=1018551\nfull avg10=0.20 avg60=0.05 avg300=0.00 total=4000\n";

    #[test]
    fn parses_lines() {
        assert_eq!(parse(IO, "some", "avg10"), Some(1.5));
        assert_eq!(parse(IO, "some", "avg300"), Some(0.1));
        assert_eq!(parse(IO, "full", "avg60"), Some(0.05));
        assert_eq!(parse(IO, "full", "avg30"), None);
        assert_eq!(parse("some avg10=x", "some", "avg10"), None);
        assert_eq!(parse("", "some", "avg10"), None);
    }

    #[test]
    fn reads_file() {
        let root = crate::fs::tests::temp_dir("psi");
        fs::create_dir_all(root.join("pressure")).unwrap();
        fs::write(root.join("pressure/io"), IO).unwrap();
        let mut p = Pressure::new(&root, PressureResource::Io, PressureScope::Full, 10).unwrap();
        assert_eq!(p.sample().unwrap(), Some(0.2));
        assert!(Pressure::new(&root, PressureResource::Memory, PressureScope::Some, 10).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
