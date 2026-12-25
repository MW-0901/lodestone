//! Safe interface to the NAPA detector.

use std::fmt;

use crate::ffi;

/// Largest image side the C core accepts.
const MAX_SIDE: usize = 30_000;

/// A detected tag36h11 tag. The layout is the C core's `napa_detection`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Detection {
    pub id: i32,
    /// Payload bits corrected.
    pub hamming: i32,
    /// How far the payload bits are from the black/white threshold, in gray levels.
    pub decision_margin: f32,
    /// `[x, y]` of each corner in pixels, with (0, 0) at the center of the first pixel. In
    /// OpenCV's AprilTag order, which on an upright printed tag is bottom-right, bottom-left,
    /// top-left, top-right.
    pub corners: [[f64; 2]; 4],
}

impl Detection {
    /// The same tag with its corners moved down by `rows`, from strip to full-sensor coordinates.
    pub fn shifted_down(mut self, rows: f64) -> Self {
        self.corners.iter_mut().for_each(|c| c[1] += rows);
        self
    }
}

/// A borrowed 8-bit grayscale image.
#[derive(Clone, Copy, Debug)]
pub struct GrayImage<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
    stride: usize,
}

impl<'a> GrayImage<'a> {
    /// `stride` is the number of bytes from one row to the next.
    pub fn new(data: &'a [u8], width: usize, height: usize, stride: usize) -> Result<Self, Error> {
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return Err(Error::InvalidImage("sides must be 1 to 30000 pixels"));
        }
        if stride < width || i32::try_from(stride).is_err() {
            return Err(Error::InvalidImage(
                "stride must be at least the width and fit in an i32",
            ));
        }
        // The last row needn't be padded to the stride.
        let needed = stride
            .checked_mul(height - 1)
            .and_then(|n| n.checked_add(width));
        if needed.is_none_or(|n| n > data.len()) {
            return Err(Error::InvalidImage("buffer is shorter than the image"));
        }
        Ok(Self {
            data,
            width,
            height,
            stride,
        })
    }
}

/// Detector settings. The defaults are NAPA's own, which Lodestone uses except for `min_tag_px`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetectorOptions {
    /// Smallest black-square side to look for, in pixels (8 to 30000). Smaller is slower.
    pub min_tag_px: u32,
    /// Payload bits to correct (0 to 3).
    pub max_hamming: u32,
    /// Gray levels between the tag's black and its white margin (1 to 255).
    pub min_contrast: u32,
    /// Dark border cells required, out of 28.
    pub min_border_cells: u32,
    /// Cell sharpening strength (0 to 1).
    pub sharpening: f64,
    /// Results kept per frame. A frame that fills them may hold more tags.
    pub max_detections: usize,
}

impl Default for DetectorOptions {
    fn default() -> Self {
        Self {
            min_tag_px: 32,
            max_hamming: 3,
            min_contrast: 20,
            min_border_cells: 22,
            sharpening: 0.25,
            max_detections: 64,
        }
    }
}

/// A tag36h11 detector with its own reusable buffers. Use one per thread or camera.
#[derive(Debug)]
pub struct Detector {
    handle: ffi::Handle,
    params: ffi::Params,
    results: Vec<Detection>,
}

impl Detector {
    pub fn new(options: DetectorOptions) -> Result<Self, Error> {
        let check = |ok: bool, what| {
            if ok {
                Ok(())
            } else {
                Err(Error::InvalidOption(what))
            }
        };
        check(
            (8..=MAX_SIDE as u32).contains(&options.min_tag_px),
            "min_tag_px must be 8 to 30000",
        )?;
        check(options.max_hamming <= 3, "max_hamming must be 0 to 3")?;
        check(
            (1..=255).contains(&options.min_contrast),
            "min_contrast must be 1 to 255",
        )?;
        check(
            options.min_border_cells <= 28,
            "min_border_cells must be 0 to 28",
        )?;
        check(
            (0.0..=1.0).contains(&options.sharpening),
            "sharpening must be 0 to 1",
        )?;
        check(
            (1..=i32::MAX as usize).contains(&options.max_detections),
            "max_detections must be positive and fit in an i32",
        )?;
        Ok(Self {
            handle: ffi::Handle::new().ok_or(Error::OutOfMemory)?,
            // The ranges above fit an i32.
            params: ffi::Params {
                min_tag_px: options.min_tag_px as i32,
                max_hamming: options.max_hamming as i32,
                min_contrast: options.min_contrast as i32,
                min_border_cells: options.min_border_cells as i32,
                sharpening_x100: (options.sharpening * 100.0).round_ties_even() as i32,
            },
            results: vec![Detection::default(); options.max_detections],
        })
    }

    /// Finds the tags in an image. Allocates only when an image needs larger buffers than any
    /// before it. Images under 16 pixels on a side hold no tags.
    pub fn detect(&mut self, image: GrayImage<'_>) -> Result<&[Detection], Error> {
        let size = [image.width, image.height, image.stride];
        match self
            .handle
            .detect(image.data, size, &self.params, &mut self.results)
        {
            n @ 0.. => Ok(&self.results[..n as usize]),
            -2 => Err(Error::OutOfMemory),
            status => Err(Error::Core(status)),
        }
    }
}

/// Why the detector refused its settings or an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    InvalidOption(&'static str),
    InvalidImage(&'static str),
    OutOfMemory,
    /// An unexpected status from the C core.
    Core(i32),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOption(what) => write!(f, "invalid detector option: {what}"),
            Self::InvalidImage(what) => write!(f, "invalid image: {what}"),
            Self::OutOfMemory => f.write_str("the NAPA detector ran out of memory"),
            Self::Core(status) => write!(f, "the NAPA detector failed with status {status}"),
        }
    }
}

impl std::error::Error for Error {}
