//! TUI state and key handling, independent of the terminal.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vudial_core::bus::{BUS_TIME_PER_DIAL, bus_load};
use vudial_core::color::{color_at, top_zone};
use vudial_core::config::{Color, DEFAULT_INTERVAL_MS, DialConfig, Range, Source, Zone};
use vudial_core::face::format_value;
use vudial_core::source::{self, Sampler};
use vudial_core::status::{ProvisionRequest, ProvisionState};
use vudial_core::{Config, Status};

use crate::form::{self, Form, Suggestions};

/// Status older than this is shown as stale (the daemon rewrites it at
/// least every 5 s).
pub const STALE_AFTER_S: u64 = 15;

pub struct Paths {
    pub config: PathBuf,
    pub status: PathBuf,
    pub request: PathBuf,
}

pub enum Mode {
    List,
    /// Dial editor; `zones` is set while the zone list is open.
    EditDial { uid: String, form: Form, zones: Option<ZoneEdit> },
    EditDaemon { form: Form },
    Confirm { action: Action, prompt: String },
}

/// Zone list inside the dial editor.
#[derive(Default)]
pub struct ZoneEdit {
    /// Index into the dial form's zones.
    pub selected: usize,
    /// Zone form open for `selected`.
    pub editing: Option<ZoneEditing>,
}

pub struct ZoneEditing {
    pub form: Form,
    /// Added with `a`: removed again when the edit is cancelled.
    pub new: bool,
}

/// Inputs of the colour preview in the dial editor.
pub struct ColorPreview {
    pub base: Color,
    pub zones: Vec<Zone>,
    pub range: Range,
    pub value: Option<f64>,
}

pub enum Action {
    Provision,
    Remove(String),
    /// Exchange the configs of two dials (by UID); a missing config moves.
    Swap(String, String),
}

/// One line of the dial list: online dials from the status, plus
/// configured dials that are not online.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub uid: String,
    pub index: Option<u8>,
    pub name: String,
    pub source: String,
    pub percent: Option<u8>,
    /// Raw source value with unit, e.g. "47.3 °C"; empty if unknown.
    pub value: String,
    pub error: String,
    /// Marked as the first dial of a swap.
    pub marked: bool,
}

/// Format a source value with its unit, using k/M/G suffixes.
pub fn with_unit(v: f64, unit: &str) -> String {
    let v = format_value(v);
    if unit.is_empty() { v } else { format!("{v} {unit}") }
}

/// Live reading of the source being edited, sampled by the TUI itself.
#[derive(Default)]
pub struct Preview {
    source: Option<Source>,
    sampler: Option<Box<dyn Sampler>>,
    pub value: Option<f64>,
    pub error: String,
}

