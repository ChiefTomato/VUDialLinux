//! E-ink hold-back settle time: after SHOW_IMG, how long until set commands
//! to the same dial execute? For each image kind and delay, upload a face,
//! wait the delay, set the needle to 80 % and a backlight colour unique to
//! the delay, hold 5 s for observation. Each trial starts from needle 0 %
//! and backlight off.
//!
//! Image kinds: sparse (white with N black bars), dense (black with N white
//! bars); N = trial number. Delays → colour: 0 s yellow (control, failed on
//! 2026-11-05), 0.1 s cyan, 0.2 s magenta, 0.3 s white, 0.4 s orange,
//! 0.5 s purple. Every colour has at least two channels or one at 255: a
//! single channel at 60 is not visible (2026-11-07). Overwrites the face of
//! the dial.
//!
//! Usage: cargo run -p vudial-hw --example eink_settle_sweep -- [INDEX]
//!
//! INDEX defaults to the last online dial.

use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use image::{GrayImage, Luma};
use vudial_hw::eink::{self, HEIGHT, WIDTH};
use vudial_hw::{Hub, Rgbw, SerialTransport};

const DELAYS: [(f32, &str, Rgbw); 6] = [
    (0.0, "yellow", Rgbw::new(120, 120, 0, 0)),
    (0.1, "cyan", Rgbw::new(0, 120, 120, 0)),
    (0.2, "magenta", Rgbw::new(120, 0, 120, 0)),
    (0.3, "white", Rgbw::new(120, 120, 120, 0)),
    (0.4, "orange", Rgbw::new(255, 128, 0, 0)),
    (0.5, "purple", Rgbw::new(128, 0, 255, 0)),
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

/// `n` bars of 6 px, 10 px apart, from the left; `dense` inverts the image.
fn bars(n: u32, dense: bool) -> GrayImage {
    let (bg, fg) = if dense { (0, 255) } else { (255, 0) };
    GrayImage::from_fn(WIDTH, HEIGHT, |x, _| {
        let bar = x / 10 < n && x % 10 < 6;
        Luma([if bar { fg } else { bg }])
    })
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

    let mut n = 0;
    for (kind, dense) in [("sparse", false), ("dense", true)] {
        for (delay, name, color) in DELAYS {
            n += 1;
            hub.set_percent(index, 0)?;
            hub.set_backlight(index, Rgbw::OFF)?;
            sleep(Duration::from_secs(2));
            let packed = eink::pack(&bars(n, dense))?;
            let up = Instant::now();
            hub.upload_image(index, &packed)?;
            println!("{} trial {n:2} ({kind}, {n} bars): upload ok ({:.1} s)", ts(), up.elapsed().as_secs_f32());
            sleep(Duration::from_secs_f32(delay));
            let r1 = hub.set_percent(index, 80);
            let r2 = hub.set_backlight(index, color);
            println!("{} trial {n:2}: delay {delay:.1} s → needle 80 % {r1:?}, {name} {r2:?}", ts());
            sleep(Duration::from_secs(5));
        }
    }
    hub.set_percent(index, 0)?;
    hub.set_backlight(index, Rgbw::OFF)?;
    println!("{} done: needle 0 %, backlight off", ts());
    Ok(())
}
