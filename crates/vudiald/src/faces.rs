//! What vudiald last drew on each dial's e-ink, so an unchanged face is not
//! uploaded again on every start or reconnect (an upload takes ~1.9 s and
//! the panel keeps its image without power).
//!
//! File: TOML table UID → hash of the packed image (FNV-1a 64, hex). If
//! something else draws on a panel, the daemon does not know; deleting the
//! file forces a redraw of every face on the next start.

use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct FaceCache {
    /// None: in memory only (tests, or no state dir).
    path: Option<PathBuf>,
    faces: BTreeMap<String, String>,
}

/// FNV-1a 64-bit; stable across toolchains, unlike `DefaultHasher`.
pub fn hash(data: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

impl FaceCache {
    pub fn in_memory() -> Self {
        FaceCache { path: None, faces: BTreeMap::new() }
    }

    /// Load from `path`; a missing or unreadable file is an empty cache
    /// (every face is drawn once).
    pub fn load(path: PathBuf) -> Self {
        let faces = match std::fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
                eprintln!("{}: ignored: {e}", path.display());
                BTreeMap::new()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => {
                eprintln!("{}: ignored: {e}", path.display());
                BTreeMap::new()
            }
        };
        FaceCache { path: Some(path), faces }
    }

    /// Whether `uid` already shows the image with hash `h`.
    pub fn shows(&self, uid: &str, h: &str) -> bool {
        self.faces.get(uid).is_some_and(|x| x == h)
    }

    /// Record a successful upload and save the file (errors are logged).
    pub fn set(&mut self, uid: &str, h: String) {
        self.faces.insert(uid.to_string(), h);
        let Some(path) = &self.path else { return };
        let r = toml::to_string(&self.faces)
            .map_err(|e| e.to_string())
            .and_then(|s| vudial_core::fs::write_atomic(path, s.as_bytes()).map_err(|e| e.to_string()));
        if let Err(e) = r {
            eprintln!("{}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_fnv1a() {
        // Reference values of FNV-1a 64.
        assert_eq!(hash(b""), "cbf29ce484222325");
        assert_eq!(hash(b"a"), "af63dc4c8601ec8c");
    }

    #[test]
    fn persists_across_loads() {
        let dir = std::env::temp_dir().join(format!("vudiald-faces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("faces");
        let mut c = FaceCache::load(path.clone());
        assert!(!c.shows("AA", "1"));
        c.set("AA", "1".into());
        let c = FaceCache::load(path.clone());
        assert!(c.shows("AA", "1"));
        assert!(!c.shows("AA", "2"));
        std::fs::write(&path, "not toml [").unwrap();
        assert!(!FaceCache::load(path).shows("AA", "1"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
