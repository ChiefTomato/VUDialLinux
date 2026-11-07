//! Are commands dropped right after opening the port or a rescan?
//! On 2026-11-07 dial 0 acknowledged a needle sweep sent right after port
//! open + rescan but did not follow it.
//!
//! 3 rounds of 5 trials on one dial; each trial is a needle sweep
//! 0 → 50 → 100 → 0 % (1.5 s per step, 2.5 s after the last, then 3 s pause):
//! a. reopen the port, sweep at once (no rescan)
//! b. rescan, sweep at once
//! c. rescan, wait 1 s, sweep
//! d. rescan, wait 3 s, sweep
//! e. control: no reopen, no rescan
//!
//! Usage: cargo run -p vudial-hw --example rescan_settle -- [INDEX]
//!
//! INDEX defaults to 0.

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use vudial_hw::{Hub, SerialTransport};

const STEP: Duration = Duration::from_millis(1500);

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
    let open = || -> vudial_hw::Result<Hub<SerialTransport>> { Ok(Hub::new(SerialTransport::open(&path)?)) };
    let mut hub = open()?;
    hub.rescan_bus()?;
    println!("dial {index} on {path}, online {:?}", hub.online_dials()?);
    hub.set_percent(index, 0)?;
    sleep(Duration::from_secs(3));
    let t0 = Instant::now();
    let ts = || format!("{:6.1} s", t0.elapsed().as_secs_f32());

    for round in 1..=3 {
        for trial in ['a', 'b', 'c', 'd', 'e'] {
            match trial {
                'a' => {
                    drop(hub);
                    hub = open()?;
                    println!("{} round {round} {trial}: port reopened", ts());
                }
                'b' | 'c' | 'd' => {
                    let t = Instant::now();
                    let r = hub.rescan_bus();
                    println!("{} round {round} {trial}: rescan {r:?} ({} ms)", ts(), t.elapsed().as_millis());
                    let wait = match trial {
                        'c' => 1,
                        'd' => 3,
                        _ => 0,
                    };
                    sleep(Duration::from_secs(wait));
                }
                _ => println!("{} round {round} {trial}: control", ts()),
            }
            let mut results = Vec::new();
            for pct in [0, 50, 100, 0] {
                results.push(format!("{pct}:{:?}", hub.set_percent(index, pct)));
                sleep(STEP);
            }
            println!("{} round {round} {trial}: sweep {}", ts(), results.join(" "));
            sleep(Duration::from_secs(4));
        }
    }
    println!("{} done", ts());
    Ok(())
}
