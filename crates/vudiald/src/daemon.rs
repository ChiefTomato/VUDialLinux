//! Dial scheduling and hub traffic. All requests go through one [`Hub`].
//!
//! [`Session`] drives the dials over one open hub connection. A hub I/O
//! error, or [`MAX_TIMEOUTS`] consecutive timeouts, ends the session;
//! single timeouts and error statuses are recorded on the dial and retried
//! on its next interval. [`Daemon`] owns the session, reconnects every
//! [`RECONNECT_INTERVAL`] and re-applies the config on a fresh session.
//!
//! The daemon never provisions dials.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use vudial_core::config::{Color, DialConfig};
use vudial_core::source::{self, Sampler};
use vudial_core::status::{DialStatus, HubStatus, ProvisionState, ProvisionStatus};
use vudial_core::{Config, Status, face};
use vudial_hw::hub::PROVISION_SETTLE;
use vudial_hw::{EasingConfig, Error as HwError, Hub, Rgbw, Transport, eink};

use crate::faces::{self, FaceCache};

/// Shared between sessions: survives reconnects.
pub type Faces = Rc<RefCell<FaceCache>>;

/// Needle and backlight are resent this often even when unchanged: the hub
/// acknowledges set commands without confirming the dial executed them
/// (seen lost right after an e-ink refresh, 2026-11-05).
pub const RESEND_INTERVAL: Duration = Duration::from_secs(30);
/// Consecutive request timeouts that end a session.
pub const MAX_TIMEOUTS: u32 = 3;
/// Attempts per park command at shutdown. One 0x13 at shutdown got no
/// reply and left a backlight on (2026-11-06).
pub const PARK_ATTEMPTS: u32 = 3;
/// Pause between connection attempts.
pub const RECONNECT_INTERVAL: Duration = Duration::from_secs(2);
/// Interval of the device-map check that detects a silent hub or a changed
/// bus while no dial traffic is due.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(5);

/// Provisioning rounds per request; one dial is added per round. Arbitrary:
/// the real chain limit is unverified.
pub const MAX_PROVISION_ROUNDS: usize = 100;

/// Bus time per dial and interval when needle and backlight both change:
/// two set commands at ~16 ms each (2026-11-05/06 measurements).
pub const BUS_TIME_PER_DIAL: Duration = Duration::from_millis(32);

/// Fraction of bus time the dials need: sum of `BUS_TIME_PER_DIAL / interval`.
/// Above 1.0 the dials cannot all be updated on time.
pub fn bus_load(intervals: impl IntoIterator<Item = Duration>) -> f64 {
    intervals
        .into_iter()
        .map(|i| BUS_TIME_PER_DIAL.as_secs_f64() / i.as_secs_f64().max(f64::EPSILON))
        .sum()
}

/// Warning for a bus load above 1.0, or `None`.
pub fn bus_load_warning(dials: usize, load: f64) -> Option<String> {
    (load > 1.0).then(|| {
        format!(
            "bus budget exceeded: {dials} dials need {:.0}% of bus time \
             (~{} ms per dial per interval); updates will lag, raise interval_ms",
            load * 100.0,
            BUS_TIME_PER_DIAL.as_millis()
        )
    })
}

/// Line to log after a config apply, given the warning logged last time
/// (`last`, updated here) and the current one: the warning when it is new
/// or changed, one "OK again" line when the load drops back within budget,
/// else nothing.
pub fn budget_message(last: &mut Option<String>, warning: Option<String>, load: f64) -> Option<String> {
    let out = match (&*last, &warning) {
        (prev, Some(w)) if prev.as_ref() != Some(w) => Some(w.clone()),
        (Some(_), None) => Some(format!("bus budget OK again ({:.0}% of bus time)", load * 100.0)),
        _ => None,
    };
    *last = warning;
    out
}

/// Error for dials that were on the bus before provisioning and are gone
/// after it. With 2 new dials attached, one request gave them addresses of
/// existing dials, which then dropped off the bus (2026-11-06).
pub fn collision_error(lost: &[String]) -> String {
    format!(
        "address collision suspected: {} no longer on the bus after provisioning; \
         disconnect the new dials, provision with only the previous chain, \
         then add one dial at a time",
        lost.join(", ")
    )
}

/// A hub error that ends the session: the port is unusable.
#[derive(Debug)]
pub struct Fatal(pub HwError);

impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "hub: {}", self.0)
    }
}

impl std::error::Error for Fatal {}

pub type Result<T> = std::result::Result<T, Fatal>;

/// Split a hub result into fatal and per-dial errors. I/O errors are
/// fatal; timeouts become fatal after [`MAX_TIMEOUTS`] in a row (counted in
/// `timeouts`, reset by any reply).
fn split<V>(r: vudial_hw::Result<V>, timeouts: &mut u32) -> Result<std::result::Result<V, String>> {
    match r {
        Err(e @ HwError::Io(_)) => Err(Fatal(e)),
        Err(HwError::Timeout) => {
            *timeouts += 1;
            if *timeouts >= MAX_TIMEOUTS {
                return Err(Fatal(HwError::Timeout));
            }
            Ok(Err(HwError::Timeout.to_string()))
        }
        Err(e) => {
            *timeouts = 0;
            Ok(Err(e.to_string()))
        }
        Ok(v) => {
            *timeouts = 0;
            Ok(Ok(v))
        }
    }
}

fn rgbw(c: Color) -> Rgbw {
    Rgbw::new(c.r, c.g, c.b, c.w)
}

/// Backlight for `value`: the base backlight with the colour zones applied.
pub fn backlight_for(cfg: &DialConfig, value: f64) -> Rgbw {
    rgbw(vudial_core::color::color_at(cfg.backlight, &cfg.zones, value))
}

/// A configured dial that is online.
struct Dial {
    index: u8,
    cfg: DialConfig,
    interval: Duration,
    sampler: Option<Box<dyn Sampler>>,
    next_due: Instant,
    /// Last values the hub accepted; writes are skipped while unchanged.
    percent: Option<u8>,
    color: Option<Rgbw>,
    /// Last sampled source value, for the status.
    value: Option<f64>,
    /// When needle and backlight are next sent even if unchanged.
    resend_at: Instant,
    error: String,
}

