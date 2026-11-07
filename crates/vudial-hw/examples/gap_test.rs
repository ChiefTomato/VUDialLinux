//! Request-gap test for set commands. Sends SET_DIAL_PERC_SINGLE (0x03),
//! SET_RGB_BACKLIGHT (0x13), SET_DIAL_PERC_MULTIPLE (0x04) and a mixed
//! 0x03 + 0x13 sequence to all online dials with a fixed gap between
//! requests, and counts requests that got no reply within 1.5 s.
//! Ends with all needles at 0 % and backlights off.
//!
//! Usage: cargo run -p vudial-hw --example gap_test -- [ROUNDS [GAP_MS]]
//!
//! ROUNDS defaults to 10, GAP_MS to 0. The gap is slept by this example
//! before each request (not counted in the request time): the hub's own
//! request gap is skipped for set commands (`hub::gap_free`), so
//! `Hub::with_request_gap` would have no effect here.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use vudial_hw::{Error, Hub, Rgbw, SerialTransport};

const TIMEOUT: Duration = Duration::from_millis(1500);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Default)]
struct Tally {
    sent: usize,
    lost: Vec<String>,
    other: Vec<String>,
    total: Duration,
}

impl Tally {
    fn record(&mut self, label: String, r: vudial_hw::Result<()>, took: Duration) {
        self.sent += 1;
        self.total += took;
        match r {
            Ok(()) => {}
            Err(Error::Timeout) => self.lost.push(label),
            Err(e) => self.other.push(format!("{label}: {e}")),
        }
    }

    fn report(&self, name: &str) {
        let avg = self.total.as_secs_f64() * 1000.0 / self.sent.max(1) as f64;
        println!(
            "{name}: {}/{} lost, {} other errors, avg {avg:.0} ms/request",
            self.lost.len(),
            self.sent,
            self.other.len()
        );
        if !self.lost.is_empty() {
            println!("  lost: {}", self.lost.join(", "));
        }
        for e in &self.other {
            println!("  error: {e}");
        }
    }
}

/// Sleep `gap`, then run `f` and time it.
fn timed<F: FnOnce() -> vudial_hw::Result<()>>(gap: Duration, f: F) -> (vudial_hw::Result<()>, Duration) {
    std::thread::sleep(gap);
    let t = Instant::now();
    let r = f();
    (r, t.elapsed())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let rounds: usize = args.next().map(|s| s.parse()).transpose()?.unwrap_or(10);
    let gap = Duration::from_millis(args.next().map(|s| s.parse()).transpose()?.unwrap_or(0));

    let Some(path) = SerialTransport::find()?.into_iter().next() else {
        eprintln!("no hub with VID 0403 / PID 6015 attached");
        return Ok(());
    };
    println!("opening {path}");
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    let dials = hub.online_dials()?;
    println!("online: {dials:?}; rounds {rounds}, gap {} ms", gap.as_millis());
    if dials.is_empty() {
        return Err("no dial online".into());
    }
    let mut hub = Hub::new(hub.into_inner()).with_timeout(TIMEOUT);

    let percent = |round: usize| if round.is_multiple_of(2) { 25 } else { 75 };
    let color = |round: usize| match round % 3 {
        0 => Rgbw::new(40, 0, 0, 0),
        1 => Rgbw::new(0, 40, 0, 0),
        _ => Rgbw::new(0, 0, 40, 0),
    };

    let mut t = Tally::default();
    for round in 0..rounds {
        for &i in &dials {
            let (r, d) = timed(gap, || hub.set_percent(i, percent(round)));
            t.record(format!("r{round}/d{i}"), r, d);
        }
    }
    t.report("0x03 per dial");

    let mut t = Tally::default();
    for round in 0..rounds {
        for &i in &dials {
            let (r, d) = timed(gap, || hub.set_backlight(i, color(round)));
            t.record(format!("r{round}/d{i}"), r, d);
        }
    }
    t.report("0x13 per dial");

    let mut t = Tally::default();
    for round in 0..rounds {
        let values: Vec<(u8, u8)> = dials.iter().map(|&i| (i, percent(round + 1))).collect();
        let (r, d) = timed(gap, || hub.set_percent_multiple(&values));
        t.record(format!("r{round}"), r, d);
    }
    t.report("0x04 all dials");

    let mut t = Tally::default();
    for round in 0..rounds {
        for &i in &dials {
            let (r, d) = timed(gap, || hub.set_percent(i, percent(round)));
            t.record(format!("r{round}/d{i}/val"), r, d);
            let (r, d) = timed(gap, || hub.set_backlight(i, color(round)));
            t.record(format!("r{round}/d{i}/bl"), r, d);
        }
    }
    t.report("0x03+0x13 per dial");

    for &i in &dials {
        hub.set_percent(i, 0)?;
        hub.set_backlight(i, Rgbw::OFF)?;
    }
    println!("reset: needles 0 %, backlights off");
    Ok(())
}