pub struct App {
    pub paths: Paths,
    pub config: Config,
    pub status: Option<Status>,
    /// Why the status could not be read, if it could not.
    pub status_error: String,
    pub selected: usize,
    pub mode: Mode,
    /// Result of the last action, shown in the footer.
    pub message: String,
    pub quit: bool,
    /// Id of the provisioning request this TUI sent.
    pub provision_id: Option<u64>,
    pub suggestions: Suggestions,
    pub preview: Preview,
    /// UID marked with `w` as the first dial of a swap.
    pub swap_mark: Option<String>,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Load the config; a missing file is an empty config.
fn load_config(path: &std::path::Path) -> Result<Config, vudial_core::Error> {
    match Config::load(path) {
        Err(vudial_core::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        r => r,
    }
}

impl App {
    pub fn new(paths: Paths, suggestions: Suggestions) -> Self {
        let mut app = App {
            paths,
            config: Config::default(),
            status: None,
            status_error: String::new(),
            selected: 0,
            mode: Mode::List,
            message: String::new(),
            quit: false,
            provision_id: None,
            suggestions,
            preview: Preview::default(),
            swap_mark: None,
        };
        app.reload_config();
        app.refresh_status();
        app
    }

    pub fn reload_config(&mut self) {
        match load_config(&self.paths.config) {
            Ok(c) => {
                self.config = c;
                self.message = format!("config loaded from {}", self.paths.config.display());
            }
            Err(e) => self.message = format!("config not loaded: {e}"),
        }
    }

    pub fn refresh_status(&mut self) {
        match Status::load(&self.paths.status) {
            Ok(s) => {
                self.status = Some(s);
                self.status_error.clear();
            }
            Err(vudial_core::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                self.status = None;
                self.status_error = "no status file: vudiald not running".into();
            }
            Err(e) => {
                self.status = None;
                self.status_error = format!("status: {e}");
            }
        }
    }

    /// Hub summary for the header.
    pub fn hub_line(&self) -> String {
        let Some(s) = &self.status else { return self.status_error.clone() };
        let age = unix_now().saturating_sub(s.updated);
        let state = if s.hub.connected { "connected" } else { "not connected" };
        let path = if s.hub.path.is_empty() { "-" } else { &s.hub.path };
        let mut line = format!("hub {path}: {state}");
        if age > STALE_AFTER_S {
            line.push_str(&format!(" (status {age} s old: vudiald stopped?)"));
        }
        line
    }

    /// Provisioning progress for this TUI's request.
    pub fn provision_line(&self) -> Option<String> {
        let id = self.provision_id?;
        let p = self.status.as_ref()?.provision.as_ref().filter(|p| p.id == id);
        Some(match p {
            None => "provisioning: waiting for vudiald".into(),
            Some(p) => match p.state {
                ProvisionState::Running => "provisioning: running (about 2 s per new dial)".into(),
                ProvisionState::Done if p.added.is_empty() => "provisioning: done, no new dial".into(),
                ProvisionState::Done => format!("provisioning: done, added {}", p.added.join(", ")),
                ProvisionState::Failed => format!("provisioning: failed: {}", p.error),
            },
        })
    }

    /// Follow the source selected in the dial editor: reopen the sampler
    /// when the source changed, and sample when `sample` is set or the
    /// sampler was just opened. Outside the editor the sampler is dropped.
    pub fn update_preview(&mut self, sample: bool) {
        let Mode::EditDial { form, .. } = &self.mode else {
            self.preview = Preview::default();
            return;
        };
        let p = &mut self.preview;
        let src = match form::to_source(form) {
            Ok(s) => s,
            Err(e) => {
                *p = Preview { error: e, ..Preview::default() };
                return;
            }
        };
        let mut sample = sample;
        if p.source.as_ref() != Some(&src) {
            *p = Preview { source: Some(src.clone()), ..Preview::default() };
            match source::open(&src) {
                Ok(s) => p.sampler = Some(s),
                Err(e) => p.error = source_text(e),
            }
            sample = true;
        }
        if sample && let Some(s) = p.sampler.as_mut() {
            match s.sample() {
                Ok(Some(v)) => {
                    p.value = Some(v);
                    p.error.clear();
                }
                Ok(None) => {}
                Err(e) => p.error = source_text(e),
            }
        }
    }

    /// Colour preview inputs: the form's base colour, its zones (with the
    /// zone being edited as typed, if valid), range and the live value.
    /// `None` outside the dial editor or while base or range is invalid.
    pub fn color_preview(&self) -> Option<ColorPreview> {
        let Mode::EditDial { form, zones: edit, .. } = &self.mode else { return None };
        let mut zones = form.zones.clone();
        if let Some(z) = edit
            && let Some(ed) = &z.editing
            && let Ok(zone) = form::to_zone(&ed.form)
            && let Some(slot) = zones.get_mut(z.selected)
        {
            *slot = zone;
        }
        let range = form::to_range(form).ok().filter(|r| r.min < r.max)?;
        Some(ColorPreview { base: form::base_color(form).ok()?, zones, range, value: self.preview.value })
    }

    /// Current backlight colour line for the dial editor.
    pub fn color_line(&self) -> Option<String> {
        let Mode::EditDial { .. } = &self.mode else { return None };
        let Some(p) = self.color_preview() else {
            return Some("Colour: base colour or range invalid".into());
        };
        let Some(v) = p.value else { return Some("Colour: waiting for a value".into()) };
        let c = color_at(p.base, &p.zones, v);
        let why = match top_zone(&p.zones, v) {
            None => "base".to_string(),
            Some((i, w)) if w >= 1.0 => format!("zone {}", i + 1),
            Some((i, w)) => format!("zone {}, {:.0} % faded in", i + 1, w * 100.0),
        };
        Some(format!("Colour now: {} ({why})", form::fmt_color(c)))
    }

    /// Explanation of the current field's value in the dial editor, for
    /// fields whose numbers need translating: interval, range, easing.
    pub fn field_line(&self) -> Option<String> {
        let Mode::EditDial { form, zones: None, .. } = &self.mode else { return None };
        let value = form.current().value.trim();
        match form.current().key {
            "interval_ms" => Some(interval_line(value, self.config.daemon.min_interval_ms)),
            "min" | "max" => Some(match form::to_range(form) {
                Ok(r) if r.min < r.max => {
                    let mut s = format!(
                        "Range: {} → needle 0 %, {} → 100 %; values outside are clamped",
                        format_value(r.min),
                        format_value(r.max)
                    );
                    if let Some(v) = self.preview.value
                        && let Ok(p) = source::percent(v, &r)
                    {
                        s.push_str(&format!(" · now {} → {p} %", format_value(v)));
                    }
                    s
                }
                Ok(_) => "Range: min must be below max".into(),
                Err(e) => format!("Range: {e}"),
            }),
            "easing" => Some(easing_line(value)),
            _ => None,
        }
    }

    /// Source line for the dial editor: live value, its needle position
    /// with the form's range, and the unit's example range.
    pub fn preview_line(&self) -> Option<String> {
        let Mode::EditDial { form, .. } = &self.mode else { return None };
        let p = &self.preview;
        let src = p.source.as_ref();
        let unit = src.map_or("", source::unit);
        let mut line = if !p.error.is_empty() {
            format!("Source: unavailable: {}", p.error)
        } else {
            match p.value {
                None => "Source: waiting for a value".to_string(),
                Some(v) => {
                    let mut s = format!("Source: {}", with_unit(v, unit));
                    if let Ok(r) = form::to_range(form)
                        && let Ok(pc) = source::percent(v, &r)
                    {
                        s.push_str(&format!(" → {pc} % with range {}–{}", format_value(r.min), format_value(r.max)));
                    }
                    s
                }
            }
        };
        match src.map(source::example_range) {
            Some(Some(r)) => line.push_str(&format!(
                " · unit {unit}, example range {}–{}",
                format_value(r.min),
                format_value(r.max)
            )),
            Some(None) => line.push_str(" · unit defined by the file"),
            None => {}
        }
        Some(line)
    }

    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();
        let row = |uid: &str, cfg: Option<&DialConfig>| Row {
            uid: uid.to_string(),
            index: None,
            name: cfg.map(|c| c.name.clone()).unwrap_or_default(),
            source: cfg.map_or("(not configured)".into(), |c| form::describe(&c.source)),
            percent: None,
            value: String::new(),
            error: String::new(),
            marked: self.swap_mark.as_deref() == Some(uid),
        };
        if let Some(s) = &self.status {
            for d in &s.dials {
                seen.insert(d.uid.clone());
                let mut r = row(&d.uid, self.config.dials.get(&d.uid));
                r.index = Some(d.index);
                r.percent = Some(d.percent);
                if let (Some(v), Some(c)) = (d.value, self.config.dials.get(&d.uid)) {
                    r.value = with_unit(v, source::unit(&c.source));
                }
                r.error = d.error.clone();
                rows.push(r);
            }
        }
        for (uid, cfg) in &self.config.dials {
            if !seen.contains(uid) {
                let mut r = row(uid, Some(cfg));
                r.error = "offline".into();
                rows.push(r);
            }
        }
        rows
    }

    fn selected_uid(&self) -> Option<String> {
        self.rows().get(self.selected).map(|r| r.uid.clone())
    }

    /// "dial 3 (GPU TEMP)" by bus index when online, else by UID.
    fn dial_label(&self, uid: &str) -> String {
        let row = self.rows().into_iter().find(|r| r.uid == uid);
        let id = row.as_ref().and_then(|r| r.index).map_or(uid.to_string(), |i| i.to_string());
        match self.config.dials.get(uid) {
            Some(c) if !c.name.is_empty() => format!("dial {id} ({})", c.name),
            Some(_) => format!("dial {id}"),
            None => format!("dial {id} (not configured)"),
        }
    }

    /// `w` in the list: mark the first dial, or ask to swap with the mark.
    fn swap_key(&mut self) -> Mode {
        let Some(uid) = self.selected_uid() else { return Mode::List };
        match self.swap_mark.take() {
            None if !self.config.dials.contains_key(&uid) => {
                self.message = format!("{} has no config to swap", self.dial_label(&uid));
            }
            None => {
                self.message = format!("{} marked: select another dial and press w (Esc clears)", self.dial_label(&uid));
                self.swap_mark = Some(uid);
            }
            Some(m) if m == uid => self.message = "swap cancelled".into(),
            Some(m) => {
                // Decide swap or move from the config on disk, which is what
                // the confirmation will change; labels follow it too.
                let marked = self.dial_label(&m);
                match load_config(&self.paths.config) {
                    Ok(c) => self.config = c,
                    Err(e) => {
                        self.message = format!("swap cancelled: config on disk: {e}");
                        return Mode::List;
                    }
                }
                if !self.config.dials.contains_key(&m) {
                    self.message = format!("swap cancelled: {marked} has no config any more");
                    return Mode::List;
                }
                let (a, b) = (self.dial_label(&m), self.dial_label(&uid));
                let prompt = if self.config.dials.contains_key(&uid) {
                    format!("Swap the configs of {a} and {b}? Both faces are redrawn. (y/n)")
                } else {
                    format!("Move the config of {a} to {b}? The first dial becomes unconfigured: needle 0, backlight off. (y/n)")
                };
                return Mode::Confirm { action: Action::Swap(m, uid), prompt };
            }
        }
        Mode::List
    }

    pub fn key(&mut self, k: KeyEvent) {
        let mode = std::mem::replace(&mut self.mode, Mode::List);
        self.mode = match mode {
            Mode::List => self.key_list(k),
            Mode::EditDial { uid, form, zones } => self.key_dial(k, uid, form, zones),
            Mode::EditDaemon { form } => self.key_daemon(k, form),
            Mode::Confirm { action, prompt } => self.key_confirm(k, action, prompt),
        };
        self.update_preview(false);
    }

    fn key_list(&mut self, k: KeyEvent) -> Mode {
        let n = self.rows().len();
        match k.code {
            KeyCode::Esc if self.swap_mark.is_some() => {
                self.swap_mark = None;
                self.message = "swap cancelled".into();
            }
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('w') => return self.swap_key(),
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.selected = (self.selected + 1) % n,
            KeyCode::Up | KeyCode::Char('k') if n > 0 => self.selected = (self.selected + n - 1) % n,
            KeyCode::Enter | KeyCode::Char('e') => {
                if let Some(uid) = self.selected_uid() {
                    let cfg = self.config.dials.get(&uid).cloned().unwrap_or_else(|| {
                        let mut c = DialConfig::new(Source::Cpu {});
                        c.interval_ms = DEFAULT_INTERVAL_MS.max(self.config.daemon.min_interval_ms);
                        c
                    });
                    return Mode::EditDial { form: form::dial_form(&cfg, &self.suggestions), uid, zones: None };
                }
            }
            KeyCode::Char('x') => {
                if let Some(uid) = self.selected_uid().filter(|u| self.config.dials.contains_key(u)) {
                    let prompt = format!("Remove the config of dial {uid}? Its needle goes to 0 and backlight off. (y/n)");
                    return Mode::Confirm { action: Action::Remove(uid), prompt };
                }
            }
            KeyCode::Char('s') => return Mode::EditDaemon { form: form::daemon_form(&self.config.daemon) },
            KeyCode::Char('p') => {
                let prompt = "Provision new dials? Registers unprovisioned dials on the hub (changes hub state; dial updates pause ~2 s per new dial). (y/n)".into();
                return Mode::Confirm { action: Action::Provision, prompt };
            }
            KeyCode::Char('r') => {
                // The config may have changed on disk: a mark may be stale.
                self.swap_mark = None;
                self.reload_config();
            }
            _ => {}
        }
        Mode::List
    }

    fn edit_form(form: &mut Form, k: KeyEvent) {
        match k.code {
            KeyCode::Down | KeyCode::Tab => form.move_cursor(1),
            KeyCode::Up | KeyCode::BackTab => form.move_cursor(-1),
            KeyCode::Right => form.cycle(1),
            KeyCode::Left => form.cycle(-1),
            KeyCode::Backspace => form.backspace(),
            KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => form.clear(),
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => form.type_char(c),
            _ => {}
        }
    }

    fn key_dial(&mut self, k: KeyEvent, uid: String, mut form: Form, zones: Option<ZoneEdit>) -> Mode {
        if let Some(z) = zones {
            let zones = self.key_zones(k, &mut form, z);
            return Mode::EditDial { uid, form, zones };
        }
        match k.code {
            KeyCode::Esc => {
                self.message = "edit cancelled".into();
                Mode::List
            }
            KeyCode::Enter if form.current().key == "zones" => {
                Mode::EditDial { uid, form, zones: Some(ZoneEdit::default()) }
            }
            KeyCode::Enter => match form::to_dial(&form).and_then(|mut cfg| {
                self.save_with(|c| {
                    // Not editable in the TUI: keep a hand-set calibration.
                    cfg.calibration = c.dials.get(&uid).and_then(|d| d.calibration);
                    c.dials.insert(uid.clone(), cfg);
                })
            }) {
                Ok(()) => {
                    self.message = format!("dial {uid} saved; vudiald reloads it");
                    Mode::List
                }
                Err(e) => {
                    self.message = format!("not saved: {e}");
                    Mode::EditDial { uid, form, zones: None }
                }
            },
            _ => {
                Self::edit_form(&mut form, k);
                Mode::EditDial { uid, form, zones: None }
            }
        }
    }

    /// Keys in the zone list or zone form. `None` closes the zone list.
    /// Changes go to the dial form; they are saved with the dial.
    fn key_zones(&mut self, k: KeyEvent, form: &mut Form, mut z: ZoneEdit) -> Option<ZoneEdit> {
        let mut zones = form.zones.clone();
        if let Some(mut ed) = z.editing.take() {
            match k.code {
                KeyCode::Esc => {
                    if ed.new && z.selected < zones.len() {
                        zones.remove(z.selected);
                        z.selected = z.selected.saturating_sub(1);
                        form.set_zones(zones);
                    }
                    self.message = "zone edit cancelled".into();
                }
                KeyCode::Enter => match form::to_zone(&ed.form) {
                    Ok(zone) => {
                        zones[z.selected] = zone;
                        form.set_zones(zones);
                        self.message = format!("zone {} set; Esc returns to the dial", z.selected + 1);
                    }
                    Err(e) => {
                        self.message = format!("zone not set: {e}");
                        z.editing = Some(ed);
                    }
                },
                _ => {
                    Self::edit_form(&mut ed.form, k);
                    z.editing = Some(ed);
                }
            }
            return Some(z);
        }
        let n = zones.len();
        let sel = z.selected;
        match k.code {
            KeyCode::Esc => {
                // Off the Zones row, so Enter in the dial form saves instead
                // of reopening the zone list.
                form.move_cursor(1);
                self.message = "zones kept; Enter saves the dial, Esc discards all changes".into();
                return None;
            }
            KeyCode::Down | KeyCode::Char('j') if n > 0 => z.selected = (sel + 1) % n,
            KeyCode::Up | KeyCode::Char('k') if n > 0 => z.selected = (sel + n - 1) % n,
            KeyCode::Char('a') => {
                let zone = form::new_zone(form::to_range(form).unwrap_or_default());
                let at = if n == 0 { 0 } else { sel + 1 };
                zones.insert(at, zone);
                form.set_zones(zones);
                z.selected = at;
                z.editing = Some(ZoneEditing { form: form::zone_form(&zone), new: true });
            }
            KeyCode::Char('d') if n > 0 => {
                zones.remove(sel);
                form.set_zones(zones);
                z.selected = sel.min(n.saturating_sub(2));
                self.message = format!("zone {} deleted", sel + 1);
            }
            KeyCode::Char('J') if sel + 1 < n => {
                zones.swap(sel, sel + 1);
                form.set_zones(zones);
                z.selected = sel + 1;
            }
            KeyCode::Char('K') if sel > 0 && sel < n => {
                zones.swap(sel, sel - 1);
                form.set_zones(zones);
                z.selected = sel - 1;
            }
            KeyCode::Enter if sel < n => {
                z.editing = Some(ZoneEditing { form: form::zone_form(&zones[sel]), new: false });
            }
            _ => {}
        }
        Some(z)
    }

    fn key_daemon(&mut self, k: KeyEvent, mut form: Form) -> Mode {
        match k.code {
            KeyCode::Esc => {
                self.message = "edit cancelled".into();
                Mode::List
            }
            KeyCode::Enter => match form::to_daemon(&form).and_then(|d| self.save_with(|c| c.daemon = d)) {
                Ok(()) => {
                    self.message = "daemon settings saved; vudiald reloads them".into();
                    Mode::List
                }
                Err(e) => {
                    self.message = format!("not saved: {e}");
                    Mode::EditDaemon { form }
                }
            },
            _ => {
                Self::edit_form(&mut form, k);
                Mode::EditDaemon { form }
            }
        }
    }

    fn key_confirm(&mut self, k: KeyEvent, action: Action, prompt: String) -> Mode {
        match k.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                match action {
                    Action::Remove(uid) => match self.save_with(|c| {
                        c.dials.remove(&uid);
                    }) {
                        Ok(()) => {
                            if self.swap_mark.as_deref() == Some(uid.as_str()) {
                                self.swap_mark = None;
                            }
                            self.message = format!("dial {uid} removed from config");
                        }
                        Err(e) => self.message = format!("not removed: {e}"),
                    },
                    Action::Provision => self.request_provision(),
                    Action::Swap(a, b) => {
                        let (la, lb) = (self.dial_label(&a), self.dial_label(&b));
                        // Swap or move as found on disk at save time.
                        let mut moved = false;
                        let r = self.try_save_with(|c| {
                            if !c.dials.contains_key(&a) {
                                return Err(format!("{la} has no config any more"));
                            }
                            moved = !c.dials.contains_key(&b);
                            swap_configs(c, &a, &b);
                            Ok(())
                        });
                        self.message = match r {
                            Ok(()) if moved => format!("config of {la} moved to {lb}; vudiald reloads both"),
                            Ok(()) => format!("{la} ⇄ {lb} swapped; vudiald reloads both"),
                            Err(e) => format!("swap cancelled: {e}"),
                        };
                    }
                }
                Mode::List
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.message = "cancelled".into();
                Mode::List
            }
            _ => Mode::Confirm { action, prompt },
        }
    }

    /// Apply `change` to the config on disk (so edits made elsewhere are
    /// kept), validate and save it atomically.
    fn save_with(&mut self, change: impl FnOnce(&mut Config)) -> Result<(), String> {
        self.try_save_with(|c| {
            change(c);
            Ok(())
        })
    }

    /// As [`Self::save_with`]; nothing is saved when `change` fails.
    fn try_save_with(&mut self, change: impl FnOnce(&mut Config) -> Result<(), String>) -> Result<(), String> {
        let mut c = load_config(&self.paths.config).map_err(|e| format!("config on disk: {e}"))?;
        change(&mut c)?;
        c.save(&self.paths.config).map_err(|e| e.to_string())?;
        self.config = c;
        Ok(())
    }

    fn request_provision(&mut self) {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        match (ProvisionRequest { id }).save(&self.paths.request) {
            Ok(()) => {
                self.provision_id = Some(id);
                self.message = format!("provisioning requested (id {id})");
            }
            Err(e) => self.message = format!("provisioning not requested: {e}"),
        }
    }
}

