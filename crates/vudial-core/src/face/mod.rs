//! E-ink dial faces: 200x144 grayscale images, white background, black ink.
//!
//! The result is packed for the panel by `vudial_hw::eink::pack` (a pixel
//! brighter than 127 is 1). This crate does not depend on vudial-hw, so the
//! panel size is repeated here; a test checks both stay equal.
//!
//! Generated layout: label at the top, a scale arc with 11 ticks (major at
//! 0/50/100 %), range min/max below the arc ends, unit at the bottom centre.
//! The arc is centred on the needle pivot, below the bottom edge. Pivot,
//! sweep and tick radii are derived from the vendor face
//! `References/blank.png` (tick lines fitted, residual < 1 px).

mod font;

use std::path::Path;

use image::imageops::FilterType;
use image::{GrayImage, Luma};

use crate::config::{Face, Range};
use crate::error::Result;
use font::{ADVANCE, GLYPH_H, GLYPH_W, text_width};

pub const WIDTH: u32 = 200;
pub const HEIGHT: u32 = 144;

pub const WHITE: u8 = 255;
pub const BLACK: u8 = 0;

/// Needle pivot, in panel pixels. Below the bottom edge.
pub const PIVOT_X: f64 = 99.5;
pub const PIVOT_Y: f64 = 224.0;
/// Half of the needle sweep, measured from vertical.
pub const HALF_SWEEP_DEG: f64 = 40.6;
/// Inner radius of the scale arc.
pub const ARC_R: f64 = 136.0;
const MAJOR_TICK: f64 = 15.0;
const MINOR_TICK: f64 = 7.0;
const TICKS: u32 = 10;
const STROKE: u32 = 2;

const MARGIN: u32 = 4;
const LABEL_Y: u32 = 36;
const LABEL_MAX_SCALE: u32 = 3;
const UNIT_Y: u32 = 128;
const UNIT_MAX_SCALE: u32 = 2;
/// Top of the min/max labels, below the arc ends.
const END_LABEL_Y: u32 = 126;
const END_LABEL_MAX_SCALE: u32 = 2;
const END_LABEL_MAX_W: u32 = 64;

/// Render the face described by `face` for a dial with `range`.
pub fn render(face: &Face, range: &Range) -> Result<GrayImage> {
    match face {
        Face::Generated { label, unit } => Ok(generated(label, unit, range)),
        Face::Image { path } => load_image(path),
    }
}

/// Decode a PNG or JPEG file and scale/crop it to fill 200x144.
pub fn load_image(path: &Path) -> Result<GrayImage> {
    let img = image::open(path)?;
    let img = if img.width() == WIDTH && img.height() == HEIGHT {
        img
    } else {
        img.resize_to_fill(WIDTH, HEIGHT, FilterType::Lanczos3)
    };
    Ok(img.to_luma8())
}

/// Draw a generated face: label, scale arc with ticks, range ends, unit.
pub fn generated(label: &str, unit: &str, range: &Range) -> GrayImage {
    let mut img = GrayImage::from_pixel(WIDTH, HEIGHT, Luma([WHITE]));
    let full = WIDTH - 2 * MARGIN;

    centered_text(&mut img, label, WIDTH / 2, LABEL_Y, LABEL_MAX_SCALE, full);
    draw_scale(&mut img);

    for (value, angle) in [(range.min, -HALF_SWEEP_DEG), (range.max, HALF_SWEEP_DEG)] {
        let (x, _) = polar(ARC_R, angle);
        let s = format_value(value);
        let scale = fit_scale(&s, END_LABEL_MAX_SCALE, END_LABEL_MAX_W).unwrap_or(1);
        let w = text_width(&s, scale).min(END_LABEL_MAX_W);
        let left = (x.round() as i64 - w as i64 / 2).clamp(MARGIN as i64, (WIDTH - MARGIN - w) as i64);
        centered_text(&mut img, &s, left as u32 + w / 2, END_LABEL_Y, scale, END_LABEL_MAX_W);
    }

    centered_text(&mut img, unit, WIDTH / 2, UNIT_Y, UNIT_MAX_SCALE, full);
    img
}

