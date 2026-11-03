//! Manual e-ink test on dial 0. Without an image argument a generated
//! orientation pattern is shown: 2 px border, diagonal from top-left to
//! bottom-right, filled 30x30 block in the top-left corner, filled 12x12
//! block in the bottom-right corner.
//! Overwrites the current face.
//!
//! Usage: cargo run -p vudial-hw --example eink [IMAGE_PATH]

use std::process::ExitCode;
use std::time::Instant;

use image::{GrayImage, Luma};
use vudial_hw::eink::{self, HEIGHT, WIDTH};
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

/// White background, black marks.
fn pattern() -> GrayImage {
    GrayImage::from_fn(WIDTH, HEIGHT, |x, y| {
        let border = x < 2 || y < 2 || x >= WIDTH - 2 || y >= HEIGHT - 2;
        let diagonal = (x * HEIGHT).abs_diff(y * WIDTH) < 2 * HEIGHT;
        let block = (6..36).contains(&x) && (6..36).contains(&y);
        let small = (WIDTH - 18..WIDTH - 6).contains(&x) && (HEIGHT - 18..HEIGHT - 6).contains(&y);
        Luma([if border || diagonal || block || small { 0 } else { 255 }])
    })
}

fn run() -> vudial_hw::Result<()> {
    let packed = match std::env::args().nth(1) {
        Some(path) => {
            println!("image: {path}");
            eink::load(&path)?
        }
        None => {
            println!("image: generated orientation pattern");
            eink::pack(&pattern())?
        }
    };

    let Some(path) = SerialTransport::find()?.into_iter().next() else {
        eprintln!("no hub with VID 0403 / PID 6015 attached");
        return Ok(());
    };
    println!("opening {path}");
    let mut hub = Hub::new(SerialTransport::open(&path)?);
    hub.rescan_bus()?;
    let Some(&index) = hub.online_dials()?.first() else {
        eprintln!("no dial online");
        return Ok(());
    };

    println!("uploading to dial {index}");
    let start = Instant::now();
    hub.upload_image(index, &packed)?;
    println!("upload + show: ok ({:.1} s)", start.elapsed().as_secs_f32());
    Ok(())
}