/// One open hub connection.
pub struct Session<T: Transport> {
    hub: Hub<T>,
    hub_path: String,
    config: Config,
    /// Online dials as (bus index, UID), in bus order.
    bus: Vec<(u8, String)>,
    /// Configured online dials by UID.
    dials: BTreeMap<String, Dial>,
    dirty: bool,
    timeouts: u32,
    next_probe: Instant,
    provision_settle: Duration,
    faces: Faces,
    /// Bus-budget warning logged last; logged again only when it changes.
    budget_warning: Option<String>,
}

impl<T: Transport> Session<T> {
    /// Discover the dials on the bus and apply `config`.
    pub fn start(hub: Hub<T>, hub_path: String, config: Config, faces: Faces, now: Instant) -> Result<Self> {
        let mut d = Session {
            hub,
            hub_path,
            config: Config::default(),
            bus: Vec::new(),
            dials: BTreeMap::new(),
            dirty: true,
            timeouts: 0,
            next_probe: now + PROBE_INTERVAL,
            provision_settle: PROVISION_SETTLE,
            faces,
            budget_warning: None,
        };
        d.discover()?;
        d.apply_config(config, now)?;
        Ok(d)
    }

    fn discover(&mut self) -> Result<()> {
        // The first command after opening the port has timed out
        // intermittently on hardware; retry it once.
        if let Err(HwError::Timeout) = self.hub.rescan_bus() {
            eprintln!("rescan timed out, retrying");
            self.hub.rescan_bus().map_err(Fatal)?;
        }
        let online = self.hub.online_dials().map_err(Fatal)?;
        self.bus.clear();
        for index in online {
            let uid = self.hub.device_uid(index).map_err(Fatal)?;
            eprintln!("dial {index}: {uid}");
            self.bus.push((index, uid));
        }
        self.dirty = true;
        Ok(())
    }

    /// Replace the running config. Unchanged dials keep their state;
    /// changed dials are reinitialised; dials removed from the config are
    /// set to zero with the backlight off.
    pub fn apply_config(&mut self, config: Config, now: Instant) -> Result<()> {
        let min = config.daemon.min_interval_ms;
        let mut old = std::mem::take(&mut self.dials);
        for (index, uid) in self.bus.clone() {
            let prev = old.remove(&uid);
            let Some(cfg) = config.dials.get(&uid) else {
                if prev.is_some() {
                    eprintln!("dial {index} ({uid}): removed from config");
                    self.park(index)?;
                }
                continue;
            };
            // A dial that moved to another bus index is treated as new.
            let prev = prev.filter(|p| p.index == index);
            if let Some(p) = prev.as_ref()
                && p.cfg == *cfg
                && self.config.daemon.min_interval_ms == min
            {
                self.dials.insert(uid, prev.unwrap());
                continue;
            }
            let dial = self.init_dial(index, &uid, cfg, prev, min, now)?;
            self.dials.insert(uid, dial);
        }
        for uid in config.dials.keys() {
            if !self.bus.iter().any(|(_, u)| u == uid) {
                eprintln!("dial {uid}: configured but not on the bus");
            }
        }
        let load = bus_load(self.dials.values().map(|d| d.interval));
        let warning = bus_load_warning(self.dials.len(), load);
        if let Some(line) = budget_message(&mut self.budget_warning, warning, load) {
            eprintln!("{line}");
        }
        self.config = config;
        self.dirty = true;
        Ok(())
    }

    fn init_dial(
        &mut self,
        index: u8,
        uid: &str,
        cfg: &DialConfig,
        prev: Option<Dial>,
        min_interval_ms: u64,
        now: Instant,
    ) -> Result<Dial> {
        eprintln!("dial {index} ({uid}): applying config");
        let prev_cfg = prev.as_ref().map(|p| &p.cfg);
        let mut errors = Vec::new();

        if let Some(e) = cfg.easing
            && prev_cfg.and_then(|p| p.easing) != Some(e)
        {
            let c = EasingConfig {
                dial_step: e.dial_step,
                dial_period: e.dial_period,
                backlight_step: e.backlight_step,
                backlight_period: e.backlight_period,
            };
            let r = self.hub.set_easing_config(index, c);
            if let Err(e) = split(r, &mut self.timeouts)? {
                errors.push(format!("easing: {e}"));
            }
        }
        if let Some(c) = cfg.calibration
            && prev_cfg.and_then(|p| p.calibration) != Some(c)
        {
            let r = self.hub.calibrate_max(index, c.max);
            let r = r.and_then(|()| self.hub.calibrate_half(index, c.half));
            if let Err(e) = split(r, &mut self.timeouts)? {
                errors.push(format!("calibration: {e}"));
            }
        }
        let face_changed = prev_cfg.is_none_or(|p| p.face != cfg.face || p.range != cfg.range);
        if let Some(f) = &cfg.face
            && face_changed
        {
            match face::render(f, &cfg.range) {
                Err(e) => errors.push(format!("face: {e}")),
                Ok(img) => match eink::pack(&img) {
                    Err(e) => errors.push(format!("face: {e}")),
                    Ok(packed) => {
                        let h = faces::hash(&packed);
                        if self.faces.borrow().shows(uid, &h) {
                            eprintln!("dial {index} ({uid}): face unchanged, not redrawn");
                        } else {
                            let t0 = Instant::now();
                            let r = self.hub.upload_image(index, &packed);
                            match split(r, &mut self.timeouts)? {
                                Ok(()) => {
                                    eprintln!(
                                        "dial {index} ({uid}): face redrawn ({:.1} s)",
                                        t0.elapsed().as_secs_f64()
                                    );
                                    self.faces.borrow_mut().set(uid, h);
                                }
                                Err(e) => errors.push(format!("face: {e}")),
                            }
                        }
                    }
                },
            }
        }

        let (percent, color, sampler) = match prev {
            // Keep the sampler when the source is unchanged, so rate
            // sources (cpu, net) do not restart.
            Some(p) if p.cfg.source == cfg.source => (p.percent, p.color, p.sampler),
            Some(p) => (p.percent, p.color, None),
            None => (None, None, None),
        };
        let mut dial = Dial {
            index,
            cfg: cfg.clone(),
            interval: Duration::from_millis(cfg.interval_ms.max(min_interval_ms)),
            sampler,
            next_due: now,
            percent,
            color,
            value: None,
            resend_at: now + RESEND_INTERVAL,
            error: errors.join("; "),
        };
        if dial.sampler.is_none() {
            open_sampler(&mut dial);
        }
        for e in &errors {
            eprintln!("dial {index} ({uid}): {e}");
        }
        Ok(dial)
    }

