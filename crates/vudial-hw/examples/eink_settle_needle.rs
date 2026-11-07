//! E-ink settle time with a dense image, needle only (no backlight).
//! Per trial: needle 0 %, wait 3 s, upload a black image with N white bars
//! (N = trial), wait the delay, needle 80 %, hold 5 s.
//! Delays: 0 (control), 0.2, 0.25, 0.3, 0.35, 0.5 s (control).
//! The sparse image settled between 0.2 and 0.3 s (2026-11-07).
//! Overwrites the face of the dial.
//!
//! Usage: cargo run -p vudial-hw --example eink_settle_needle -- [INDEX]
//!
//! INDEX defaults to the last online dial.

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use image::{GrayImage, Luma};
use vudial_hw::eink::{self, HEIGHT, WIDTH};
use vudial_hw::{Hub, SerialTransport};

const DELAYS: [f32; 6] = [0.0, 0.2, 0.25, 0.3, 0.35, 0.5];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Black image with `n` white bars of 6 px, 10 px apart, from the left.
fn bars(n: u32) -> GrayImage {
    GrayImage::from_fn(WIDTH, HEIGHT, |x, _| Luma([if x / 10 < n && x % 10 < 6 { 255 } else { 0 }]))
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let index: Option<u8> = std::env::args().nth(1).map(|s| s.parse()).transpose()?;
    let path = SerialTransport::find()?.into_iter().next().ok_or("no hub attached")?;
    // No hold-back: this test measures the raw behaviour.
    let mut hub = Hub::new(SerialTransport::open(&path)?).with_eink_settle(Duration::ZERO);
    hub.rescan_bus()?;
    let online = hub.online_dials()?;
    let index = index.or(online.last().copied()).ok_or("no dial online")?;
    println!("dial {index} on {path}");
    let t0 = Instant::now();
    let ts = || format!("{:6.1} s", t0.elapsed().as_secs_f32());

    for (n, delay) in (1u32..).zip(DELAYS) {
        hub.set_percent(index, 0)?;
        sleep(Duration::from_secs(3));
        let packed = eink::pack(&bars(n))?;
        let up = Instant::now();
        hub.upload_image(index, &packed)?;
        println!("{} trial {n} ({n} bars): upload ok ({:.1} s)", ts(), up.elapsed().as_secs_f32());
        sleep(Duration::from_secs_f32(delay));
        let r = hub.set_percent(index, 80);
        println!("{} trial {n}: delay {delay:.2} s → needle 80 % {r:?}", ts());
        sleep(Duration::from_secs(5));
    }
    hub.set_percent(index, 0)?;
    println!("{} done: needle 0 %", ts());
    Ok(())
}
