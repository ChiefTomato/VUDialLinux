//! Set one dial's needle to a percentage and leave it there. Sends only
//! RESCAN_BUS, GET_DEVICES_MAP and SET_DIAL_PERC_SINGLE; backlight, e-ink
//! face and easing are not touched.
//!
//! Usage: cargo run -p vudial-hw --example needle -- PERCENT [INDEX]
//!
//! INDEX defaults to the first online dial.

use std::process::ExitCode;

use vudial_hw::{Hub, SerialTransport};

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
    let mut args = std::env::args().skip(1);
    let percent: u8 = args.next().ok_or("usage: needle PERCENT [INDEX]")?.parse()?;
    let index: Option<u8> = args.next().map(|s| s.parse()).transpose()?;

    let Some(path) = SerialTransport::find()?.into_iter().next() else {
        eprintln!("no hub with VID 0403 / PID 6015 attached");
        return Ok(());
    };
    println!("opening {path}");
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    let online = hub.online_dials()?;
    let index = match index {
        Some(i) if online.contains(&i) => i,
        Some(i) => return Err(format!("dial {i} is not online (online: {online:?})").into()),
        None => *online.first().ok_or("no dial online")?,
    };
    hub.set_percent(index, percent)?;
    println!("dial {index}: {percent} %: ok");
    Ok(())
}
