//! Which green level makes orange distinct from yellow? Step 1 is yellow
//! (255,255,0), steps 2-7 are orange candidates (255,G,0), G = 128, 96, 64,
//! 48, 32, 16. Before each step the backlight goes white for 2 s; the needle
//! marks the step (step N = N × 10 %). Each colour holds 4 s (covers easing).
//!
//! Usage: cargo run -p vudial-hw --example orange_sweep -- [INDEX]
//!
//! INDEX defaults to 0. Stop vudiald first (it owns the serial port).

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use vudial_hw::{Hub, Rgbw, SerialTransport};

const WHITE: Rgbw = Rgbw::new(255, 255, 255, 0);
const STEPS: [(&str, Rgbw); 7] = [
    ("yellow", Rgbw::new(255, 255, 0, 0)),
    ("orange", Rgbw::new(255, 128, 0, 0)),
    ("orange", Rgbw::new(255, 96, 0, 0)),
    ("orange", Rgbw::new(255, 64, 0, 0)),
    ("orange", Rgbw::new(255, 48, 0, 0)),
    ("orange", Rgbw::new(255, 32, 0, 0)),
    ("orange", Rgbw::new(255, 16, 0, 0)),
];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let index: u8 = std::env::args().nth(1).map(|s| s.parse()).transpose()?.unwrap_or(0);
    let path = SerialTransport::find()?.into_iter().next().ok_or("no hub attached")?;
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    if !hub.online_dials()?.contains(&index) {
        return Err(format!("dial {index} not online").into());
    }
    println!("dial {index} on {path}; starting in 10 s");
    hub.set_percent(index, 0)?;
    hub.set_backlight(index, Rgbw::OFF)?;
    sleep(Duration::from_secs(10));
    let t0 = Instant::now();
    let ts = || format!("{:6.1} s", t0.elapsed().as_secs_f32());

    for (n, (name, c)) in STEPS.into_iter().enumerate() {
        let step = n as u8 + 1;
        hub.set_backlight(index, WHITE)?;
        println!("{} white", ts());
        sleep(Duration::from_secs(2));
        hub.set_percent(index, step * 10)?;
        hub.set_backlight(index, c)?;
        println!("{} step {step} (needle {} %): {name} {},{},{}", ts(), step * 10, c.r, c.g, c.b);
        sleep(Duration::from_secs(4));
    }
    hub.set_percent(index, 0)?;
    hub.set_backlight(index, Rgbw::OFF)?;
    println!("{} done: needle 0 %, backlight off", ts());
    Ok(())
}