/// Source error text without the "source: " prefix: the preview line
/// already starts with "Source:".
fn source_text(e: vudial_core::Error) -> String {
    match e {
        vudial_core::Error::Source(why) => why,
        other => other.to_string(),
    }
}

fn interval_line(value: &str, min_ms: u64) -> String {
    let Ok(ms) = value.parse::<u64>() else { return "Interval: a whole number of ms".into() };
    if ms < min_ms {
        return format!("Interval: below the daemon's min interval ({min_ms} ms): not saved");
    }
    format!(
        "Interval: updates every {} s ({} per minute); this dial uses ≈{:.0} % of bus time ({} ms per update, daemon estimate)",
        format_value(ms as f64 / 1000.0),
        format_value(60_000.0 / ms as f64),
        bus_load([Duration::from_millis(ms)]) * 100.0,
        BUS_TIME_PER_DIAL.as_millis()
    )
}

/// Time for a full 0→100 % change: ceil(100 / step) periods.
fn full_sweep_s(step: u32, period_ms: u32) -> f64 {
    (100.0 / step as f64).ceil() * period_ms as f64 / 1000.0
}

fn easing_line(value: &str) -> String {
    if value.is_empty() {
        return "Easing: not sent; the dial keeps its setting (read on these dials: 2,50,5,100 = \
                needle 0→100 % in 2.5 s, backlight 0→full in 2 s)"
            .into();
    }
    let v: Vec<u32> = match value.split(',').map(|p| p.trim().parse()).collect() {
        Ok(v) => v,
        Err(_) => return "Easing: four whole numbers: needle_step,needle_period,backlight_step,backlight_period".into(),
    };
    let [ns, np, bs, bp] = v[..] else {
        return "Easing: four whole numbers: needle_step,needle_period,backlight_step,backlight_period".into();
    };
    let part = |what: &str, step: u32, period: u32, full: &str| {
        if step == 0 {
            format!("{what} step 0 (behaviour unknown)")
        } else {
            format!(
                "{what} ≤{step} % per {period} ms → {full} in {} s",
                format_value(full_sweep_s(step, period))
            )
        }
    };
    let name = form::EASING_PRESETS.iter().find(|(_, p)| p.replace(' ', "") == value.replace(' ', ""));
    let mut s = format!(
        "Easing: {}; {}",
        part("needle", ns, np, "0→100 %"),
        part("backlight", bs, bp, "0→full")
    );
    if let Some((n, _)) = name {
        s.push_str(&format!(" ({n} preset)"));
    }
    s
}

