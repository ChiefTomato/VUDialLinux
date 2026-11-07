//! Are set commands lost while a dial's e-ink refreshes? For each delay,
//! upload a face, wait the delay, then set the needle to 80 % and the
//! backlight to a colour unique to that trial; hold 5 s for observation.
//! Each trial starts from needle 0 % and backlight off.
//!
//! Trials (delay after SHOW_IMG → colour): 0 s red, 0.5 s green, 1 s blue,
//! 2 s white, 3 s yellow. Overwrites the face of the dial.
//!
//! Usage: cargo run -p vudial-hw --example eink_then_set -- [INDEX]
//!
//! INDEX defaults to the last online dial.

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use image::{GrayImage, Luma};
use vudial_hw::eink::{self, HEIGHT, WIDTH};
use vudial_hw::{Hub, Rgbw, SerialTransport};

const TRIALS: [(f32, &str, Rgbw); 5] = [
    (0.0, "red", Rgbw::new(60, 0, 0, 0)),
    (0.5, "green", Rgbw::new(0, 60, 0, 0)),
    (1.0, "blue", Rgbw::new(0, 0, 60, 0)),
    (2.0, "white", Rgbw::new(60, 60, 60, 0)), // RGB: W has no visible effect
    (3.0, "yellow", Rgbw::new(60, 60, 0, 0)),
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

/// Vertical stripes; `phase` shifts them so every upload changes the panel.
fn stripes(phase: u32) -> GrayImage {
    GrayImage::from_fn(WIDTH, HEIGHT, |x, _| Luma([if (x / 20 + phase).is_multiple_of(2) { 0 } else { 255 }]))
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

    for (n, (delay, name, color)) in TRIALS.into_iter().enumerate() {
        hub.set_percent(index, 0)?;
        hub.set_backlight(index, Rgbw::OFF)?;
        sleep(Duration::from_secs(2));
        let packed = eink::pack(&stripes(n as u32))?;
        let up = Instant::now();
        hub.upload_image(index, &packed)?;
        println!("{} trial {}: upload ok ({:.1} s)", ts(), n + 1, up.elapsed().as_secs_f32());
        sleep(Duration::from_secs_f32(delay));
        let r1 = hub.set_percent(index, 80);
        let r2 = hub.set_backlight(index, color);
        println!("{} trial {}: delay {delay} s → needle 80 % {r1:?}, {name} {r2:?}", ts(), n + 1);
        sleep(Duration::from_secs(5));
    }
    hub.set_percent(index, 0)?;
    hub.set_backlight(index, Rgbw::OFF)?;
    println!("{} done: needle 0 %, backlight off", ts());
    Ok(())
}