/// Point at `r` from the pivot, `deg` from vertical (negative = left).
fn polar(r: f64, deg: f64) -> (f64, f64) {
    let a = deg.to_radians();
    (PIVOT_X + r * a.sin(), PIVOT_Y - r * a.cos())
}

fn draw_scale(img: &mut GrayImage) {
    // Arc: step so consecutive stamps are at most 0.5 px apart.
    let steps = (2.0 * HALF_SWEEP_DEG.to_radians() * ARC_R / 0.5).ceil() as u32;
    for i in 0..=steps {
        let deg = -HALF_SWEEP_DEG + 2.0 * HALF_SWEEP_DEG * i as f64 / steps as f64;
        let (x, y) = polar(ARC_R, deg);
        stamp(img, x, y);
    }
    for i in 0..=TICKS {
        let deg = -HALF_SWEEP_DEG + 2.0 * HALF_SWEEP_DEG * i as f64 / TICKS as f64;
        let len = if i % (TICKS / 2) == 0 { MAJOR_TICK } else { MINOR_TICK };
        let mut r = ARC_R;
        while r <= ARC_R + len {
            let (x, y) = polar(r, deg);
            stamp(img, x, y);
            r += 0.5;
        }
    }
}

/// Fill a STROKE x STROKE square at (x, y), clipped to the image.
fn stamp(img: &mut GrayImage, x: f64, y: f64) {
    let (x0, y0) = (x.round() as i64, y.round() as i64);
    for dy in 0..STROKE as i64 {
        for dx in 0..STROKE as i64 {
            let (px, py) = (x0 + dx, y0 + dy);
            if (0..WIDTH as i64).contains(&px) && (0..HEIGHT as i64).contains(&py) {
                img.put_pixel(px as u32, py as u32, Luma([BLACK]));
            }
        }
    }
}

/// Largest scale <= `max_scale` at which `s` fits in `max_w`, or `None`.
fn fit_scale(s: &str, max_scale: u32, max_w: u32) -> Option<u32> {
    (1..=max_scale).rev().find(|&k| text_width(s, k) <= max_w)
}

/// Draw `s` centred on `cx`, top at `y`, at the largest scale that fits in
/// `max_w`. At scale 1, characters that do not fit are dropped from the end.
fn centered_text(img: &mut GrayImage, s: &str, cx: u32, y: u32, max_scale: u32, max_w: u32) {
    let (text, scale) = match fit_scale(s, max_scale, max_w) {
        Some(k) => (s.to_string(), k),
        None => {
            let n = ((max_w + 1) / ADVANCE) as usize;
            (s.chars().take(n).collect(), 1)
        }
    };
    let w = text_width(&text, scale);
    let x0 = cx.saturating_sub(w / 2);
    for (i, c) in text.chars().enumerate() {
        let gx = x0 + i as u32 * ADVANCE * scale;
        for row in 0..GLYPH_H {
            for col in 0..GLYPH_W {
                if !font::ink(c, col, row) {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let (px, py) = (gx + col * scale + dx, y + row * scale + dy);
                        if px < WIDTH && py < HEIGHT {
                            img.put_pixel(px, py, Luma([BLACK]));
                        }
                    }
                }
            }
        }
    }
}