/// Exchange the configs of dials `a` and `b`; a missing config moves the
/// other one. `calibration` stays with its dial (it belongs to the physical
/// needle); a dial left without a config loses it from the file.
fn swap_configs(c: &mut Config, a: &str, b: &str) {
    let ca = c.dials.remove(a);
    let cb = c.dials.remove(b);
    let cal_a = ca.as_ref().and_then(|d| d.calibration);
    let cal_b = cb.as_ref().and_then(|d| d.calibration);
    if let Some(mut d) = cb {
        d.calibration = cal_a;
        c.dials.insert(a.to_string(), d);
    }
    if let Some(mut d) = ca {
        d.calibration = cal_b;
        c.dials.insert(b.to_string(), d);
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    pub use super::*;
    use crossterm::event::KeyEventKind;
    use vudial_core::status::{DialStatus, HubStatus};

    pub struct Dir(pub PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn setup(name: &str) -> (App, Dir) {
        let d = std::env::temp_dir().join(format!("vudial-tui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let status = Status {
            updated: unix_now(),
            hub: HubStatus { path: "/dev/ttyUSB0".into(), connected: true },
            dials: vec![
                DialStatus { index: 0, uid: "AA".into(), name: String::new(), percent: 12, value: Some(12.4), error: String::new() },
                DialStatus { index: 1, uid: "BB".into(), name: String::new(), percent: 0, value: None, error: String::new() },
            ],
            provision: None,
        };
        status.save(&d.join("status")).unwrap();
        let paths = Paths { config: d.join("config.toml"), status: d.join("status"), request: d.join("provision") };
        (App::new(paths, Suggestions::default()), Dir(d))
    }

    pub fn press(app: &mut App, code: KeyCode) {
        app.key(KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Press));
    }

    pub fn typ(app: &mut App, s: &str) {
        for c in s.chars() {
            press(app, KeyCode::Char(c));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::*;
    use vudial_core::status::ProvisionStatus;

    #[test]
    fn lists_online_and_offline_dials() {
        let (mut app, _d) = setup("rows");
        let mut c = Config::default();
        c.dials.insert("CC".into(), DialConfig::new(Source::Ram {}));
        c.save(&app.paths.config).unwrap();
        app.reload_config();
        let rows = app.rows();
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].index, rows[0].percent, rows[0].source.as_str()), (Some(0), Some(12), "(not configured)"));
        assert_eq!((rows[2].uid.as_str(), rows[2].index, rows[2].error.as_str()), ("CC", None, "offline"));
        assert!(app.hub_line().contains("connected"));
    }

    #[test]
    fn edit_new_dial_and_save() {
        let (mut app, _d) = setup("edit");
        press(&mut app, KeyCode::Down); // dial BB
        press(&mut app, KeyCode::Enter);
        typ(&mut app, "Load"); // name
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down); // source
        press(&mut app, KeyCode::Right); // ram
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, Mode::List), "{}", app.message);
        let c = Config::load(&app.paths.config).unwrap();
        let d = &c.dials["BB"];
        assert_eq!((d.name.as_str(), &d.source), ("Load", &Source::Ram {}));
        assert_eq!(app.rows()[1].source, "ram");
    }

    #[test]
    fn invalid_dial_stays_in_editor() {
        let (mut app, _d) = setup("invalid");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Down); // interval
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        typ(&mut app, "10"); // below min_interval_ms 250
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, Mode::EditDial { .. }));
        assert!(app.message.contains("interval_ms"), "{}", app.message);
        assert!(!app.paths.config.exists());
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::List));
    }

    #[test]
    fn save_keeps_edits_made_on_disk() {
        let (mut app, _d) = setup("merge");
        let mut c = Config::default();
        c.dials.insert("CC".into(), DialConfig::new(Source::Ram {}));
        c.save(&app.paths.config).unwrap(); // written after the TUI loaded
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        let c = Config::load(&app.paths.config).unwrap();
        assert!(c.dials.contains_key("AA") && c.dials.contains_key("CC"));
    }

    #[test]
    fn remove_needs_confirmation() {
        let (mut app, _d) = setup("remove");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter); // save default config for AA
        press(&mut app, KeyCode::Char('x'));
        press(&mut app, KeyCode::Char('n'));
        assert!(Config::load(&app.paths.config).unwrap().dials.contains_key("AA"));
        press(&mut app, KeyCode::Char('x'));
        press(&mut app, KeyCode::Char('y'));
        assert!(Config::load(&app.paths.config).unwrap().dials.is_empty());
    }

    #[test]
    fn provision_writes_request_and_tracks_result() {
        let (mut app, _d) = setup("provision");
        press(&mut app, KeyCode::Char('p'));
        assert!(!app.paths.request.exists());
        press(&mut app, KeyCode::Char('y'));
        let id = ProvisionRequest::load(&app.paths.request).unwrap().id;
        assert_eq!(app.provision_id, Some(id));
        assert_eq!(app.provision_line().unwrap(), "provisioning: waiting for vudiald");

        let mut s = app.status.clone().unwrap();
        s.provision = Some(ProvisionStatus {
            id,
            state: ProvisionState::Done,
            added: vec!["CC".into()],
            error: String::new(),
        });
        s.save(&app.paths.status).unwrap();
        app.refresh_status();
        assert_eq!(app.provision_line().unwrap(), "provisioning: done, added CC");
    }

    #[test]
    fn daemon_settings_saved() {
        let (mut app, _d) = setup("daemon");
        press(&mut app, KeyCode::Char('s'));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        typ(&mut app, "250");
        press(&mut app, KeyCode::Enter);
        assert_eq!(Config::load(&app.paths.config).unwrap().daemon.min_interval_ms, 250);
    }

    #[test]
    fn missing_status_is_reported() {
        let (mut app, _d) = setup("nostatus");
        std::fs::remove_file(&app.paths.status).unwrap();
        app.refresh_status();
        assert!(app.hub_line().contains("not running"));
        assert!(app.rows().is_empty());
    }
}

