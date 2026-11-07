//! Numeric value from a regular file or a FIFO.
//!
//! A regular file is read on each sample; its first line is the value. A FIFO
//! is opened non-blocking and kept open; the last complete line received is
//! the value, and it is kept while no new data arrives. Other file types
//! (devices, directories) are rejected so a read can never block.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::{Sampler, source_err};
use crate::error::Result;

/// Bytes read from a regular file; the value must be on the first line.
const MAX_FILE_READ: u64 = 4096;
/// Longest FIFO line accepted.
const MAX_LINE: usize = 4096;
/// Bytes read from a FIFO per sample. A writer that keeps the FIFO full
/// cannot hold the caller in the read loop; the rest is read next sample.
const MAX_FIFO_READ: usize = 64 * 1024;

fn parse(line: &[u8], path: &Path) -> Result<Option<f64>> {
    let s = String::from_utf8_lossy(line);
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    s.parse()
        .map(Some)
        .map_err(|_| source_err(format!("{}: not a number: {s:?}", path.display())))
}

pub struct ValueFile {
    path: PathBuf,
    fifo: Option<Fifo>,
}

impl ValueFile {
    /// The path is checked on each sample, so it may appear later.
    pub fn new(path: &Path) -> Self {
        ValueFile { path: path.to_path_buf(), fifo: None }
    }
}

impl Sampler for ValueFile {
    fn sample(&mut self) -> Result<Option<f64>> {
        if let Some(f) = &mut self.fifo {
            return f.sample(&self.path);
        }
        let ctx = |e: io::Error| source_err(format!("{}: {e}", self.path.display()));
        let meta = fs::metadata(&self.path).map_err(ctx)?;
        if meta.file_type().is_fifo() {
            return self.fifo.insert(Fifo::open(&self.path)?).sample(&self.path);
        }
        if !meta.is_file() {
            return Err(source_err(format!("{}: not a regular file or FIFO", self.path.display())));
        }
        let mut buf = Vec::new();
        File::open(&self.path)
            .and_then(|f| f.take(MAX_FILE_READ).read_to_end(&mut buf))
            .map_err(ctx)?;
        let first = buf.split(|&b| b == b'\n').next().unwrap_or_default();
        parse(first, &self.path)
    }
}

struct Fifo {
    file: File,
    buf: Vec<u8>,
    last: Option<f64>,
    /// Bytes read by the last sample (at most `MAX_FIFO_READ`).
    read_last: usize,
}

impl Fifo {
    fn open(path: &Path) -> Result<Self> {
        // O_NONBLOCK: open does not wait for a writer, and reads return
        // WouldBlock (writer connected, no data) or 0 (no writer).
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .map_err(|e| source_err(format!("{}: {e}", path.display())))?;
        Ok(Fifo { file, buf: Vec::new(), last: None, read_last: 0 })
    }

    fn sample(&mut self, path: &Path) -> Result<Option<f64>> {
        let mut chunk = [0u8; 4096];
        self.read_last = 0;
        while self.read_last < MAX_FIFO_READ {
            match self.file.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    self.read_last += n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(source_err(format!("{}: {e}", path.display()))),
            }
        }

        if let Some(end) = self.buf.iter().rposition(|&b| b == b'\n') {
            let complete: Vec<u8> = self.buf.drain(..=end).collect();
            let last_line = complete[..end]
                .split(|&b| b == b'\n')
                .rev()
                .find(|l| !l.trim_ascii().is_empty());
            if let Some(line) = last_line
                && let Some(v) = parse(line, path)?
            {
                self.last = Some(v);
            }
        }
        if self.buf.len() > MAX_LINE {
            self.buf.clear();
            return Err(source_err(format!("{}: line longer than {MAX_LINE} bytes", path.display())));
        }
        Ok(self.last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;

    fn dir(name: &str) -> PathBuf {
        let d = crate::fs::tests::temp_dir(name);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn regular_file() {
        let d = dir("file-regular");
        let p = d.join("v");
        let mut s = ValueFile::new(&p);
        assert!(s.sample().is_err(), "missing file");

        for (content, want) in [
            ("42\n", Some(42.0)),
            ("  -3.5  \n", Some(-3.5)),
            ("7", Some(7.0)),
            ("12\nignored\n", Some(12.0)),
            ("", None),
            ("\n", None),
        ] {
            fs::write(&p, content).unwrap();
            assert_eq!(s.sample().unwrap(), want, "{content:?}");
        }
        fs::write(&p, "abc\n").unwrap();
        assert!(s.sample().is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn rejects_directory() {
        let d = dir("file-dir");
        assert!(ValueFile::new(&d).sample().is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    fn mkfifo(p: &Path) {
        let c = CString::new(p.as_os_str().as_bytes()).unwrap();
        // SAFETY: c is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }

    #[test]
    fn fifo_latest_line_wins_and_is_kept() {
        let d = dir("file-fifo");
        let p = d.join("fifo");
        mkfifo(&p);

        let mut s = ValueFile::new(&p);
        assert_eq!(s.sample().unwrap(), None, "no writer yet");

        let mut w = OpenOptions::new().write(true).open(&p).unwrap();
        assert_eq!(s.sample().unwrap(), None, "writer, no data");

        w.write_all(b"1\n2\n\n3").unwrap();
        assert_eq!(s.sample().unwrap(), Some(2.0), "partial line not used");

        w.write_all(b"4\n").unwrap();
        assert_eq!(s.sample().unwrap(), Some(34.0), "partial line completed");

        drop(w);
        assert_eq!(s.sample().unwrap(), Some(34.0), "kept after writer closes");

        let mut w = OpenOptions::new().write(true).open(&p).unwrap();
        w.write_all(b"x\n").unwrap();
        assert!(s.sample().is_err());
        w.write_all(b"5\n").unwrap();
        assert_eq!(s.sample().unwrap(), Some(5.0), "recovers after a bad line");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn fifo_read_is_bounded_per_sample() {
        let d = dir("file-fifo-flood");
        let p = d.join("fifo");
        mkfifo(&p);
        let mut s = ValueFile::new(&p);
        assert_eq!(s.sample().unwrap(), None);
        // A writer with far more data than one sample may read.
        let wp = p.clone();
        let writer = std::thread::spawn(move || {
            let mut w = OpenOptions::new().write(true).open(&wp).unwrap();
            w.write_all(&b"1\n".repeat(128 * 1024)).unwrap();
            w.write_all(b"7\n").unwrap();
        });
        let mut samples = 0;
        loop {
            let v = s.sample().unwrap();
            let f = s.fifo.as_ref().unwrap();
            assert!(f.read_last <= MAX_FIFO_READ, "read {} bytes", f.read_last);
            assert!(f.buf.len() <= MAX_LINE, "buffer {} bytes", f.buf.len());
            samples += 1;
            if v == Some(7.0) {
                break;
            }
            assert!(samples < 1000, "value 7 never arrived");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(samples >= 4, "256 KiB needs several samples, took {samples}");
        writer.join().unwrap();
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn fifo_overlong_line() {
        let d = dir("file-fifo-long");
        let p = d.join("fifo");
        mkfifo(&p);
        let mut s = ValueFile::new(&p);
        // Opens the read end; opening the write end first would block.
        assert_eq!(s.sample().unwrap(), None);
        let mut w = OpenOptions::new().write(true).open(&p).unwrap();
        w.write_all(&[b'1'; MAX_LINE + 1]).unwrap();
        assert!(s.sample().is_err());
        w.write_all(b"\n9\n").unwrap();
        assert_eq!(s.sample().unwrap(), Some(9.0));
        fs::remove_dir_all(&d).unwrap();
    }
}