/// Compact number for scale labels: SI suffix k/M/G from 1000, at most one
/// decimal with a suffix and two without, trailing zeros removed.
pub fn format_value(v: f64) -> String {
    let a = v.abs();
    let (scaled, suffix, decimals) = if a >= 1e9 {
        (v / 1e9, "G", 1)
    } else if a >= 1e6 {
        (v / 1e6, "M", 1)
    } else if a >= 1e3 {
        (v / 1e3, "k", 1)
    } else {
        (v, "", 2)
    };
    let mut s = format!("{scaled:.decimals$}");
    if s.contains('.') {
        s.truncate(s.trim_end_matches('0').trim_end_matches('.').len());
    }
    if s == "-0" {
        s = "0".into();
    }
    s + suffix
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ink_in(img: &GrayImage, x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> usize {
        img.enumerate_pixels()
            .filter(|(px, py, p)| x.contains(px) && y.contains(py) && p.0[0] == BLACK)
            .count()
    }

    #[test]
    fn panel_size_matches_hw() {
        assert_eq!((WIDTH, HEIGHT), (vudial_hw::eink::WIDTH, vudial_hw::eink::HEIGHT));
    }

    #[test]
    fn generated_is_two_tone_and_packs() {
        let img = generated("CPU", "%", &Range::default());
        assert_eq!(img.dimensions(), (WIDTH, HEIGHT));
        assert!(img.pixels().all(|p| p.0[0] == WHITE || p.0[0] == BLACK));
        assert_eq!(vudial_hw::eink::pack(&img).unwrap().len(), vudial_hw::eink::PACKED_LEN);
    }

    #[test]
    fn regions() {
        let img = generated("CPU", "%", &Range::default());
        // Label band.
        assert!(ink_in(&img, 0..WIDTH, LABEL_Y..LABEL_Y + GLYPH_H * LABEL_MAX_SCALE) > 0);
        // Arc apex.
        let apex = (PIVOT_Y - ARC_R) as u32;
        assert!(ink_in(&img, 98..103, apex - 1..apex + 3) > 0);
        // Unit band.
        assert!(ink_in(&img, 0..WIDTH, UNIT_Y..UNIT_Y + GLYPH_H * UNIT_MAX_SCALE) > 0);

        let bare = generated("", "", &Range::default());
        assert_eq!(ink_in(&bare, 0..WIDTH, 0..LABEL_Y + GLYPH_H * LABEL_MAX_SCALE), 0);
        assert!(ink_in(&bare, 0..WIDTH, 0..HEIGHT) > 0);
    }

    #[test]
    fn long_label_stays_inside_margins() {
        let img = generated(&"W".repeat(60), "", &Range::default());
        let band = LABEL_Y..LABEL_Y + GLYPH_H;
        assert!(ink_in(&img, MARGIN..WIDTH - MARGIN, band.clone()) > 0);
        assert_eq!(ink_in(&img, 0..MARGIN, band.clone()), 0);
        assert_eq!(ink_in(&img, WIDTH - MARGIN..WIDTH, band), 0);
    }

    #[test]
    fn fit() {
        assert_eq!(fit_scale("CPU", 3, 192), Some(3));
        assert_eq!(fit_scale(&"W".repeat(12), 3, 192), Some(2));
        assert_eq!(fit_scale(&"W".repeat(40), 3, 192), None);
    }

    #[test]
    fn values() {
        for (v, s) in [
            (0.0, "0"),
            (-0.0, "0"),
            (100.0, "100"),
            (37.5, "37.5"),
            (0.25, "0.25"),
            (-10.0, "-10"),
            (1500.0, "1.5k"),
            (125_000_000.0, "125M"),
            (2.5e9, "2.5G"),
            (-4000.0, "-4k"),
        ] {
            assert_eq!(format_value(v), s, "{v}");
        }
    }

    #[test]
    fn image_is_scaled_to_panel() {
        let d = crate::fs::tests::temp_dir("face-image");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("small.png");
        GrayImage::from_pixel(50, 20, Luma([BLACK])).save(&path).unwrap();
        let face = Face::Image { path: path.clone() };
        let img = render(&face, &Range::default()).unwrap();
        assert_eq!(img.dimensions(), (WIDTH, HEIGHT));
        assert!(img.pixels().all(|p| p.0[0] == BLACK));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn missing_image_is_error() {
        let face = Face::Image { path: "/nonexistent/vudial-face.png".into() };
        assert!(matches!(render(&face, &Range::default()), Err(crate::Error::Image(_))));
    }
}