    /// Needle to 0 and backlight off.
    fn park(&mut self, index: u8) -> Result<()> {
        let r = self.hub.set_percent(index, 0);
        if let Err(e) = split(r, &mut self.timeouts)? {
            eprintln!("dial {index}: zero needle: {e}");
        }
        let r = self.hub.set_backlight(index, Rgbw::OFF);
        if let Err(e) = split(r, &mut self.timeouts)? {
            eprintln!("dial {index}: backlight off: {e}");
        }
        Ok(())
    }

    /// Update every dial that is due at `now`, and check the bus every
    /// [`PROBE_INTERVAL`].
    pub fn tick(&mut self, now: Instant) -> Result<()> {
        if now >= self.next_probe {
            self.next_probe = now + PROBE_INTERVAL;
            self.probe(now)?;
        }
        let uids: Vec<String> = self
            .dials
            .iter()
            .filter(|(_, d)| d.next_due <= now)
            .map(|(u, _)| u.clone())
            .collect();
        for uid in uids {
            let mut dial = self.dials.remove(&uid).expect("listed above");
            let r = self.update(&mut dial, now);
            dial.next_due += dial.interval;
            if dial.next_due <= now {
                dial.next_due = now + dial.interval;
            }
            self.dials.insert(uid, dial);
            r?;
        }
        Ok(())
    }

    /// Register unprovisioned dials, then rediscover and re-apply the
    /// config. Returns the UIDs that were not on the bus before (added) and
    /// those that were but are gone (lost). Any hub error ends the session.
    pub fn provision(&mut self, now: Instant) -> Result<(Vec<String>, Vec<String>)> {
        let before: Vec<String> = self.bus.iter().map(|(_, u)| u.clone()).collect();
        self.hub
            .provision_all(self.provision_settle, MAX_PROVISION_ROUNDS)
            .map_err(Fatal)?;
        self.discover()?;
        self.apply_config(self.config.clone(), now)?;
        let after: Vec<String> = self.bus.iter().map(|(_, u)| u.clone()).collect();
        let added = after.iter().filter(|u| !before.contains(u)).cloned().collect();
        let lost = before.into_iter().filter(|u| !after.contains(u)).collect();
        Ok((added, lost))
    }

    /// Read the device map. Detects a hub that stopped answering while no
    /// dial traffic is due; if the online set differs from the known bus,
    /// rediscover and re-apply the config.
    fn probe(&mut self, now: Instant) -> Result<()> {
        let r = self.hub.online_dials();
        let Ok(online) = split(r, &mut self.timeouts)? else {
            return Ok(());
        };
        if online != self.bus.iter().map(|(i, _)| *i).collect::<Vec<_>>() {
            eprintln!("device map changed: {online:?}; rediscovering");
            self.discover()?;
            self.apply_config(self.config.clone(), now)?;
        }
        Ok(())
    }

    fn update(&mut self, dial: &mut Dial, now: Instant) -> Result<()> {
        let before = (dial.percent, dial.color, dial.value, dial.error.clone());
        let r = self.update_inner(dial, now);
        if before != (dial.percent, dial.color, dial.value, dial.error.clone()) {
            self.dirty = true;
        }
        r
    }

    fn update_inner(&mut self, dial: &mut Dial, now: Instant) -> Result<()> {
        if dial.sampler.is_none() && !open_sampler(dial) {
            return Ok(());
        }
        let sampler = dial.sampler.as_mut().expect("opened above");
        let value = match sampler.sample() {
            Ok(Some(v)) => {
                dial.value = Some(v);
                v
            }
            Ok(None) => return Ok(()),
            Err(e) => {
                dial.error = format!("source: {e}");
                return Ok(());
            }
        };
        let percent = match source::percent(value, &dial.cfg.range) {
            Ok(p) => p,
            Err(e) => {
                dial.error = format!("source: {e}");
                return Ok(());
            }
        };
        if now >= dial.resend_at {
            dial.resend_at = now + RESEND_INTERVAL;
            dial.percent = None;
            dial.color = None;
        }
        let mut errors = Vec::new();
        if dial.percent != Some(percent) {
            let r = self.hub.set_percent(dial.index, percent);
            match split(r, &mut self.timeouts)? {
                Ok(()) => dial.percent = Some(percent),
                Err(e) => errors.push(format!("needle: {e}")),
            }
        }
        let color = backlight_for(&dial.cfg, value);
        if dial.color != Some(color) {
            let r = self.hub.set_backlight(dial.index, color);
            match split(r, &mut self.timeouts)? {
                Ok(()) => dial.color = Some(color),
                Err(e) => errors.push(format!("backlight: {e}")),
            }
        }
        dial.error = errors.join("; ");
        Ok(())
    }

    /// Earliest time a dial or the probe is due.
    pub fn next_due(&self) -> Instant {
        self.dials.values().map(|d| d.next_due).fold(self.next_probe, Instant::min)
    }

