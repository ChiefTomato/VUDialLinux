//! Read-only hub probe: rescan, device map, UID and version info per dial.
//! Sends no value, backlight or e-ink commands.
//!
//! Usage: cargo run -p vudial-hw --example probe [DEVICE_PATH]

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

fn run() -> vudial_hw::Result<()> {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => {
            let found = SerialTransport::find()?;
            println!("hubs found: {found:?}");
            match found.into_iter().next() {
                Some(p) => p,
                None => {
                    eprintln!("no hub with VID 0403 / PID 6015 attached");
                    return Ok(());
                }
            }
        }
    };

    println!("opening {path}");
    let mut hub = Hub::new(SerialTransport::open(&path)?);

    hub.rescan_bus()?;
    println!("rescan: ok");

    let map = hub.devices_map()?;
    let slots: String = map.iter().map(|&on| if on { '1' } else { '0' }).collect();
    println!("device map ({} slots): {slots}", map.len());

    for (i, _) in map.iter().enumerate().filter(|(_, on)| **on) {
        let i = i as u8;
        println!("dial {i}:");
        match hub.device_uid(i) {
            Ok(uid) => println!("  uid:      {uid}"),
            Err(e) => println!("  uid:      error: {e}"),
        }
        for (name, r) in [
            ("build", hub.build_info(i)),
            ("firmware", hub.fw_info(i)),
            ("hardware", hub.hw_info(i)),
            ("protocol", hub.protocol_info(i)),
        ] {
            match r {
                Ok(s) => println!("  {name:<9} {s}"),
                Err(e) => println!("  {name:<9} error: {e}"),
            }
        }
    }
    Ok(())
}
