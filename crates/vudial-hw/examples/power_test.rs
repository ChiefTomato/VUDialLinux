//! DIAL_POWER (0x0A) behaviour on all online dials, and whether a rescan is
//! needed after power-on. Every result is printed; failures do not abort.
//!
//! Phases (hold 5 s each for observation):
//! 1. baseline: all needles 50 %, green
//! 2. power off: map read
//! 3. power on, 2 s wait, map read (no rescan), all needles 80 %, blue
//! 4. rescan, map read, all needles 20 %, red
//! 5. park: 0 %, off
//!
//! Usage: cargo run -p vudial-hw --example power_test

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use vudial_hw::{Hub, Rgbw, SerialTransport, Transport};

const HOLD: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn set_all<T: Transport>(hub: &mut Hub<T>, dials: &[u8], pct: u8, c: Rgbw, ts: &dyn Fn() -> String) {
    for &i in dials {
        let r1 = hub.set_percent(i, pct);
        let r2 = hub.set_backlight(i, c);
        println!("{}   dial {i}: needle {pct} % {r1:?}, backlight {r2:?}", ts());
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let path = SerialTransport::find()?.into_iter().next().ok_or("no hub attached")?;
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    let dials = hub.online_dials()?;
    println!("online dials on {path}: {dials:?}");
    let t0 = Instant::now();
    let ts = || format!("{:6.1} s", t0.elapsed().as_secs_f32());

    println!("{} phase 1: baseline 50 %, green", ts());
    set_all(&mut hub, &dials, 50, Rgbw::new(0, 60, 0, 0), &ts);
    sleep(HOLD);

    println!("{} phase 2: power off → {:?}", ts(), hub.set_dial_power(false));
    println!("{}   map: {:?}", ts(), hub.online_dials());
    sleep(HOLD);

    println!("{} phase 3: power on → {:?}", ts(), hub.set_dial_power(true));
    sleep(Duration::from_secs(2));
    println!("{}   map (no rescan): {:?}", ts(), hub.online_dials());
    set_all(&mut hub, &dials, 80, Rgbw::new(0, 0, 60, 0), &ts);
    sleep(HOLD);

    println!("{} phase 4: rescan → {:?}", ts(), hub.rescan_bus());
    println!("{}   map: {:?}", ts(), hub.online_dials());
    set_all(&mut hub, &dials, 20, Rgbw::new(60, 0, 0, 0), &ts);
    sleep(HOLD);

    println!("{} phase 5: park", ts());
    set_all(&mut hub, &dials, 0, Rgbw::OFF, &ts);
    Ok(())
}