#[cfg(test)]
mod render_tests {
    use super::tests_support::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render(app: &App) -> String {
        let mut t = Terminal::new(TestBackend::new(110, 22)).unwrap();
        t.draw(|f| crate::ui::draw(f, app)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>().trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_list_form_and_confirm() {
        let (mut app, _d) = setup("render");
        let list = render(&app);
        assert!(list.contains("AA") && list.contains("(not configured)"));
        press(&mut app, crossterm::event::KeyCode::Enter);
        let form = render(&app);
        assert!(form.contains("Interval (ms)") && form.contains("‹ cpu ›"));
        press(&mut app, crossterm::event::KeyCode::Esc);
        press(&mut app, crossterm::event::KeyCode::Char('p'));
        let confirm = render(&app);
        assert!(confirm.contains("Confirm"));
        if std::env::var_os("SHOW").is_some() {
            println!("{list}\n\n{form}\n\n{confirm}");
        }
    }

    #[test]
    fn renders_zone_list_and_zone_form() {
        let (mut app, _d) = setup("render-zones");
        press(&mut app, crossterm::event::KeyCode::Enter);
        let Mode::EditDial { form, .. } = &mut app.mode else { panic!() };
        form.cursor = form.fields.iter().position(|f| f.key == "zones").unwrap();
        press(&mut app, crossterm::event::KeyCode::Enter);
        assert!(render(&app).contains("No zones"));
        press(&mut app, crossterm::event::KeyCode::Char('a'));
        let zone_form = render(&app);
        assert!(zone_form.contains("zone 1") && zone_form.contains("Fade"), "{zone_form}");
        press(&mut app, crossterm::event::KeyCode::Enter);
        let list = render(&app);
        assert!(list.contains("above 80  red  hard") && list.contains("a add"), "{list}");
        if std::env::var_os("SHOW").is_some() {
            println!("{zone_form}\n\n{list}");
        }
    }
}

#[cfg(test)]
mod preview_tests {
    use super::tests_support::*;
    use crossterm::event::KeyCode;

    #[test]
    fn list_shows_value_with_unit_for_configured_dials() {
        let (mut app, _d) = setup("value");
        assert_eq!(app.rows()[0].value, "", "unconfigured: unit unknown");
        let mut c = Config::default();
        c.dials.insert("AA".into(), DialConfig::new(Source::Temp { sensor: "x".into() }));
        c.save(&app.paths.config).unwrap();
        app.reload_config();
        assert_eq!(app.rows()[0].value, "12.4 °C");
        assert_eq!(with_unit(125_000_000.0, "B/s"), "125M B/s");
    }

    #[test]
    fn preview_samples_file_source_and_maps_range() {
        let (mut app, d) = setup("preview");
        let f = d.0.join("v");
        std::fs::write(&f, "40\n").unwrap();
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down); // source
        press(&mut app, KeyCode::Left); // file
        press(&mut app, KeyCode::Down); // path
        typ(&mut app, f.to_str().unwrap());
        app.update_preview(true);
        let line = app.preview_line().unwrap();
        assert!(line.starts_with("Source: 40 → 40 % with range 0–100"), "{line}");
        assert!(line.ends_with("unit defined by the file"), "{line}");

        std::fs::write(&f, "75\n").unwrap();
        app.update_preview(false);
        assert!(app.preview_line().unwrap().starts_with("Source: 40 "), "sampled only on refresh");
        app.update_preview(true);
        assert!(app.preview_line().unwrap().starts_with("Source: 75 "));

        press(&mut app, KeyCode::Esc);
        assert!(app.preview_line().is_none());
        assert!(app.preview.value.is_none());
    }

    #[test]
    fn preview_reports_unavailable_source_and_example_range() {
        let (mut app, _d) = setup("preview-err");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down); // source
        for _ in 0..7 {
            press(&mut app, KeyCode::Right); // cpu → ram → swap → pressure → disk → diskio → net → temp
        }
        press(&mut app, KeyCode::Down); // sensor
        typ(&mut app, "no such sensor");
        let line = app.preview_line().unwrap();
        assert!(line.starts_with("Source: unavailable: temperature sensor"), "{line}");
        assert!(line.ends_with("unit °C, example range 20–90"), "{line}");
    }
}

