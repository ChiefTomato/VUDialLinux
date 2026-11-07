//! TUI state and key handling, independent of the terminal.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vudial_core::config::{DEFAULT_INTERVAL_MS, DialConfig, Source};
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
    EditDial { uid: String, form: Form },
    EditDaemon { form: Form },
    Confirm { action: Action, prompt: String },
}

pub enum Action {
    Provision,
    Remove(String),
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
                Err(e) => p.error = e.to_string(),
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
                Err(e) => p.error = e.to_string(),
            }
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

    pub fn key(&mut self, k: KeyEvent) {
        let mode = std::mem::replace(&mut self.mode, Mode::List);
        self.mode = match mode {
            Mode::List => self.key_list(k),
            Mode::EditDial { uid, form } => self.key_dial(k, uid, form),
            Mode::EditDaemon { form } => self.key_daemon(k, form),
            Mode::Confirm { action, prompt } => self.key_confirm(k, action, prompt),
        };
        self.update_preview(false);
    }

    fn key_list(&mut self, k: KeyEvent) -> Mode {
        let n = self.rows().len();
        match k.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.selected = (self.selected + 1) % n,
            KeyCode::Up | KeyCode::Char('k') if n > 0 => self.selected = (self.selected + n - 1) % n,
            KeyCode::Enter | KeyCode::Char('e') => {
                if let Some(uid) = self.selected_uid() {
                    let cfg = self.config.dials.get(&uid).cloned().unwrap_or_else(|| {
                        let mut c = DialConfig::new(Source::Cpu {});
                        c.interval_ms = DEFAULT_INTERVAL_MS.max(self.config.daemon.min_interval_ms);
                        c
                    });
                    return Mode::EditDial { form: form::dial_form(&cfg, &self.suggestions), uid };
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
            KeyCode::Char('r') => self.reload_config(),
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

    fn key_dial(&mut self, k: KeyEvent, uid: String, mut form: Form) -> Mode {
        match k.code {
            KeyCode::Esc => {
                self.message = "edit cancelled".into();
                Mode::List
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
                    Mode::EditDial { uid, form }
                }
            },
            _ => {
                Self::edit_form(&mut form, k);
                Mode::EditDial { uid, form }
            }
        }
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
                        Ok(()) => self.message = format!("dial {uid} removed from config"),
                        Err(e) => self.message = format!("not removed: {e}"),
                    },
                    Action::Provision => self.request_provision(),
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
        let mut c = load_config(&self.paths.config).map_err(|e| format!("config on disk: {e}"))?;
        change(&mut c);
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
        assert!(line.starts_with("Source: unavailable"), "{line}");
        assert!(line.ends_with("unit °C, example range 20–90"), "{line}");
    }
}
