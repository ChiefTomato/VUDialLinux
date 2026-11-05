//! vudiald: owns the hub's serial port and drives the dials from the config.
//!
//! No network or IPC listener. Input: the config file (watched, and
//! re-read on SIGHUP). Output: the status file. SIGTERM/SIGINT park all
//! dials (needle 0, backlight off) and exit.
//!
//! Usage: vudiald [--config PATH]

mod daemon;

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use notify::{RecursiveMode, Watcher};
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
use vudial_core::config::PORT_AUTO;
use vudial_core::status::HubStatus;
use vudial_core::{Config, Status, fs};
use vudial_hw::{Hub, SerialTransport};

use daemon::Daemon;

/// Longest sleep in the main loop, so signals are handled promptly.
const MAX_WAIT: Duration = Duration::from_millis(100);
/// Status is rewritten at least this often, so `updated` shows liveness.
const STATUS_HEARTBEAT: Duration = Duration::from_secs(5);
/// Changed status is written at most this often.
const STATUS_MIN_PERIOD: Duration = Duration::from_secs(1);

type BoxError = Box<dyn std::error::Error>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn parse_args() -> Result<Option<PathBuf>, BoxError> {
    let mut args = std::env::args().skip(1);
    let mut config = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => config = Some(PathBuf::from(args.next().ok_or("--config needs a path")?)),
            "-h" | "--help" => {
                println!("usage: vudiald [--config PATH]");
                std::process::exit(0);
            }
            _ => return Err(format!("unknown argument: {a}").into()),
        }
    }
    Ok(config)
}

/// Load the config; a missing file is an empty config.
fn load_config(path: &Path) -> Result<Config, vudial_core::Error> {
    match Config::load(path) {
        Err(vudial_core::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("{}: not found, no dials configured", path.display());
            Ok(Config::default())
        }
        r => r,
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn write_status(path: &Path, status: &Status) {
    if let Err(e) = status.save(path) {
        eprintln!("status {}: {e}", path.display());
    }
}

fn run() -> Result<(), BoxError> {
    let config_path = match parse_args()? {
        Some(p) => p,
        None => fs::config_path()?,
    };
    let status_path = fs::status_path()?;
    let config = load_config(&config_path)?;

    let term = Arc::new(AtomicBool::new(false));
    let hup = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(SIGTERM, Arc::clone(&term))?;
    signal_hook::flag::register(SIGINT, Arc::clone(&term))?;
    signal_hook::flag::register(SIGHUP, Arc::clone(&hup))?;

    // Watch the directory: an atomic save replaces the file by rename.
    let config_dir = config_path.parent().ok_or("config path has no directory")?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(config_dir)?;
    let config_name = config_path.file_name().ok_or("config path has no file name")?.to_owned();
    let (tx, events) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(config_dir, RecursiveMode::NonRecursive)?;

    let port_setting = config.daemon.port.clone();
    let port = if config.daemon.port == PORT_AUTO {
        SerialTransport::find()?
            .into_iter()
            .next()
            .ok_or("no hub with VID 0403 / PID 6015 attached")?
    } else {
        config.daemon.port.clone()
    };
    eprintln!("opening {port}");
    let hub = Hub::new(SerialTransport::open(&port)?);
    let mut d = Daemon::start(hub, port.clone(), config, Instant::now())?;

    let is_config = |ev: notify::Result<notify::Event>| match ev {
        // Reading the file (also our own reload) raises access events.
        Ok(ev) => {
            !matches!(ev.kind, notify::EventKind::Access(_))
                && ev.paths.iter().any(|p| p.file_name() == Some(&config_name))
        }
        Err(e) => {
            eprintln!("config watch: {e}");
            false
        }
    };
    let mut last_status: Option<Instant> = None;
    let mut reload = false;
    let result = (|| -> Result<(), BoxError> {
        while !term.load(Ordering::SeqCst) {
            reload |= hup.swap(false, Ordering::SeqCst);
            while let Ok(ev) = events.try_recv() {
                reload |= is_config(ev);
            }
            if std::mem::take(&mut reload) {
                match load_config(&config_path) {
                    Ok(c) => {
                        if c.daemon.port != port_setting {
                            eprintln!("daemon.port changed; takes effect on restart");
                        }
                        eprintln!("config reloaded");
                        d.apply_config(c, Instant::now())?;
                    }
                    Err(e) => eprintln!("config not reloaded, keeping previous: {e}"),
                }
            }

            let now = Instant::now();
            d.tick(now)?;

            let since = last_status.map(|t| now.duration_since(t));
            let due = since.is_none_or(|s| s >= STATUS_HEARTBEAT)
                || (since.is_some_and(|s| s >= STATUS_MIN_PERIOD) && d.take_dirty());
            if due {
                d.take_dirty();
                write_status(&status_path, &d.status(unix_now()));
                last_status = Some(now);
            }

            let wait = d
                .next_due()
                .map_or(MAX_WAIT, |t| t.saturating_duration_since(Instant::now()))
                .min(MAX_WAIT);
            if let Ok(ev) = events.recv_timeout(wait) {
                reload |= is_config(ev);
            }
        }
        eprintln!("shutting down");
        d.shutdown()?;
        Ok(())
    })();

    write_status(
        &status_path,
        &Status {
            updated: unix_now(),
            hub: HubStatus { path: port, connected: false },
            dials: Vec::new(),
        },
    );
    result
}