#[cfg(test)]
mod zone_tests {
    use super::tests_support::*;
    use crossterm::event::{KeyEventKind, KeyModifiers};

    fn ctrl_u(app: &mut App) {
        app.key(KeyEvent::new_with_kind(KeyCode::Char('u'), KeyModifiers::CONTROL, KeyEventKind::Press));
    }

    /// Open the editor for dial AA and put the cursor on the Zones row.
    fn open_zones_row(app: &mut App) {
        press(app, KeyCode::Enter);
        let Mode::EditDial { form, .. } = &mut app.mode else { panic!("not editing") };
        form.cursor = form.fields.iter().position(|f| f.key == "zones").unwrap();
    }

    fn zones(app: &App) -> Vec<Zone> {
        let Mode::EditDial { form, .. } = &app.mode else { panic!("not editing") };
        form.zones.clone()
    }

    #[test]
    fn add_edit_move_delete_and_save() {
        let (mut app, _d) = setup("zones");
        open_zones_row(&mut app);
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, Mode::EditDial { zones: Some(_), .. }));

        press(&mut app, KeyCode::Char('a')); // zone 1, form open
        ctrl_u(&mut app);
        typ(&mut app, "50"); // above
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down); // colour
        press(&mut app, KeyCode::Right); // red → orange
        press(&mut app, KeyCode::Down); // fade
        ctrl_u(&mut app);
        typ(&mut app, "10");
        press(&mut app, KeyCode::Enter);
        let z = zones(&app);
        assert_eq!((z.len(), z[0].above, z[0].fade), (1, Some(50.0), 10.0), "{}", app.message);
        assert_eq!(z[0].color, Color { r: 255, g: 128, b: 0, w: 0 });

        press(&mut app, KeyCode::Char('a')); // zone 2 (default: above 80, red)
        press(&mut app, KeyCode::Esc); // cancelled: new zone removed
        assert_eq!(zones(&app).len(), 1);

        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Enter); // keep defaults
        assert_eq!(zones(&app)[1].above, Some(80.0));
        press(&mut app, KeyCode::Char('K')); // move zone 2 up
        assert_eq!(zones(&app)[0].above, Some(80.0));
        press(&mut app, KeyCode::Char('J'));
        assert_eq!(zones(&app)[1].above, Some(80.0));
        press(&mut app, KeyCode::Char('d')); // delete zone 2
        assert_eq!(zones(&app).len(), 1);

        press(&mut app, KeyCode::Esc); // back to the dial form
        assert!(matches!(app.mode, Mode::EditDial { zones: None, .. }));
        press(&mut app, KeyCode::Enter); // save
        assert!(matches!(app.mode, Mode::List), "{}", app.message);
        let c = Config::load(&app.paths.config).unwrap();
        assert_eq!(c.dials["AA"].zones.len(), 1);
    }

    #[test]
    fn enter_after_leaving_zone_list_saves() {
        let (mut app, _d) = setup("zones-enter");
        open_zones_row(&mut app);
        press(&mut app, KeyCode::Enter); // zone list
        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Enter); // apply default zone
        assert!(app.message.contains("Esc returns to the dial"), "{}", app.message);
        press(&mut app, KeyCode::Esc); // back to the dial form
        let Mode::EditDial { form, zones: None, .. } = &app.mode else { panic!("not in dial form") };
        assert_ne!(form.current().key, "zones", "cursor moved off the Zones row");
        assert!(app.message.contains("Enter saves the dial"), "{}", app.message);
        press(&mut app, KeyCode::Enter); // save
        assert!(matches!(app.mode, Mode::List), "{}", app.message);
        assert_eq!(Config::load(&app.paths.config).unwrap().dials["AA"].zones.len(), 1);
    }

    #[test]
    fn invalid_zone_stays_open() {
        let (mut app, _d) = setup("zones-invalid");
        open_zones_row(&mut app);
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('a'));
        ctrl_u(&mut app); // no above, no below
        press(&mut app, KeyCode::Enter);
        assert!(app.message.starts_with("zone not set: Above/Below"), "{}", app.message);
        let Mode::EditDial { zones: Some(z), .. } = &app.mode else { panic!() };
        assert!(z.editing.is_some());
    }

    #[test]
    fn colour_line_names_zone_and_fade() {
        let (mut app, _d) = setup("zones-colour");
        open_zones_row(&mut app);
        assert_eq!(app.color_line().unwrap(), "Colour: waiting for a value");
        app.preview.value = Some(90.0);
        assert_eq!(app.color_line().unwrap(), "Colour now: off (base)");
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('a')); // above 80, red, hard
        assert_eq!(app.color_line().unwrap(), "Colour now: red (zone 1)", "zone form previews as typed");
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down); // fade
        ctrl_u(&mut app);
        typ(&mut app, "20");
        assert_eq!(app.color_line().unwrap(), "Colour now: 128,0,0 (zone 1, 50 % faded in)");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.color_line().unwrap(), "Colour now: off (base)", "cancelled new zone removed");
    }
}

