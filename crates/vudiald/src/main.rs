//! vudiald: owns the hub's serial port and drives the dials from the config.
//!
//! No network or IPC listener. Input: the config file (watched, and
//! re-read on SIGHUP) and the provisioning request file in the runtime dir.
//! Output: the status file. Waits for the hub if it is absent and
//! reconnects when it is lost. SIGTERM/SIGINT park all dials (needle 0,
//! backlight off) and exit.
//!
//! Usage: vudiald [--config PATH] [--provision]
//!
//! `--provision` registers unprovisioned dials once and exits; it needs the
//! port, so it fails while the daemon is running.

mod daemon;
mod faces;

use std::io;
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
use vudial_core::status::ProvisionRequest;
use vudial_core::{Config, Status, fs};
use vudial_hw::{Error as HwError, Hub, SerialTransport};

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

struct Args {
    config: Option<PathBuf>,
    provision: bool,
}

fn parse_args() -> Result<Args, BoxError> {
    let mut args = std::env::args().skip(1);
    let mut out = Args { config: None, provision: false };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => out.config = Some(PathBuf::from(args.next().ok_or("--config needs a path")?)),
            "--provision" => out.provision = true,
            "-h" | "--help" => {
                println!("usage: vudiald [--config PATH] [--provision]");
                std::process::exit(0);
            }
            _ => return Err(format!("unknown argument: {a}").into()),
        }
    }
    Ok(out)
}

/// Open the hub for a `daemon.port` setting.
fn open_hub(setting: &str) -> vudial_hw::Result<(Hub<SerialTransport>, String)> {
    let path = if setting == PORT_AUTO {
        SerialTransport::find()?.into_iter().next().ok_or_else(|| {
            HwError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "no hub with VID 0403 / PID 6015 attached",
            ))
        })?
    } else {
        setting.to_string()
    };
    Ok((Hub::new(SerialTransport::open(&path)?), path))
}

/// `--provision`: register unprovisioned dials once and print them.
fn provision_once(config: &Config) -> Result<(), BoxError> {
    let (mut hub, path) = open_hub(&config.daemon.port)
        .map_err(|e| format!("{e} (is vudiald running? it holds the port exclusively)"))?;
    println!("opened {path}");
    hub.rescan_bus()?;
    let mut before = Vec::new();
    for i in hub.online_dials()? {
        before.push(hub.device_uid(i)?);
    }
    println!("online before: {}", before.len());
    let online = hub.provision_all(
        vudial_hw::hub::PROVISION_SETTLE,
        daemon::MAX_PROVISION_ROUNDS,
    )?;
    let mut added = 0;
    let mut after = Vec::new();
    for i in online {
        let uid = hub.device_uid(i)?;
        let new = !before.contains(&uid);
        added += usize::from(new);
        println!("dial {i}: {uid}{}", if new { " (new)" } else { "" });
        after.push(uid);
    }
    println!("added: {added}");
    let lost: Vec<String> = before.into_iter().filter(|u| !after.contains(u)).collect();
    if !lost.is_empty() {
        return Err(daemon::collision_error(&lost).into());
    }
    Ok(())
}

/// Read and delete the request file. A malformed request is deleted and
/// logged.
fn take_request(path: &Path) -> Option<u64> {
    let r = ProvisionRequest::load(path);
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        eprintln!("{}: {e}", path.display());
    }
    match r {
        Ok(req) => Some(req.id),
        Err(vudial_core::Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            eprintln!("{}: ignored malformed request: {e}", path.display());
            None
        }
    }
}

/// Whether `ev` changed the file at `path`. Access events are ignored:
/// reading a file (also our own reads) raises them.
fn changes(ev: &notify::Event, path: &Path) -> bool {
    !matches!(ev.kind, notify::EventKind::Access(_)) && ev.paths.iter().any(|p| p == path)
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
    let args = parse_args()?;
    let config_path = match args.config {
        Some(p) => std::path::absolute(p)?,
        None => fs::config_path()?,
    };
    let config = load_config(&config_path)?;
    if args.provision {
        return provision_once(&config);
    }
    let status_path = fs::status_path()?;
    let request_path = fs::provision_request_path()?;
    let runtime_dir = status_path.parent().ok_or("status path has no directory")?;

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
    let (tx, events) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(config_dir, RecursiveMode::NonRecursive)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(runtime_dir)?;
    watcher.watch(runtime_dir, RecursiveMode::NonRecursive)?;
    // Never provision without a request made while the daemon runs.
    if take_request(&request_path).is_some() {
        eprintln!("{}: request from before startup deleted, not run", request_path.display());
    }

    let faces = match fs::faces_path() {
        Ok(p) => faces::FaceCache::load(p),
        Err(e) => {
            eprintln!("face cache disabled: {e}");
            faces::FaceCache::in_memory()
        }
    };
    let mut d = Daemon::new(config, Box::new(open_hub), faces, Instant::now());

    // Which watched files changed: (config, provision request).
    let classify = |ev: notify::Result<notify::Event>| match ev {
        Ok(ev) => (changes(&ev, &config_path), changes(&ev, &request_path)),
        Err(e) => {
            eprintln!("watch: {e}");
            (false, false)
        }
    };
    let mut last_status: Option<Instant> = None;
    let (mut reload, mut request) = (false, false);
    while !term.load(Ordering::SeqCst) {
        while let Ok(ev) = events.try_recv() {
            let (c, r) = classify(ev);
            (reload, request) = (reload | c, request | r);
        }
        if std::mem::take(&mut reload) | hup.swap(false, Ordering::SeqCst) {
            match load_config(&config_path) {
                Ok(c) => {
                    eprintln!("config reloaded");
                    d.apply_config(c, Instant::now());
                }
                Err(e) => eprintln!("config not reloaded, keeping previous: {e}"),
            }
        }
        if std::mem::take(&mut request)
            && let Some(id) = take_request(&request_path)
        {
            d.start_provision(id);
            write_status(&status_path, &d.status(unix_now()));
            d.run_provision(Instant::now());
        }

        let now = Instant::now();
        d.tick(now);

        let since = last_status.map(|t| now.duration_since(t));
        let due = since.is_none_or(|s| s >= STATUS_HEARTBEAT)
            || (since.is_some_and(|s| s >= STATUS_MIN_PERIOD) && d.take_dirty());
        if due {
            d.take_dirty();
            write_status(&status_path, &d.status(unix_now()));
            last_status = Some(now);
        }

        let wait = d.next_due().saturating_duration_since(Instant::now()).min(MAX_WAIT);
        if let Ok(ev) = events.recv_timeout(wait) {
            let (c, r) = classify(ev);
            (reload, request) = (reload | c, request | r);
        }
    }
    eprintln!("shutting down");
    d.shutdown();
    let mut status = d.status(unix_now());
    status.hub.connected = false;
    status.dials.clear();
    write_status(&status_path, &status);
    Ok(())
}
