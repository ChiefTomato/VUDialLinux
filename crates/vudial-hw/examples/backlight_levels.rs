//! Single-channel backlight visibility: red, then green, then blue at
//! 20, 40, 60, 80, 120, 160, 255; each held 3 s, then 1 s off.
//! The needle marks the step: 10 % per step (20 → 10 %, ..., 255 → 70 %);
//! it goes to 0 % for 3 s before each colour.
//! On 2026-11-07 a single channel at 60 was not visible, at 255 it was.
//!
//! Usage: cargo run -p vudial-hw --example backlight_levels -- [INDEX]
//!
//! INDEX defaults to 1.

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use vudial_hw::{Hub, Rgbw, SerialTransport};

const LEVELS: [u8; 7] = [20, 40, 60, 80, 120, 160, 255];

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
    let index: u8 = std::env::args().nth(1).map(|s| s.parse()).transpose()?.unwrap_or(1);
    let path = SerialTransport::find()?.into_iter().next().ok_or("no hub attached")?;
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    println!("dial {index} on {path}, online {:?}", hub.online_dials()?);
    hub.set_backlight(index, Rgbw::OFF)?;
    sleep(Duration::from_secs(3));
    let t0 = Instant::now();

    for (name, ch) in [("red", 0), ("green", 1), ("blue", 2)] {
        hub.set_percent(index, 0)?;
        println!("{:6.1} s {name}: needle 0 %", t0.elapsed().as_secs_f32());
        sleep(Duration::from_secs(3));
        for (step, v) in (1u8..).zip(LEVELS) {
            hub.set_percent(index, step * 10)?;
            let mut c = [0u8; 3];
            c[ch] = v;
            let r = hub.set_backlight(index, Rgbw::new(c[0], c[1], c[2], 0));
            println!("{:6.1} s {name} {v:3} (needle {} %): {r:?}", t0.elapsed().as_secs_f32(), step * 10);
            sleep(Duration::from_secs(3));
            hub.set_backlight(index, Rgbw::OFF)?;
            sleep(Duration::from_secs(1));
        }
    }
    hub.set_percent(index, 0)?;
    println!("{:6.1} s done: needle 0 %, backlight off", t0.elapsed().as_secs_f32());
    Ok(())
}