    /// True once after the status changed.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn status(&self, updated: u64) -> Status {
        Status {
            updated,
            hub: HubStatus { path: self.hub_path.clone(), connected: true },
            dials: self
                .bus
                .iter()
                .map(|(index, uid)| {
                    let d = self.dials.get(uid);
                    DialStatus {
                        index: *index,
                        uid: uid.clone(),
                        name: d.map(|d| d.cfg.name.clone()).unwrap_or_default(),
                        percent: d.and_then(|d| d.percent).unwrap_or(0),
                        value: d.and_then(|d| d.value),
                        error: d.map(|d| d.error.clone()).unwrap_or_default(),
                    }
                })
                .collect(),
            provision: None,
        }
    }

    /// Park every online dial, retrying each command up to
    /// [`PARK_ATTEMPTS`] times. Errors other than I/O are logged. Stops
    /// early if a command times out on every attempt (hub not responding).
    pub fn shutdown(&mut self) -> Result<()> {
        for (index, _) in self.bus.clone() {
            if !self.park_retry(index)? {
                eprintln!("shutdown: hub not responding, remaining dials not parked");
                break;
            }
        }
        Ok(())
    }

    /// Park with retries. Returns false if a command timed out on every
    /// attempt.
    fn park_retry(&mut self, index: u8) -> Result<bool> {
        for what in ["zero needle", "backlight off"] {
            let mut last = None;
            let mut all_timeouts = true;
            for _ in 0..PARK_ATTEMPTS {
                let r = if what == "zero needle" {
                    self.hub.set_percent(index, 0)
                } else {
                    self.hub.set_backlight(index, Rgbw::OFF)
                };
                match r {
                    Ok(()) => {
                        last = None;
                        break;
                    }
                    Err(e @ HwError::Io(_)) => return Err(Fatal(e)),
                    Err(e) => {
                        all_timeouts &= matches!(e, HwError::Timeout);
                        last = Some(e);
                    }
                }
            }
            if let Some(e) = last {
                eprintln!("dial {index}: {what}: {e} ({PARK_ATTEMPTS} attempts)");
                if all_timeouts {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    #[cfg(test)]
    fn hub(&self) -> &Hub<T> {
        &self.hub
    }
}

/// Opens a hub for a `daemon.port` setting; returns the hub and its path.
pub type Connect<T> = Box<dyn FnMut(&str) -> vudial_hw::Result<(Hub<T>, String)>>;

/// Owns the current [`Session`], if any, and reconnects when it ends.
pub struct Daemon<T: Transport> {
    connect: Connect<T>,
    faces: Faces,
    config: Config,
    session: Option<Session<T>>,
    next_connect: Instant,
    /// Last connection error, logged only when it changes.
    connect_error: String,
    /// Path of the last connected hub, kept in the status while disconnected.
    path: String,
    dirty: bool,
    /// Latest provisioning request and its result.
    provision: Option<ProvisionStatus>,
}

impl<T: Transport> Daemon<T> {
    /// No connection is attempted until the first [`Daemon::tick`].
    pub fn new(config: Config, connect: Connect<T>, faces: FaceCache, now: Instant) -> Self {
        Daemon {
            connect,
            faces: Rc::new(RefCell::new(faces)),
            config,
            session: None,
            next_connect: now,
            connect_error: String::new(),
            path: String::new(),
            dirty: true,
            provision: None,
        }
    }

    #[cfg(test)]
    pub fn connected(&self) -> bool {
        self.session.is_some()
    }

    fn lose(&mut self, e: Fatal, now: Instant) {
        eprintln!("hub lost: {e}");
        self.session = None;
        self.next_connect = now + RECONNECT_INTERVAL;
        self.dirty = true;
    }

    fn try_connect(&mut self, now: Instant) {
        self.next_connect = now + RECONNECT_INTERVAL;
        let (hub, path) = match (self.connect)(&self.config.daemon.port) {
            Ok(c) => c,
            Err(e) => {
                let e = e.to_string();
                if e != self.connect_error {
                    eprintln!("hub not available, retrying every {}s: {e}", RECONNECT_INTERVAL.as_secs());
                    self.connect_error = e;
                }
                return;
            }
        };
        self.connect_error.clear();
        eprintln!("opened {path}");
        self.path = path.clone();
        self.dirty = true;
        match Session::start(hub, path, self.config.clone(), Rc::clone(&self.faces), now) {
            Ok(s) => self.session = Some(s),
            Err(e) => self.lose(e, now),
        }
    }

    /// Replace the config. A changed `daemon.port` reconnects.
    pub fn apply_config(&mut self, config: Config, now: Instant) {
        let port_changed = config.daemon.port != self.config.daemon.port;
        self.config = config;
        if port_changed && self.session.is_some() {
            eprintln!("daemon.port changed, reconnecting");
            self.shutdown();
            self.session = None;
            self.next_connect = now;
            self.dirty = true;
            return;
        }
        if let Some(s) = self.session.as_mut()
            && let Err(e) = s.apply_config(self.config.clone(), now)
        {
            self.lose(e, now);
        }
    }

    pub fn tick(&mut self, now: Instant) {
        if self.session.is_none() && now >= self.next_connect {
            self.try_connect(now);
        }
        if let Some(s) = self.session.as_mut()
            && let Err(e) = s.tick(now)
        {
            self.lose(e, now);
        }
    }

    /// When the next dial update, probe or connection attempt is due.
    pub fn next_due(&self) -> Instant {
        self.session.as_ref().map_or(self.next_connect, Session::next_due)
    }

    /// True once after the status changed.
    pub fn take_dirty(&mut self) -> bool {
        let s = self.session.as_mut().is_some_and(Session::take_dirty);
        std::mem::take(&mut self.dirty) | s
    }

    pub fn status(&self, updated: u64) -> Status {
        let mut status = match &self.session {
            Some(s) => s.status(updated),
            None => Status {
                updated,
                hub: HubStatus { path: self.path.clone(), connected: false },
                dials: Vec::new(),
                provision: None,
            },
        };
        status.provision = self.provision.clone();
        status
    }

    /// Accept provisioning request `id`: state `running`, or `failed` when
    /// no hub is connected. Write the status, then call
    /// [`Daemon::run_provision`], so readers see `running` during the run.
    pub fn start_provision(&mut self, id: u64) {
        let (state, error) = match self.session {
            Some(_) => (ProvisionState::Running, String::new()),
            None => (ProvisionState::Failed, "hub not connected".to_string()),
        };
        match error.as_str() {
            "" => eprintln!("provisioning request {id}: started"),
            e => eprintln!("provisioning request {id}: failed: {e}"),
        }
        self.provision = Some(ProvisionStatus { id, state, added: Vec::new(), error });
        self.dirty = true;
    }

    /// Run a request accepted by [`Daemon::start_provision`]. Blocks for
    /// about 2 s per new dial.
    pub fn run_provision(&mut self, now: Instant) {
        let Some(mut p) = self.provision.take() else { return };
        if p.state == ProvisionState::Running {
            let r = match self.session.as_mut() {
                Some(s) => s.provision(now),
                None => Err(Fatal(HwError::Io(std::io::ErrorKind::NotConnected.into()))),
            };
            match r {
                Ok((added, lost)) => {
                    eprintln!("provisioning request {}: added {added:?}", p.id);
                    p.added = added;
                    if lost.is_empty() {
                        p.state = ProvisionState::Done;
                    } else {
                        p.error = collision_error(&lost);
                        eprintln!("provisioning request {}: failed: {}", p.id, p.error);
                        p.state = ProvisionState::Failed;
                    }
                }
                Err(e) => {
                    eprintln!("provisioning request {}: failed: {e}", p.id);
                    p.state = ProvisionState::Failed;
                    p.error = e.to_string();
                    if self.session.is_some() {
                        self.lose(e, now);
                    }
                }
            }
            self.dirty = true;
        }
        self.provision = Some(p);
    }

    /// Park every online dial; hub errors are logged.
    pub fn shutdown(&mut self) {
        if let Some(s) = self.session.as_mut()
            && let Err(e) = s.shutdown()
        {
            eprintln!("shutdown: {e}");
        }
    }
}

/// Open the dial's sampler; on failure record the error and return false.
fn open_sampler(dial: &mut Dial) -> bool {
    match source::open(&dial.cfg.source) {
        Ok(s) => {
            dial.sampler = Some(s);
            true
        }
        Err(e) => {
            dial.error = format!("source: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use vudial_core::config::{Range, Zone};
    use vudial_core::config::Source;
    use vudial_hw::mock::MockTransport;
    use vudial_hw::{Command, DataType, Frame, Status as HwStatus};

    fn frame(cmd: Command, dt: DataType, data: &[u8]) -> String {
        let f = Frame::new(cmd, dt, data.to_vec()).encode().unwrap();
        String::from_utf8(f).unwrap().trim_end().to_string()
    }

    fn needle(i: u8, p: u8) -> String {
        frame(Command::SetDialPercSingle, DataType::KeyValue, &[i, p])
    }

    fn light(i: u8, r: u8) -> String {
        frame(Command::SetRgbBacklight, DataType::MultipleValue, &[i, r, 0, 0, 0])
    }

    const UID0: &str = "AA";
    const UID1: &str = "BB";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir()
                .join(format!("vudiald-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Mock answering discovery of two dials (indices 0 and 1).
    fn discovery() -> MockTransport {
        let mut m = MockTransport::new();
        m.reply_status(HwStatus::Ok); // rescan
        m.reply_line(b"<070300020101\r\n").end_reply(); // map: 0, 1 online
        m.reply_line(b"<0B020001AA\r\n").end_reply();
        m.reply_line(b"<0B020001BB\r\n").end_reply();
        m
    }

    fn ok(m: &mut MockTransport, n: usize) {
        for _ in 0..n {
            m.reply_status(HwStatus::Ok);
        }
    }

    fn file_dial(path: &Path) -> DialConfig {
        let mut c = DialConfig::new(Source::File { path: path.to_path_buf() });
        c.interval_ms = 1000;
        c
    }

    fn config(dials: &[(&str, DialConfig)]) -> Config {
        let mut c = Config::default();
        for (uid, d) in dials {
            c.dials.insert(uid.to_string(), d.clone());
        }
        c
    }

    fn start(m: MockTransport, c: Config, now: Instant) -> Session<MockTransport> {
        Session::start(mock_hub(m), "/dev/null".into(), c, mem_faces(), now).unwrap()
    }

    /// Requests written after discovery (4 requests).
    fn mem_faces() -> Faces {
        Rc::new(RefCell::new(FaceCache::in_memory()))
    }

    fn mock_hub(m: MockTransport) -> Hub<MockTransport> {
        Hub::new(m)
            .with_request_gap(Duration::ZERO)
            .with_timeout(Duration::from_millis(10))
    }

    fn sent(d: &Session<MockTransport>) -> Vec<String> {
        d.hub().transport().written()[4..]
            .iter()
            .map(|w| String::from_utf8_lossy(w).trim_end().to_string())
            .collect()
    }

    #[test]
    fn budget_message_only_on_change() {
        let mut last = None;
        let w = |s: &str| Some(s.to_string());
        assert_eq!(budget_message(&mut last, None, 0.4), None, "never over: silent");
        assert_eq!(budget_message(&mut last, w("over A"), 1.3), w("over A"));
        assert_eq!(budget_message(&mut last, w("over A"), 1.3), None, "same warning: once");
        assert_eq!(budget_message(&mut last, w("over B"), 1.5), w("over B"), "changed: again");
        assert_eq!(budget_message(&mut last, None, 0.38), w("bus budget OK again (38% of bus time)"));
        assert_eq!(budget_message(&mut last, None, 0.38), None, "OK line once");
    }

    #[test]
    fn bus_load_sums_dials() {
        let ms = Duration::from_millis;
        assert_eq!(bus_load([]), 0.0);
        assert!((bus_load([ms(320)]) - 0.1).abs() < 1e-9);
        // 6 dials at 192 ms: exactly the budget, no warning.
        let load = bus_load([ms(192); 6]);
        assert!((load - 1.0).abs() < 1e-9);
        assert_eq!(bus_load_warning(6, load), None);
        // Mixed: 4 at 100 ms (1.28) is over budget.
        let load = bus_load([ms(100), ms(100), ms(100), ms(100), ms(1000)]);
        let w = bus_load_warning(5, load).unwrap();
        assert!(w.starts_with("bus budget exceeded: 5 dials need 131% of bus time"), "{w}");
    }

    #[test]
    fn backlight_zone_selection() {
        let mut c = DialConfig::new(Source::Cpu {});
        c.backlight = Color { r: 1, g: 0, b: 0, w: 0 };
        c.zones = vec![
            Zone { above: Some(60.0), below: None, color: Color { r: 0, g: 2, b: 0, w: 0 }, fade: 0.0 },
            Zone { above: Some(80.0), below: None, color: Color { r: 0, g: 0, b: 200, w: 0 }, fade: 10.0 },
        ];
        assert_eq!(backlight_for(&c, 10.0), Rgbw::new(1, 0, 0, 0));
        assert_eq!(backlight_for(&c, 60.0), Rgbw::new(1, 0, 0, 0));
        assert_eq!(backlight_for(&c, 60.5), Rgbw::new(0, 2, 0, 0));
        assert_eq!(backlight_for(&c, 85.0), Rgbw::new(0, 1, 100, 0));
        assert_eq!(backlight_for(&c, 99.0), Rgbw::new(0, 0, 200, 0));
    }

    #[test]
    fn writes_only_on_change() {
        let t = TempDir::new("change");
        let f = t.0.join("v");
        std::fs::write(&f, "50\n").unwrap();
        let mut m = discovery();
        ok(&mut m, 4);
        let now = Instant::now();
        let mut d = start(m, config(&[(UID0, file_dial(&f))]), now);

        d.tick(now).unwrap();
        // Same value at the next interval: nothing sent.
        d.tick(now + Duration::from_secs(1)).unwrap();
        std::fs::write(&f, "75\n").unwrap();
        d.tick(now + Duration::from_secs(2)).unwrap();
        assert_eq!(sent(&d), [needle(0, 50), light(0, 0), needle(0, 75)]);
        let s = d.status(0);
        assert_eq!(s.dials.len(), 2);
        assert_eq!((s.dials[0].uid.as_str(), s.dials[0].percent), (UID0, 75));
        assert_eq!(s.dials[0].value, Some(75.0));
        assert_eq!(s.dials[1].value, None);
        assert_eq!((s.dials[1].uid.as_str(), s.dials[1].percent), (UID1, 0));
    }

    #[test]
    fn not_due_before_interval() {
        let t = TempDir::new("due");
        let f = t.0.join("v");
        std::fs::write(&f, "10").unwrap();
        let mut m = discovery();
        ok(&mut m, 2);
        let now = Instant::now();
        let mut d = start(m, config(&[(UID0, file_dial(&f))]), now);
        d.tick(now).unwrap();
        std::fs::write(&f, "20").unwrap();
        d.tick(now + Duration::from_millis(999)).unwrap();
        assert_eq!(sent(&d).len(), 2);
        assert_eq!(d.next_due(), now + Duration::from_secs(1));
    }

    #[test]
    fn failed_write_is_retried_and_reported() {
        let t = TempDir::new("retry");
        let f = t.0.join("v");
        std::fs::write(&f, "10").unwrap();
        let mut m = discovery();
        m.reply_timeout(); // needle
        m.reply_status(HwStatus::Ok); // backlight
        m.reply_status(HwStatus::Ok); // needle retry
        let now = Instant::now();
        let mut d = start(m, config(&[(UID0, file_dial(&f))]), now);
        d.tick(now).unwrap();
        assert!(d.take_dirty());
        assert!(d.status(0).dials[0].error.starts_with("needle:"));
        d.tick(now + Duration::from_secs(1)).unwrap();
        assert_eq!(sent(&d).len(), 3);
        assert_eq!(d.status(0).dials[0].error, "");
        assert_eq!(d.status(0).dials[0].percent, 10);
    }

    #[test]
    fn source_error_is_reported() {
        let mut c = DialConfig::new(Source::File { path: "/nonexistent/vudial".into() });
        c.range = Range { min: 0.0, max: 100.0 };
        let now = Instant::now();
        let mut d = start(discovery(), config(&[(UID0, c)]), now);
        d.tick(now).unwrap();
        assert!(d.status(0).dials[0].error.starts_with("source:"));
        assert!(sent(&d).is_empty());
    }

    #[test]
    fn reload_keeps_unchanged_and_parks_removed() {
        let t = TempDir::new("reload");
        let f = t.0.join("v");
        std::fs::write(&f, "30").unwrap();
        let mut m = discovery();
        ok(&mut m, 4 + 2);
        let now = Instant::now();
        let c = config(&[(UID0, file_dial(&f)), (UID1, file_dial(&f))]);
        let mut d = start(m, c.clone(), now);
        d.tick(now).unwrap();
        assert_eq!(sent(&d).len(), 4);

        // Same config: no traffic, schedule kept.
        d.apply_config(c, now).unwrap();
        d.tick(now).unwrap();
        assert_eq!(sent(&d).len(), 4);

        // Dial 1 removed: parked.
        d.apply_config(config(&[(UID0, file_dial(&f))]), now).unwrap();
        assert_eq!(&sent(&d)[4..], [needle(1, 0), light(1, 0)]);
        assert_eq!(d.status(0).dials[1].name, "");
    }

    #[test]
    fn changed_backlight_rewrites_color_only() {
        let t = TempDir::new("color");
        let f = t.0.join("v");
        std::fs::write(&f, "30").unwrap();
        let mut m = discovery();
        ok(&mut m, 3);
        let now = Instant::now();
        let mut d = start(m, config(&[(UID0, file_dial(&f))]), now);
        d.tick(now).unwrap();
        let mut c = file_dial(&f);
        c.backlight = Color { r: 9, g: 0, b: 0, w: 0 };
        d.apply_config(config(&[(UID0, c)]), now).unwrap();
        d.tick(now).unwrap();
        assert_eq!(&sent(&d)[2..], [light(0, 9)]);
    }

    #[test]
    fn io_error_is_fatal() {
        let mut n = 0;
        assert!(split::<()>(Err(HwError::Io(std::io::ErrorKind::BrokenPipe.into())), &mut n).is_err());
        assert!(matches!(split::<()>(Err(HwError::Timeout), &mut n), Ok(Err(_))));
        assert!(matches!(split::<()>(Err(HwError::Timeout), &mut n), Ok(Err(_))));
        assert!(matches!(split::<()>(Ok(()), &mut n), Ok(Ok(()))));
        assert_eq!(n, 0, "a reply resets the count");
        for _ in 1..MAX_TIMEOUTS {
            assert!(split::<()>(Err(HwError::Timeout), &mut n).is_ok());
        }
        assert!(split::<()>(Err(HwError::Timeout), &mut n).is_err());
    }

    #[test]
    fn shutdown_parks_all_online_dials() {
        let mut m = discovery();
        ok(&mut m, 4);
        let now = Instant::now();
        let mut d = start(m, Config::default(), now);
        d.shutdown().unwrap();
        assert_eq!(sent(&d), [needle(0, 0), light(0, 0), needle(1, 0), light(1, 0)]);
    }

    #[test]
    fn shutdown_retries_lost_park_command() {
        let mut m = discovery();
        ok(&mut m, 1); // dial 0 needle
        m.reply_timeout(); // dial 0 backlight lost
        m.reply_status(HwStatus::Busy); // retry: error status
        ok(&mut m, 3); // retry ok, dial 1 needle + backlight
        let now = Instant::now();
        let mut d = start(m, Config::default(), now);
        d.shutdown().unwrap();
        assert_eq!(
            sent(&d),
            [needle(0, 0), light(0, 0), light(0, 0), light(0, 0), needle(1, 0), light(1, 0)]
        );
    }

    #[test]
    fn shutdown_stops_when_hub_silent() {
        let mut m = discovery();
        for _ in 0..PARK_ATTEMPTS {
            m.reply_timeout();
        }
        let now = Instant::now();
        let mut d = start(m, Config::default(), now);
        d.shutdown().unwrap();
        // Dial 0 needle tried PARK_ATTEMPTS times; dial 1 not tried.
        assert_eq!(sent(&d), vec![needle(0, 0); PARK_ATTEMPTS as usize]);
    }

    /// Connector handing out queued mocks; errors when the queue is empty.
    fn connector(mocks: Vec<MockTransport>) -> (Connect<MockTransport>, std::rc::Rc<std::cell::Cell<u32>>) {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let c = std::rc::Rc::clone(&calls);
        let mut mocks = std::collections::VecDeque::from(mocks);
        let f = move |_: &str| {
            c.set(c.get() + 1);
            match mocks.pop_front() {
                Some(m) => Ok((mock_hub(m), "/dev/mock".to_string())),
                None => Err(HwError::Io(std::io::ErrorKind::NotFound.into())),
            }
        };
        (Box::new(f), calls)
    }

    #[test]
    fn retries_connection_every_interval() {
        let (connect, calls) = connector(vec![]);
        let now = Instant::now();
        let mut d = Daemon::new(Config::default(), connect, FaceCache::in_memory(), now);
        d.tick(now);
        assert_eq!(calls.get(), 1);
        assert!(!d.connected());
        assert_eq!(d.next_due(), now + RECONNECT_INTERVAL);
        d.tick(now + Duration::from_secs(1));
        assert_eq!(calls.get(), 1);
        d.tick(now + RECONNECT_INTERVAL);
        assert_eq!(calls.get(), 2);
        assert!(!d.status(0).hub.connected);
    }

    #[test]
    fn reconnects_after_repeated_timeouts() {
        let t = TempDir::new("reconnect");
        let f = t.0.join("v");
        std::fs::write(&f, "40").unwrap();
        // First hub: discovery, then no replies at all.
        let mut second = discovery();
        ok(&mut second, 2);
        let (connect, calls) = connector(vec![discovery(), second]);
        let now = Instant::now();
        let mut d = Daemon::new(config(&[(UID0, file_dial(&f))]), connect, FaceCache::in_memory(), now);

        d.tick(now); // connect; needle + backlight time out (2)
        assert!(d.connected());
        assert!(d.status(0).dials[0].error.contains("timed out"));
        let t1 = now + Duration::from_secs(1);
        d.tick(t1); // needle times out (3): session ends
        assert!(!d.connected());
        assert!(d.take_dirty());
        assert!(!d.status(0).hub.connected);
        assert_eq!(d.status(0).hub.path, "/dev/mock");

        d.tick(t1 + RECONNECT_INTERVAL); // reconnect, rediscover, write
        assert_eq!(calls.get(), 2);
        assert!(d.connected());
        let s = d.status(0);
        assert_eq!((s.dials[0].percent, s.dials[0].error.as_str()), (40, ""));
    }

    #[test]
    fn probe_rediscovers_changed_bus() {
        let mut m = discovery();
        m.reply_line(b"<07030003010101\r\n").end_reply(); // probe: 0, 1, 2 online
        m.reply_status(HwStatus::Ok); // rescan
        m.reply_line(b"<07030003010101\r\n").end_reply();
        m.reply_line(b"<0B020001AA\r\n").end_reply();
        m.reply_line(b"<0B020001BB\r\n").end_reply();
        m.reply_line(b"<0B020001CC\r\n").end_reply();
        let now = Instant::now();
        let mut d = start(m, Config::default(), now);
        assert_eq!(d.status(0).dials.len(), 2);
        d.tick(now + PROBE_INTERVAL).unwrap();
        let uids: Vec<_> = d.status(0).dials.into_iter().map(|d| d.uid).collect();
        assert_eq!(uids, ["AA", "BB", "CC"]);
    }

    #[test]
    fn probe_with_unchanged_bus_sends_only_map_request() {
        let mut m = discovery();
        m.reply_line(b"<070300020101\r\n").end_reply();
        let now = Instant::now();
        let mut d = start(m, Config::default(), now);
        d.tick(now + PROBE_INTERVAL).unwrap();
        assert_eq!(sent(&d).len(), 1);
        assert_eq!(d.next_due(), now + 2 * PROBE_INTERVAL);
    }

    #[test]
    fn provision_adds_new_dial_and_reports_it() {
        let mut m = discovery();
        m.reply_line(b"<070300020101\r\n").end_reply(); // before: [0, 1]
        ok(&mut m, 2); // provision, rescan
        m.reply_line(b"<07030003010101\r\n").end_reply(); // [0, 1, 2]
        ok(&mut m, 2);
        m.reply_line(b"<07030003010101\r\n").end_reply(); // unchanged: stop
        m.reply_status(HwStatus::Ok); // discover: rescan
        m.reply_line(b"<07030003010101\r\n").end_reply();
        m.reply_line(b"<0B020001AA\r\n").end_reply();
        m.reply_line(b"<0B020001BB\r\n").end_reply();
        m.reply_line(b"<0B020001CC\r\n").end_reply();
        let (connect, _) = connector(vec![m]);
        let now = Instant::now();
        let mut d = Daemon::new(Config::default(), connect, FaceCache::in_memory(), now);
        d.tick(now);
        d.session.as_mut().unwrap().provision_settle = Duration::ZERO;

        d.start_provision(9);
        let p = d.status(0).provision.unwrap();
        assert_eq!((p.id, p.state), (9, ProvisionState::Running));
        d.run_provision(now);
        let s = d.status(0);
        let p = s.provision.unwrap();
        assert_eq!((p.id, p.state, p.added), (9, ProvisionState::Done, vec!["CC".to_string()]));
        assert_eq!(s.dials.len(), 3);
        assert!(d.connected());
    }

    #[test]
    fn provision_reports_lost_dial_as_collision() {
        let mut m = discovery(); // AA, BB on 0, 1
        m.reply_line(b"<070300020101\r\n").end_reply(); // before: [0, 1]
        ok(&mut m, 2); // provision, rescan
        m.reply_line(b"<070300020101\r\n").end_reply(); // no growth: stop
        m.reply_status(HwStatus::Ok); // discover: rescan
        m.reply_line(b"<070300020101\r\n").end_reply();
        m.reply_line(b"<0B020001AA\r\n").end_reply();
        m.reply_line(b"<0B020001CC\r\n").end_reply(); // slot 1 now answers as CC
        let (connect, _) = connector(vec![m]);
        let now = Instant::now();
        let mut d = Daemon::new(Config::default(), connect, FaceCache::in_memory(), now);
        d.tick(now);
        d.session.as_mut().unwrap().provision_settle = Duration::ZERO;

        d.start_provision(5);
        d.run_provision(now);
        let p = d.status(0).provision.unwrap();
        assert_eq!((p.state, p.added), (ProvisionState::Failed, vec!["CC".to_string()]));
        assert!(p.error.starts_with("address collision suspected: BB "), "{}", p.error);
        assert!(d.connected());
    }

    #[test]
    fn provision_without_hub_fails() {
        let (connect, _) = connector(vec![]);
        let now = Instant::now();
        let mut d = Daemon::new(Config::default(), connect, FaceCache::in_memory(), now);
        d.tick(now);
        d.start_provision(3);
        d.run_provision(now);
        let p = d.status(0).provision.unwrap();
        assert_eq!((p.state, p.error.as_str()), (ProvisionState::Failed, "hub not connected"));
    }

    #[test]
    fn provision_hub_error_fails_and_ends_session() {
        // Discovery, then no replies: the device-map read times out.
        let (connect, _) = connector(vec![discovery()]);
        let now = Instant::now();
        let mut d = Daemon::new(Config::default(), connect, FaceCache::in_memory(), now);
        d.tick(now);
        d.session.as_mut().unwrap().provision_settle = Duration::ZERO;
        d.start_provision(4);
        d.run_provision(now);
        let p = d.status(0).provision.unwrap();
        assert_eq!(p.state, ProvisionState::Failed);
        assert!(p.error.contains("timed out"));
        assert!(!d.connected());
    }

    #[test]
    fn resends_unchanged_values_after_interval() {
        let t = TempDir::new("resend");
        let f = t.0.join("v");
        std::fs::write(&f, "30").unwrap();
        let mut m = discovery();
        ok(&mut m, 2);
        m.reply_line(b"<070300020101\r\n").end_reply(); // bus probe, due too
        ok(&mut m, 2);
        let now = Instant::now();
        let mut d = start(m, config(&[(UID0, file_dial(&f))]), now);
        d.tick(now).unwrap();
        d.tick(now + Duration::from_secs(1)).unwrap();
        assert_eq!(sent(&d).len(), 2, "unchanged: nothing sent");
        d.tick(now + RESEND_INTERVAL).unwrap();
        let s = sent(&d);
        assert_eq!(s[3..], [needle(0, 30), light(0, 0)]);
        assert_eq!(d.status(0).dials[0].error, "");
    }

    #[test]
    fn unchanged_face_is_not_redrawn() {
        let mut c = DialConfig::new(Source::Cpu {});
        c.face = Some(vudial_core::config::Face::Generated { label: "CPU".into(), unit: "%".into() });
        let img = face::render(c.face.as_ref().unwrap(), &c.range).unwrap();
        let h = faces::hash(&eink::pack(&img).unwrap());
        let faces = mem_faces();
        faces.borrow_mut().set(UID0, h.clone());
        let now = Instant::now();
        let s = Session::start(mock_hub(discovery()), "/dev/null".into(), config(&[(UID0, c.clone())]), Rc::clone(&faces), now)
            .unwrap();
        assert!(sent(&s).is_empty(), "no upload");

        // A different face is drawn and recorded.
        let mut m = discovery();
        ok(&mut m, 7); // clear, goto, 4 chunks, show
        c.face = Some(vudial_core::config::Face::Generated { label: "LOAD".into(), unit: "%".into() });
        let hub = mock_hub(m).with_chunk_delay(Duration::ZERO).with_eink_settle(Duration::ZERO);
        let s = Session::start(hub, "/dev/null".into(), config(&[(UID0, c)]), Rc::clone(&faces), now).unwrap();
        assert_eq!(sent(&s).len(), 7);
        assert!(!faces.borrow().shows(UID0, &h));
    }
}
