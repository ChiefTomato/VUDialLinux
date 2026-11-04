//! Render a face and either save it as PNG or upload it to the first online
//! dial. Uploading overwrites the current face.
//!
//! Usage:
//!   cargo run -p vudial-core --example face -- [--png OUT] [LABEL [UNIT [MIN MAX]]]
//!   cargo run -p vudial-core --example face -- [--png OUT] --image PATH
//!
//! Defaults: LABEL "CPU", UNIT "%", range 0–100.

use std::path::PathBuf;
use std::process::ExitCode;

use vudial_core::config::{Face, Range};
use vudial_core::face;
use vudial_hw::{Hub, SerialTransport, eink};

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
    let mut png: Option<PathBuf> = None;
    let mut image: Option<PathBuf> = None;
    let mut rest = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--png" => png = Some(args.next().ok_or("--png needs a path")?.into()),
            "--image" => image = Some(args.next().ok_or("--image needs a path")?.into()),
            _ => rest.push(a),
        }
    }

    let range = match (rest.get(2), rest.get(3)) {
        (Some(min), Some(max)) => Range { min: min.parse()?, max: max.parse()? },
        _ => Range::default(),
    };
    let spec = match image {
        Some(path) => Face::Image { path },
        None => Face::Generated {
            label: rest.first().cloned().unwrap_or_else(|| "CPU".into()),
            unit: rest.get(1).cloned().unwrap_or_else(|| "%".into()),
        },
    };
    println!("face: {spec:?}, range {} – {}", range.min, range.max);
    let img = face::render(&spec, &range)?;

    if let Some(out) = png {
        img.save(&out)?;
        println!("saved {}", out.display());
        return Ok(());
    }

    let packed = eink::pack(&img)?;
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
    hub.upload_image(index, &packed)?;
    println!("upload + show: ok");
    Ok(())
}
