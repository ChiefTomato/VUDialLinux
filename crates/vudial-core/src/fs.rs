//! File locations and atomic writes.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub const APP_DIR: &str = "vudial";
pub const CONFIG_FILE: &str = "config.toml";
pub const STATUS_FILE: &str = "status";
pub const PROVISION_FILE: &str = "provision";
pub const FACES_FILE: &str = "faces";

/// `$XDG_CONFIG_HOME/vudial/config.toml`, falling back to
/// `$HOME/.config/vudial/config.toml`.
pub fn config_path() -> Result<PathBuf> {
    config_path_from(|k| std::env::var_os(k))
}

/// `$XDG_RUNTIME_DIR/vudial/status`. There is no fallback.
pub fn status_path() -> Result<PathBuf> {
    status_path_from(|k| std::env::var_os(k))
}

/// `$XDG_STATE_HOME/vudial/faces`, falling back to
/// `$HOME/.local/state/vudial/faces`: what vudiald last drew on each face.
pub fn faces_path() -> Result<PathBuf> {
    faces_path_from(|k| std::env::var_os(k))
}

fn faces_path_from(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    let base = match abs_var(&env, "XDG_STATE_HOME") {
        Some(p) => p,
        None => abs_var(&env, "HOME")
            .ok_or(Error::NoBaseDir("XDG_STATE_HOME or HOME"))?
            .join(".local/state"),
    };
    Ok(base.join(APP_DIR).join(FACES_FILE))
}

/// `$XDG_RUNTIME_DIR/vudial/provision`, the provisioning request file.
pub fn provision_request_path() -> Result<PathBuf> {
    Ok(status_path()?.with_file_name(PROVISION_FILE))
}

/// An environment value as a path, if set and absolute. Relative values are
/// ignored.
fn abs_var(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Option<PathBuf> {
    env(key).map(PathBuf::from).filter(|p| p.is_absolute())
}

fn config_path_from(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    let base = match abs_var(&env, "XDG_CONFIG_HOME") {
        Some(p) => p,
        None => abs_var(&env, "HOME")
            .ok_or(Error::NoBaseDir("XDG_CONFIG_HOME or HOME"))?
            .join(".config"),
    };
    Ok(base.join(APP_DIR).join(CONFIG_FILE))
}

fn status_path_from(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    let base = abs_var(&env, "XDG_RUNTIME_DIR").ok_or(Error::NoBaseDir("XDG_RUNTIME_DIR"))?;
    Ok(base.join(APP_DIR).join(STATUS_FILE))
}

/// Replace `path` with `contents` so readers see either the old or the new
/// file, never a partial one. Missing parent directories are created with
/// mode 0700; the file gets mode 0600.
///
/// Writes `.<name>.tmp` in the same directory, fsyncs it, renames it over
/// `path`, then fsyncs the directory.
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;

    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(".tmp");
    let tmp = dir.join(tmp_name);

    // A leftover from an interrupted write is safe to discard.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }

    let result = (|| -> io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(contents)?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(result?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Fresh, empty directory under the system temp dir.
    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vudial-core-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| OsString::from(v))
    }

    #[test]
    fn config_path_prefers_xdg() {
        let p = config_path_from(env(&[("XDG_CONFIG_HOME", "/x/cfg"), ("HOME", "/home/u")])).unwrap();
        assert_eq!(p, PathBuf::from("/x/cfg/vudial/config.toml"));
    }

    #[test]
    fn faces_path_prefers_xdg_then_home() {
        let p = faces_path_from(env(&[("XDG_STATE_HOME", "/s"), ("HOME", "/home/u")])).unwrap();
        assert_eq!(p, PathBuf::from("/s/vudial/faces"));
        let p = faces_path_from(env(&[("HOME", "/home/u")])).unwrap();
        assert_eq!(p, PathBuf::from("/home/u/.local/state/vudial/faces"));
        assert!(faces_path_from(env(&[])).is_err());
    }

    #[test]
    fn config_path_falls_back_to_home() {
        let p = config_path_from(env(&[("HOME", "/home/u")])).unwrap();
        assert_eq!(p, PathBuf::from("/home/u/.config/vudial/config.toml"));
        let p = config_path_from(env(&[("XDG_CONFIG_HOME", "rel"), ("HOME", "/home/u")])).unwrap();
        assert_eq!(p, PathBuf::from("/home/u/.config/vudial/config.toml"));
    }

    #[test]
    fn config_path_needs_a_base() {
        assert!(matches!(config_path_from(env(&[])), Err(Error::NoBaseDir(_))));
    }

    #[test]
    fn status_path_needs_runtime_dir() {
        let p = status_path_from(env(&[("XDG_RUNTIME_DIR", "/run/user/1000")])).unwrap();
        assert_eq!(p, PathBuf::from("/run/user/1000/vudial/status"));
        assert!(matches!(status_path_from(env(&[("HOME", "/h")])), Err(Error::NoBaseDir(_))));
        assert!(matches!(
            status_path_from(env(&[("XDG_RUNTIME_DIR", "run")])),
            Err(Error::NoBaseDir(_))
        ));
    }

    #[test]
    fn write_atomic_creates_and_replaces() {
        let d = temp_dir("atomic");
        let path = d.join("sub").join("file.toml");

        write_atomic(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");

        let entries: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsString::from("file.toml")]);

        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn write_atomic_discards_stale_temp() {
        let d = temp_dir("stale");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join(".f.tmp"), b"stale").unwrap();
        write_atomic(&d.join("f"), b"new").unwrap();
        assert_eq!(fs::read(d.join("f")).unwrap(), b"new");
        assert!(!d.join(".f.tmp").exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
