//! Manual dial-operation test on every online dial: needle sweep, backlight
//! cycle, easing read / write-back / read. Leaves needles at 0 and backlights
//! off. Sends no calibration or power commands.
//!
//! Usage: cargo run -p vudial-hw --example dial_ops [DEVICE_PATH]

use std::process::ExitCode;
use std::thread::sleep;
use std::time::Duration;

use vudial_hw::{Hub, Rgbw, SerialTransport, Transport};

const STEP_DELAY: Duration = Duration::from_millis(1500);

fn main() -> ExitCode {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => match SerialTransport::find() {
            Ok(found) => match found.into_iter().next() {
                Some(p) => p,
                None => {
                    eprintln!("no hub with VID 0403 / PID 6015 attached");
                    return ExitCode::FAILURE;
                }
            },
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        },
    };

    println!("opening {path}");
    let mut hub = match SerialTransport::open(&path) {
        Ok(t) => Hub::new(t),
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let dials = match hub.rescan_bus().and_then(|()| hub.online_dials()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("online dials: {dials:?}");

    let result = run(&mut hub, &dials);

    // Restore a neutral state even after a failure.
    for &i in &dials {
        if let Err(e) = hub.set_percent(i, 0).and_then(|()| hub.set_backlight(i, Rgbw::OFF)) {
            eprintln!("dial {i}: restore failed: {e}");
        }
    }

    match result {
        Ok(()) => {
            println!("done: needles at 0, backlights off");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run<T: Transport>(hub: &mut Hub<T>, dials: &[u8]) -> vudial_hw::Result<()> {
    for &i in dials {
        println!("dial {i}:");

        for pct in [0, 50, 100, 0] {
            hub.set_percent(i, pct)?;
            println!("  percent {pct}: ok");
            sleep(STEP_DELAY);
        }

        for (name, c) in [
            ("red", Rgbw::new(255, 0, 0, 0)),
            ("green", Rgbw::new(0, 255, 0, 0)),
            ("blue", Rgbw::new(0, 0, 255, 0)),
            ("white", Rgbw::new(255, 255, 255, 0)), // RGB: W has no visible effect
            ("off", Rgbw::OFF),
        ] {
            hub.set_backlight(i, c)?;
            println!("  backlight {name}: ok");
            sleep(STEP_DELAY);
        }

        let before = hub.easing_config(i)?;
        println!("  easing read:  {before:?}");
        hub.set_easing_config(i, before)?;
        let after = hub.easing_config(i)?;
        println!("  easing after write-back: {after:?}");
        if after != before {
            println!("  WARNING: easing config changed after write-back");
        }
    }

    if dials.len() > 1 {
        let all: Vec<(u8, u8)> = dials.iter().map(|&i| (i, 50)).collect();
        hub.set_percent_multiple(&all)?;
        println!("percent multiple 50 on all: ok");
        sleep(STEP_DELAY);
    }
    Ok(())
}