#[cfg(test)]
mod swap_tests {
    use super::tests_support::*;
    use vudial_core::config::Calibration;

    fn named(name: &str, source: Source) -> DialConfig {
        let mut c = DialConfig::new(source);
        c.name = name.into();
        c
    }

    /// AA and BB online (setup), CC offline.
    fn with_config(app: &mut App, dials: &[(&str, DialConfig)]) {
        let mut c = Config::default();
        for (uid, d) in dials {
            c.dials.insert(uid.to_string(), d.clone());
        }
        c.save(&app.paths.config).unwrap();
        app.reload_config();
    }

    fn on_disk(app: &App) -> Config {
        Config::load(&app.paths.config).unwrap()
    }

    #[test]
    fn swaps_two_configs_and_keeps_calibration() {
        let (mut app, _d) = setup("swap");
        let mut cpu = named("CPU", Source::Cpu {});
        cpu.calibration = Some(Calibration { max: 1000, half: 500 });
        with_config(&mut app, &[("AA", cpu), ("BB", named("RAM", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w')); // mark AA
        assert!(app.rows()[0].marked && app.message.contains("dial 0 (CPU) marked"), "{}", app.message);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w'));
        let Mode::Confirm { prompt, .. } = &app.mode else { panic!("no confirm") };
        assert!(prompt.starts_with("Swap the configs of dial 0 (CPU) and dial 1 (RAM)?"), "{prompt}");
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.message, "dial 0 (CPU) ⇄ dial 1 (RAM) swapped; vudiald reloads both");
        let c = on_disk(&app);
        assert_eq!((c.dials["AA"].name.as_str(), c.dials["BB"].name.as_str()), ("RAM", "CPU"));
        assert_eq!(c.dials["AA"].source, Source::Ram {});
        assert_eq!(c.dials["AA"].calibration, Some(Calibration { max: 1000, half: 500 }), "stays with AA");
        assert_eq!(c.dials["BB"].calibration, None);
        assert!(app.swap_mark.is_none() && !app.rows()[0].marked);
    }

    #[test]
    fn moves_config_to_unconfigured_dial() {
        let (mut app, _d) = setup("swap-move");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {}))]);
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w'));
        let Mode::Confirm { prompt, .. } = &app.mode else { panic!("no confirm") };
        assert!(prompt.starts_with("Move the config of dial 0 (CPU) to dial 1 (not configured)?"), "{prompt}");
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.message, "config of dial 0 (CPU) moved to dial 1 (not configured); vudiald reloads both");
        let c = on_disk(&app);
        assert!(!c.dials.contains_key("AA"));
        assert_eq!(c.dials["BB"].name, "CPU");
    }

    #[test]
    fn offline_dial_can_be_swapped() {
        let (mut app, _d) = setup("swap-offline");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("CC", named("OLD", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down); // CC (offline, listed last)
        press(&mut app, KeyCode::Char('w'));
        let Mode::Confirm { prompt, .. } = &app.mode else { panic!("no confirm") };
        assert!(prompt.contains("dial CC (OLD)"), "{prompt}");
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(on_disk(&app).dials["AA"].name, "OLD");
    }

    fn remove_on_disk(app: &App, uid: &str) {
        let mut c = on_disk(app);
        c.dials.remove(uid);
        c.save(&app.paths.config).unwrap();
    }

    #[test]
    fn remove_clears_mark() {
        let (mut app, _d) = setup("swap-x");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Char('x'));
        press(&mut app, KeyCode::Char('y'));
        assert!(app.swap_mark.is_none() && !app.rows()[0].marked);
    }

    #[test]
    fn reload_clears_mark() {
        let (mut app, _d) = setup("swap-r");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w'));
        remove_on_disk(&app, "AA");
        press(&mut app, KeyCode::Char('r'));
        assert!(app.swap_mark.is_none());
    }

    #[test]
    fn mark_removed_outside_cancels_second_w() {
        let (mut app, _d) = setup("swap-stale");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w'));
        remove_on_disk(&app, "AA"); // no reload
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w'));
        assert!(matches!(app.mode, Mode::List), "no prompt");
        assert!(app.message.starts_with("swap cancelled: dial 0 (CPU) has no config any more"), "{}", app.message);
        assert!(app.swap_mark.is_none());
        assert_eq!(on_disk(&app).dials["BB"].name, "RAM");
    }

    #[test]
    fn config_removed_before_confirm_saves_nothing() {
        let (mut app, _d) = setup("swap-confirm");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w'));
        assert!(matches!(app.mode, Mode::Confirm { .. }));
        remove_on_disk(&app, "AA");
        press(&mut app, KeyCode::Char('y'));
        assert!(app.message.starts_with("swap cancelled: dial 0 (CPU) has no config any more"), "{}", app.message);
        let c = on_disk(&app);
        assert!(!c.dials.contains_key("AA"));
        assert_eq!(c.dials["BB"].name, "RAM", "BB not moved to AA");
    }

    #[test]
    fn second_dial_checked_on_disk() {
        // BB loses its config on disk: prompt and result say move.
        let (mut app, _d) = setup("swap-target-gone");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w'));
        remove_on_disk(&app, "BB");
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w'));
        let Mode::Confirm { prompt, .. } = &app.mode else { panic!("no confirm: {}", app.message) };
        assert!(prompt.starts_with("Move the config of dial 0 (CPU) to dial 1 (not configured)?"), "{prompt}");
        press(&mut app, KeyCode::Char('y'));
        assert!(app.message.starts_with("config of dial 0 (CPU) moved to dial 1"), "{}", app.message);

        // BB gains a config on disk: prompt and result say swap.
        let (mut app, _d) = setup("swap-target-new");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {}))]);
        press(&mut app, KeyCode::Char('w'));
        let mut c = on_disk(&app);
        c.dials.insert("BB".into(), named("RAM", Source::Ram {}));
        c.save(&app.paths.config).unwrap();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w'));
        let Mode::Confirm { prompt, .. } = &app.mode else { panic!("no confirm: {}", app.message) };
        assert!(prompt.starts_with("Swap the configs of dial 0 (CPU) and dial 1 (RAM)?"), "{prompt}");
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.message, "dial 0 (CPU) ⇄ dial 1 (RAM) swapped; vudiald reloads both");
    }

    #[test]
    fn target_removed_before_confirm_reports_move() {
        let (mut app, _d) = setup("swap-target-confirm");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w')); // prompt says swap
        remove_on_disk(&app, "BB");
        press(&mut app, KeyCode::Char('y'));
        assert!(app.message.starts_with("config of dial 0 (CPU) moved to"), "{}", app.message);
        let c = on_disk(&app);
        assert!(!c.dials.contains_key("AA") && c.dials["BB"].name == "CPU");
    }

    #[test]
    fn broken_config_reports_load_error() {
        let (mut app, _d) = setup("swap-broken");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);
        press(&mut app, KeyCode::Char('w'));
        std::fs::write(&app.paths.config, "[dials.\"AA\"\nbroken").unwrap();
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w'));
        assert!(matches!(app.mode, Mode::List));
        assert!(app.message.starts_with("swap cancelled: config on disk:"), "{}", app.message);
        assert!(app.swap_mark.is_none());
    }

    #[test]
    fn cancel_paths() {
        let (mut app, _d) = setup("swap-cancel");
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);
        // Unconfigured first dial cannot be marked.
        let mut c = on_disk(&app);
        c.dials.remove("AA");
        c.save(&app.paths.config).unwrap();
        app.reload_config();
        press(&mut app, KeyCode::Char('w'));
        assert!(app.swap_mark.is_none() && app.message.contains("no config"), "{}", app.message);
        with_config(&mut app, &[("AA", named("CPU", Source::Cpu {})), ("BB", named("RAM", Source::Ram {}))]);

        // w twice on the same dial: cancelled.
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Char('w'));
        assert!(app.swap_mark.is_none() && matches!(app.mode, Mode::List));

        // Esc clears the mark without quitting.
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Esc);
        assert!(app.swap_mark.is_none() && !app.quit);

        // n at the prompt: nothing changes.
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('w'));
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(on_disk(&app).dials["AA"].name, "CPU");
        assert!(app.swap_mark.is_none());
    }
}

