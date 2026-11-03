//! E-ink face images: 200x144 px (landscape), 1 bit per pixel.
//!
//! Packing is column-major: for each column x, 18 bytes cover y = 0..144,
//! 8 vertical pixels per byte with the topmost pixel in the MSB. A pixel
//! brighter than 127 is 1.

use std::path::Path;

use image::GrayImage;
use image::imageops::FilterType;

use crate::error::{Error, Result};

pub const WIDTH: u32 = 200;
pub const HEIGHT: u32 = 144;
pub const BYTES_PER_COLUMN: usize = HEIGHT as usize / 8;
pub const PACKED_LEN: usize = WIDTH as usize * BYTES_PER_COLUMN;
pub const THRESHOLD: u8 = 127;

/// Pack a 200x144 grayscale image into the dial's 1-bit format.
pub fn pack(img: &GrayImage) -> Result<Vec<u8>> {
    if img.dimensions() != (WIDTH, HEIGHT) {
        return Err(Error::InvalidArgument("image is not 200x144"));
    }
    let mut out = Vec::with_capacity(PACKED_LEN);
    for x in 0..WIDTH {
        for y0 in (0..HEIGHT).step_by(8) {
            let byte = (0..8).fold(0u8, |acc, dy| {
                let on = img.get_pixel(x, y0 + dy).0[0] > THRESHOLD;
                acc << 1 | on as u8
            });
            out.push(byte);
        }
    }
    Ok(out)
}

/// Decode a PNG or JPEG file, scale and crop it to 200x144, and pack it.
pub fn load(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let img = image::open(path)?;
    let img = if img.width() == WIDTH && img.height() == HEIGHT {
        img
    } else {
        img.resize_to_fill(WIDTH, HEIGHT, FilterType::Lanczos3)
    };
    pack(&img.to_luma8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    #[test]
    fn packed_len() {
        assert_eq!(PACKED_LEN, 3600);
        let img = GrayImage::new(WIDTH, HEIGHT);
        assert_eq!(pack(&img).unwrap(), vec![0; PACKED_LEN]);
    }

    #[test]
    fn rejects_wrong_size() {
        let img = GrayImage::new(HEIGHT, WIDTH);
        assert!(matches!(pack(&img), Err(Error::InvalidArgument(_))));
    }

    #[test]
    fn threshold_boundary() {
        let mut img = GrayImage::new(WIDTH, HEIGHT);
        img.put_pixel(0, 0, Luma([127]));
        img.put_pixel(0, 1, Luma([128]));
        assert_eq!(pack(&img).unwrap()[0], 0b0100_0000);
    }

    #[test]
    fn top_pixel_is_msb_and_column_major() {
        let mut img = GrayImage::new(WIDTH, HEIGHT);
        // x = 0: top pixel of the column.
        img.put_pixel(0, 0, Luma([255]));
        // x = 0: last pixel of the second byte.
        img.put_pixel(0, 15, Luma([255]));
        // x = 1, y = 0: first byte of the second column.
        img.put_pixel(1, 0, Luma([255]));
        // Bottom-right pixel: last bit of the buffer.
        img.put_pixel(WIDTH - 1, HEIGHT - 1, Luma([255]));
        let p = pack(&img).unwrap();
        assert_eq!(p[0], 0x80);
        assert_eq!(p[1], 0x01);
        assert_eq!(p[BYTES_PER_COLUMN], 0x80);
        assert_eq!(p[PACKED_LEN - 1], 0x01);
        assert_eq!(p.iter().filter(|&&b| b != 0).count(), 4);
    }
}
