//! vudial-tui: shows live dial state from the vudiald status file and
//! edits the config. Never opens the serial port; vudiald picks up saved
//! changes by watching the config file.
//!
//! Usage: vudial-tui [--config PATH]

mod app;
mod form;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use vudial_core::fs;

use app::{App, Paths};

/// Status file re-read interval.
const REFRESH: Duration = Duration::from_secs(1);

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
            "--config" => config = Some(std::path::absolute(args.next().ok_or("--config needs a path")?)?),
            "-h" | "--help" => {
                println!("usage: vudial-tui [--config PATH]");
                std::process::exit(0);
            }
            _ => return Err(format!("unknown argument: {a}").into()),
        }
    }
    Ok(config)
}

fn run() -> Result<(), BoxError> {
    let config = match parse_args()? {
        Some(p) => p,
        None => fs::config_path()?,
    };
    let paths = Paths { config, status: fs::status_path()?, request: fs::provision_request_path()? };
    let mut app = App::new(paths, form::Suggestions::from_system());

    ratatui::run(|terminal| -> Result<(), BoxError> {
        let mut last_refresh = Instant::now();
        while !app.quit {
            terminal.draw(|f| ui::draw(f, &app))?;
            let wait = REFRESH.saturating_sub(last_refresh.elapsed());
            if event::poll(wait)?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                app.key(k);
            }
            if last_refresh.elapsed() >= REFRESH {
                app.refresh_status();
                app.update_preview(true);
                last_refresh = Instant::now();
            }
        }
        Ok(())
    })
}