#[cfg(test)]
mod field_line_tests {
    use super::tests_support::*;
    use super::{easing_line, interval_line};

    #[test]
    fn interval_explained() {
        assert_eq!(
            interval_line("500", 250),
            "Interval: updates every 0.5 s (120 per minute); this dial uses ≈6 % of bus time (32 ms per update, daemon estimate)"
        );
        assert!(interval_line("100", 250).contains("below the daemon's min interval (250 ms)"));
        assert!(interval_line("fast", 250).contains("whole number"));
    }

    #[test]
    fn easing_explained() {
        assert_eq!(
            easing_line("2,50,5,100"),
            "Easing: needle ≤2 % per 50 ms → 0→100 % in 2.5 s; backlight ≤5 % per 100 ms → 0→full in 2 s (default preset)"
        );
        assert_eq!(
            easing_line("3, 50, 10, 20"),
            "Easing: needle ≤3 % per 50 ms → 0→100 % in 1.7 s; backlight ≤10 % per 20 ms → 0→full in 0.2 s"
        );
        assert!(easing_line("").starts_with("Easing: not sent"));
        assert!(easing_line("1,2,3").contains("four whole numbers"));
        assert!(easing_line("0,50,5,100").contains("needle step 0 (behaviour unknown)"));
    }

    #[test]
    fn line_follows_cursor() {
        let (mut app, _d) = setup("field-line");
        press(&mut app, KeyCode::Enter);
        assert!(app.field_line().is_none(), "name has no line");
        press(&mut app, KeyCode::Down);
        assert!(app.field_line().unwrap().starts_with("Interval: updates every 1 s"));
        let Mode::EditDial { form, .. } = &mut app.mode else { panic!() };
        form.cursor = form.fields.iter().position(|f| f.key == "min").unwrap();
        app.preview.value = Some(25.0);
        assert_eq!(
            app.field_line().unwrap(),
            "Range: 0 → needle 0 %, 100 → 100 %; values outside are clamped · now 25 → 25 %"
        );
        let Mode::EditDial { form, .. } = &mut app.mode else { panic!() };
        form.cursor = form.fields.iter().position(|f| f.key == "easing").unwrap();
        press(&mut app, KeyCode::Right);
        assert!(app.field_line().unwrap().ends_with("(default preset)"));
        press(&mut app, KeyCode::Right);
        assert!(app.field_line().unwrap().ends_with("(smooth preset)"));
    }
}
