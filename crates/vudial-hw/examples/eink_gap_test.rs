//! E-ink request-gap and chunk-delay test on one dial. Uploads the
//! orientation pattern (2 px border, diagonal, top-left 30x30 block,
//! bottom-right 12x12 block) plus N bars along the bottom for trial N, for
//! each (request gap, chunk delay) pair, and holds each image for
//! inspection. Reports reply errors and upload time per trial. Overwrites
//! the dial's face; no needle or backlight commands.
//!
//! Usage: cargo run -p vudial-hw --example eink_gap_test -- [INDEX [HOLD_S [TRIALS]]]
//!
//! INDEX defaults to 5, HOLD_S to 10, TRIALS (first N of the table) to 8.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use image::{GrayImage, Luma};
use vudial_hw::eink::{self, HEIGHT, WIDTH};
use vudial_hw::{Hub, SerialTransport};

/// (request gap ms, chunk delay ms), from the current defaults downwards.
const TRIALS: [(u64, u64); 8] = [
    (20, 200),
    (20, 100),
    (20, 50),
    (20, 0),
    (0, 200),
    (0, 100),
    (0, 50),
    (0, 0),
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

/// White background, black marks; `bars` bars (6x20 px, 12 px pitch)
/// along the bottom starting at x = 50.
fn pattern(bars: u32) -> GrayImage {
    GrayImage::from_fn(WIDTH, HEIGHT, |x, y| {
        let border = x < 2 || y < 2 || x >= WIDTH - 2 || y >= HEIGHT - 2;
        let diagonal = (x * HEIGHT).abs_diff(y * WIDTH) < 2 * HEIGHT;
        let block = (6..36).contains(&x) && (6..36).contains(&y);
        let small = (WIDTH - 18..WIDTH - 6).contains(&x) && (HEIGHT - 18..HEIGHT - 6).contains(&y);
        let bar = (HEIGHT - 30..HEIGHT - 10).contains(&y)
            && x >= 50
            && (x - 50) % 12 < 6
            && (x - 50) / 12 < bars;
        Luma([if border || diagonal || block || small || bar { 0 } else { 255 }])
    })
}

fn now() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{:02}:{:02}:{:02}Z", s / 3600 % 24, s / 60 % 60, s % 60)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let index: u8 = args.next().map(|s| s.parse()).transpose()?.unwrap_or(5);
    let hold = Duration::from_secs(args.next().map(|s| s.parse()).transpose()?.unwrap_or(10));
    let count: usize = args.next().map(|s| s.parse()).transpose()?.unwrap_or(TRIALS.len());

    let Some(path) = SerialTransport::find()?.into_iter().next() else {
        return Err("no hub with VID 0403 / PID 6015 attached".into());
    };
    println!("opening {path}");
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    let online = hub.online_dials()?;
    if !online.contains(&index) {
        return Err(format!("dial {index} not online ({online:?})").into());
    }
    println!("dial {index}: uid {}; hold {} s", hub.device_uid(index)?, hold.as_secs());

    for (n, &(gap, delay)) in TRIALS.iter().take(count).enumerate() {
        let trial = n + 1;
        let packed = eink::pack(&pattern(trial as u32))?;
        let mut h = Hub::new(hub.into_inner())
            .with_request_gap(Duration::from_millis(gap))
            .with_chunk_delay(Duration::from_millis(delay));
        let t0 = Instant::now();
        let r = h.upload_image(index, &packed);
        let took = t0.elapsed().as_secs_f64();
        let result = match &r {
            Ok(()) => "ok".to_string(),
            Err(e) => format!("FAILED: {e}"),
        };
        println!(
            "{} trial {trial}: gap {gap:>3} ms, chunk delay {delay:>3} ms: {result} ({took:.2} s), {trial} bars expected",
            now()
        );
        hub = h;
        std::thread::sleep(hold);
    }
    println!("{} done", now());
    Ok(())
}
