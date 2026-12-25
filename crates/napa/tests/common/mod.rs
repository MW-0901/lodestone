//! Reads the Python program's reference results.

#![allow(dead_code)] // each user needs only part of it

use std::path::PathBuf;

use lodestone_napa::{Camera, Detection, GrayImage, TagLayout};
use nalgebra::{Matrix3, Matrix4, Matrix6, Vector3};

pub const KINDS: [&str; 6] = [
    "rendered",
    "grazing",
    "head-on",
    "distorted",
    "outlier",
    "odd",
];
pub const OUTLIER: usize = 4;
/// The `hamming` that marks the tag an outlier case moved.
pub const MOVED: i32 = 3;

pub struct Reference {
    pub cameras: Vec<Camera>,
    pub camera_to_robot: Matrix4<f64>,
    pub layout: TagLayout,
    pub frames: Vec<Frame>,
    pub cases: Vec<Case>,
}

pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    /// The strip's first row on the full sensor.
    pub strip_y: f64,
    pub pixels: Vec<u8>,
    /// Detections by `min_tag_px`.
    pub found: Vec<(u32, Vec<Detection>)>,
}

impl Frame {
    pub fn image(&self) -> GrayImage<'_> {
        GrayImage::new(&self.pixels, self.width, self.height, self.stride).unwrap()
    }
}

#[derive(Debug)]
pub struct Case {
    pub kind: usize,
    pub lens: usize,
    pub detections: Vec<Detection>,
    /// Up to two solutions per detection, best first.
    pub singles: Vec<Vec<Single>>,
    pub multi: Option<Multi>,
}

#[derive(Debug)]
pub struct Single {
    pub rotation: Matrix3<f64>,
    pub translation: Vector3<f64>,
    pub error: f64,
}

#[derive(Debug)]
pub struct Multi {
    pub tag_ids: Vec<i32>,
    pub error: f64,
    pub distance: f64,
    pub poses: Vec<MultiPose>,
}

#[derive(Debug)]
pub struct MultiPose {
    pub field_to_camera: Matrix4<f64>,
    pub covariance: Matrix6<f64>,
    pub robot: [f64; 3],
    pub robot_covariance: Matrix3<f64>,
}

pub const REFERENCE_ENV: &str = "LODESTONE_NAPA_REFERENCE";

/// The fixture in the repository, or a larger one from [`REFERENCE_ENV`].
pub fn load() -> Reference {
    let path = std::env::var_os(REFERENCE_ENV).map_or_else(
        || {
            PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/reference.bin"
            ))
        },
        PathBuf::from,
    );
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut r = Reader(&bytes);
    assert_eq!(r.take(4), b"LDNP");
    assert_eq!(r.int(), 1, "fixture version");
    let tag_size = r.float();
    let k = r.floats::<9>();
    let count = r.len();
    let cameras = (0..count)
        .map(|_| {
            let n = r.len();
            let distortion: Vec<f64> = (0..n).map(|_| r.float()).collect();
            Camera::new([k[0], k[4]], [k[2], k[5]], &distortion).unwrap()
        })
        .collect();
    let camera_to_robot = Matrix4::from_row_slice(&r.floats::<16>());
    let count = r.len();
    let tags: Vec<_> = (0..count)
        .map(|_| (r.int(), Matrix4::from_row_slice(&r.floats::<16>())))
        .collect();
    let layout = TagLayout::new(tag_size, tags);
    let count = r.len();
    let frames = (0..count).map(|_| r.frame()).collect();
    let count = r.len();
    let cases = (0..count).map(|_| r.case()).collect();
    assert!(r.0.is_empty(), "trailing bytes");
    Reference {
        cameras,
        camera_to_robot,
        layout,
        frames,
        cases,
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        head
    }

    fn int(&mut self) -> i32 {
        i32::from_le_bytes(self.take(4).try_into().unwrap())
    }

    fn len(&mut self) -> usize {
        self.int().try_into().unwrap()
    }

    fn float(&mut self) -> f64 {
        f64::from_le_bytes(self.take(8).try_into().unwrap())
    }

    fn floats<const N: usize>(&mut self) -> [f64; N] {
        std::array::from_fn(|_| self.float())
    }

    fn detections(&mut self) -> Vec<Detection> {
        let count = self.len();
        (0..count)
            .map(|_| Detection {
                id: self.int(),
                hamming: self.int(),
                decision_margin: self.float() as f32,
                corners: std::array::from_fn(|_| self.floats()),
            })
            .collect()
    }

    fn frame(&mut self) -> Frame {
        let (width, height, stride) = (self.len(), self.len(), self.len());
        let strip_y = self.int().into();
        let count = self.len();
        let found = (0..count)
            .map(|_| (self.int() as u32, self.detections()))
            .collect();
        let pixels = self.take(stride * (height - 1) + width).to_vec();
        Frame {
            width,
            height,
            stride,
            strip_y,
            pixels,
            found,
        }
    }

    fn single(&mut self) -> Single {
        Single {
            rotation: Matrix3::from_row_slice(&self.floats::<9>()),
            translation: Vector3::from(self.floats::<3>()),
            error: self.float(),
        }
    }

    fn case(&mut self) -> Case {
        let (kind, lens) = (self.len(), self.len());
        let detections = self.detections();
        let singles = detections
            .iter()
            .map(|_| {
                let count = self.len();
                (0..count).map(|_| self.single()).collect()
            })
            .collect();
        let count = self.len();
        let multi = (count > 0).then(|| {
            let ids = self.len();
            Multi {
                tag_ids: (0..ids).map(|_| self.int()).collect(),
                error: self.float(),
                distance: self.float(),
                poses: (0..count)
                    .map(|_| MultiPose {
                        field_to_camera: Matrix4::from_row_slice(&self.floats::<16>()),
                        covariance: Matrix6::from_row_slice(&self.floats::<36>()),
                        robot: self.floats(),
                        robot_covariance: Matrix3::from_row_slice(&self.floats::<9>()),
                    })
                    .collect(),
            }
        });
        Case {
            kind,
            lens,
            detections,
            singles,
            multi,
        }
    }
}
