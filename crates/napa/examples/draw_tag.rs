//! Draws a moving AprilTag (36h11, number 1) for the pretend camera in tools/device-image/test:
//! 1280x800 pictures, one byte a pixel, one after the other on standard output.
use std::io::Write;

const WIDTH: usize = 1280;
const HEIGHT: usize = 800;
const PICTURES: usize = 40;
/// Pixels across the black square: 1.5 m away through the camera's usual lens.
const SIZE: f64 = 104.0;
const CODE: u64 = 0xd_da66_4ca7;
/// Where each of the code's 36 bits is, in squares from the tag's corner, first bit first.
#[rustfmt::skip]
const BITS: [(usize, usize); 36] = [
    (1, 1), (2, 1), (3, 1), (4, 1), (5, 1), (2, 2), (3, 2), (4, 2), (3, 3),
    (6, 1), (6, 2), (6, 3), (6, 4), (6, 5), (5, 2), (5, 3), (5, 4), (4, 3),
    (6, 6), (5, 6), (4, 6), (3, 6), (2, 6), (5, 5), (4, 5), (3, 5), (4, 4),
    (1, 6), (1, 5), (1, 4), (1, 3), (1, 2), (2, 5), (2, 4), (2, 3), (3, 4),
];

fn is_white(x: i32, y: i32) -> bool {
    BITS.iter()
        .position(|&(bx, by)| (bx as i32, by as i32) == (x, y))
        .is_some_and(|i| CODE >> (35 - i) & 1 == 1)
}

fn picture(left: f64, top: f64) -> Vec<u8> {
    let square = SIZE / 8.0;
    let mut out = vec![110; WIDTH * HEIGHT];
    for (i, pixel) in out.iter_mut().enumerate() {
        // 4x4 samples, for smooth edges
        let samples = (0..16).map(|s| {
            let x = (i % WIDTH) as f64 + (s % 4) as f64 / 4.0 + 0.125 - left;
            let y = (i / WIDTH) as f64 + (s / 4) as f64 / 4.0 + 0.125 - top;
            let (x, y) = ((x / square).floor() as i32, (y / square).floor() as i32);
            if !(-1..=8).contains(&x) || !(-1..=8).contains(&y) {
                110
            } else if !(0..8).contains(&x) || !(0..8).contains(&y) || is_white(x, y) {
                220
            } else {
                25
            }
        });
        *pixel = (samples.sum::<u32>() / 16) as u8;
    }
    out
}

fn main() -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    for i in 0..PICTURES {
        // Once around, so that the strip has to follow it up and down
        let angle = std::f64::consts::TAU * i as f64 / PICTURES as f64;
        let (x, y) = (640.0 + 200.0 * angle.cos(), 400.0 + 220.0 * angle.sin());
        out.write_all(&picture(x - SIZE / 2.0, y - SIZE / 2.0))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lodestone_napa::{Detector, DetectorOptions, GrayImage};

    #[test]
    fn it_is_a_real_tag() {
        let image = picture(600.0, 300.0);
        let mut detector = Detector::new(DetectorOptions::default()).unwrap();
        let image = GrayImage::new(&image, WIDTH, HEIGHT, WIDTH).unwrap();
        let ids: Vec<_> = detector
            .detect(image)
            .unwrap()
            .iter()
            .map(|d| d.id)
            .collect();
        assert_eq!(ids, [1]);
    }
}
