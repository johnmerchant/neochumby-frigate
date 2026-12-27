//! Frigate's pictures, scaled to the size they are drawn at, as the
//! screen's RGB565: the Chumby has neither the memory nor the time to
//! decode a camera's JPEG.

use std::io::Cursor;

use image::imageops::{self, FilterType};
use image::{ImageFormat, ImageReader, Limits};

use crate::Picture;

/// A camera's picture is no larger than this, either way.
const MOST: u32 = 8192;

/// `jpeg`, scaled to fit `size` in its own shape; None if it isn't a
/// picture this can decode.
pub fn scaled(jpeg: &[u8], (w, h): (u16, u16)) -> Option<Picture> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MOST);
    limits.max_image_height = Some(MOST);
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg);
    reader.limits(limits);
    let img = reader.decode().ok()?.into_rgb8();
    let (iw, ih) = img.dimensions();
    if iw == 0 || ih == 0 {
        return None;
    }
    let (w, h) = (u32::from(w), u32::from(h));
    // The side that fills the box first, and the other in proportion.
    let (w, h) = if iw * h >= ih * w { (w, (ih * w / iw).max(1)) } else { ((iw * h / ih).max(1), h) };
    let small = if (iw, ih) == (w, h) { img } else { imageops::resize(&img, w, h, FilterType::Triangle) };
    let pixels = small.enumerate_pixels().flat_map(|(x, y, p)| rgb565(p.0, x, y).to_le_bytes()).collect();
    Some(Picture { width: w as u16, height: h as u16, pixels })
}

/// 8-bit RGB to RGB565, dithered by a pixel's place: skies and walls at
/// night would show the steps between so few colours.
fn rgb565(rgb: [u8; 3], x: u32, y: u32) -> u16 {
    const BAYER: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let at = BAYER[(y % 4) as usize][(x % 4) as usize];
    // v * max / 255, rounded up as often as the place's threshold says.
    let q = |v: u8, max: u32| ((u32::from(v) * max * 16 + (at * 255 + 127)) / (255 * 16)).min(max) as u16;
    q(rgb[0], 31) << 11 | q(rgb[1], 63) << 5 | q(rgb[2], 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn jpeg(w: u32, h: u32, c: [u8; 3]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        RgbImage::from_pixel(w, h, Rgb(c)).write_to(&mut out, ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn the_shape_is_kept() {
        for ((w, h), want) in [
            ((640, 360), (320, 180)),
            ((640, 480), (240, 180)),
            ((2560, 720), (320, 90)),
            ((175, 175), (180, 180)),
            ((8, 4000), (1, 180)),
        ] {
            let p = scaled(&jpeg(w, h, [90, 90, 90]), (320, 180)).unwrap();
            assert_eq!((p.width, p.height), want, "{w}x{h}");
            assert_eq!(p.pixels.len(), usize::from(p.width) * usize::from(p.height) * 2);
        }
    }

    #[test]
    fn black_and_white_stay_so() {
        for at in 0..16 {
            assert_eq!(rgb565([0; 3], at % 4, at / 4), 0);
            assert_eq!(rgb565([255; 3], at % 4, at / 4), 0xffff);
        }
    }

    #[test]
    fn a_shade_between_steps_is_a_mix_of_both() {
        // 4/255 of 31 steps is 0.49 of one: about half the pixels get it.
        let lit = (0..16).filter(|at| rgb565([0, 0, 4], at % 4, at / 4) == 1).count();
        assert!((7..=9).contains(&lit), "{lit}");
    }

    #[test]
    fn not_a_picture() {
        assert_eq!(scaled(b"<html>", (160, 90)), None);
        assert_eq!(scaled(&[], (160, 90)), None);
        let whole = jpeg(64, 64, [1, 2, 3]);
        assert_eq!(scaled(&whole[..20], (160, 90)), None);
    }
}
