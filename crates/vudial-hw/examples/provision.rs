//! Register new dials on the bus, following the reference server: send
//! PROVISION_DEVICE, wait 1 s, rescan, read the device map; repeat until a
//! round adds no dial (at most 6 rounds). Then print each online dial's UID.
//! Changes hub state.
//!
//! Usage: cargo run -p vudial-hw --example provision

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use vudial_hw::{Hub, SerialTransport};

const MAX_ROUNDS: usize = 6;
const SETTLE: Duration = Duration::from_secs(1);
const RESCAN_RETRIES: usize = 3;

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
    let Some(path) = SerialTransport::find()?.into_iter().next() else {
        eprintln!("no hub with VID 0403 / PID 6015 attached");
        return Ok(());
    };
    println!("opening {path}");
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    let mut online = hub.online_dials()?;
    println!("before: online {online:?}");

    for round in 1..=MAX_ROUNDS {
        match hub.provision() {
            Ok(()) => println!("round {round}: provision: ok"),
            Err(e) => println!("round {round}: provision error: {e}"),
        }
        sleep(SETTLE);
        let start = Instant::now();
        let mut attempt = 0;
        loop {
            match hub.rescan_bus() {
                Ok(()) => break,
                Err(vudial_hw::Error::Timeout) if attempt < RESCAN_RETRIES => {
                    attempt += 1;
                    println!("round {round}: rescan timeout, retry {attempt} ({:.1} s since settle)", start.elapsed().as_secs_f32());
                    sleep(SETTLE);
                }
                Err(e) => return Err(e),
            }
        }
        println!("round {round}: rescan ok after {:.1} s", start.elapsed().as_secs_f32());
        let now = hub.online_dials()?;
        println!("round {round}: online {now:?}");
        let grew = now.len() > online.len();
        online = now;
        if !grew {
            break;
        }
    }

    for i in online {
        match hub.device_uid(i) {
            Ok(uid) => println!("dial {i}: uid {uid}"),
            Err(e) => println!("dial {i}: uid error: {e}"),
        }
    }
    Ok(())
}
