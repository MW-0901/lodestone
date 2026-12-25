//! Rigid transforms and tag corner positions.

use nalgebra::{Matrix3, Matrix4, Vector3};

/// Rotation from WPILib camera axes to OpenCV camera axes.
pub(crate) const OPENCV_FROM_WPILIB: Matrix3<f64> =
    Matrix3::new(0.0, -1.0, 0.0, 0.0, 0.0, -1.0, 1.0, 0.0, 0.0);

/// A rigid transform from tag or field points to an OpenCV camera frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub rotation: Matrix3<f64>,
    pub translation: Vector3<f64>,
}

impl Pose {
    pub(crate) fn apply(&self, p: &Vector3<f64>) -> Vector3<f64> {
        self.rotation * p + self.translation
    }

    pub(crate) fn is_finite(&self) -> bool {
        self.rotation
            .iter()
            .chain(self.translation.iter())
            .all(|v| v.is_finite())
    }

    /// The same transform with both frames in WPILib axes, as a 4x4 matrix. For a tag's pose
    /// this is `camera_to_tag`.
    pub fn to_wpilib(&self) -> Matrix4<f64> {
        let c = OPENCV_FROM_WPILIB;
        transform(
            &(c.transpose() * self.rotation * c),
            &(c.transpose() * self.translation),
        )
    }
}

pub(crate) fn transform(rotation: &Matrix3<f64>, translation: &Vector3<f64>) -> Matrix4<f64> {
    let mut m = Matrix4::identity();
    m.fixed_view_mut::<3, 3>(0, 0).copy_from(rotation);
    m.fixed_view_mut::<3, 1>(0, 3).copy_from(translation);
    m
}

pub(crate) fn rotation_of(m: &Matrix4<f64>) -> Matrix3<f64> {
    m.fixed_view::<3, 3>(0, 0).into_owned()
}

pub(crate) fn translation_of(m: &Matrix4<f64>) -> Vector3<f64> {
    m.fixed_view::<3, 1>(0, 3).into_owned()
}

/// The inverse of a rigid 4x4 transform.
pub fn invert_transform(m: &Matrix4<f64>) -> Matrix4<f64> {
    let r = rotation_of(m).transpose();
    transform(&r, &-(r * translation_of(m)))
}

pub(crate) fn skew(v: &Vector3<f64>) -> Matrix3<f64> {
    v.cross_matrix()
}

/// `exp([v]x)`, by Rodrigues' formula with series for small angles.
pub(crate) fn rotation_from_vector(v: &Vector3<f64>) -> Matrix3<f64> {
    let angle = v.norm();
    let (a, b) = if angle < 1e-4 {
        (1.0 - angle * angle / 6.0, 0.5 - angle * angle / 24.0)
    } else {
        (angle.sin() / angle, (1.0 - angle.cos()) / (angle * angle))
    };
    let k = skew(v);
    Matrix3::identity() + k * a + k * k * b
}

/// The rotation vector of a rotation matrix, accurate for tiny angles.
pub(crate) fn vector_from_rotation(r: &Matrix3<f64>) -> Vector3<f64> {
    let axis = 0.5
        * Vector3::new(
            r[(2, 1)] - r[(1, 2)],
            r[(0, 2)] - r[(2, 0)],
            r[(1, 0)] - r[(0, 1)],
        );
    let sine = axis.norm();
    let cosine = (r.trace() - 1.0) / 2.0;
    if cosine < 0.0 && sine < 1e-6 {
        // Near a half turn the antisymmetric part vanishes: read the axis off the diagonal, as
        // OpenCV's Rodrigues does.
        let half = |i| ((r[(i, i)] + 1.0) * 0.5).max(0.0).sqrt();
        let mut v = Vector3::new(half(0), half(1), half(2));
        if r[(0, 1)] < 0.0 {
            v.y = -v.y;
        }
        if r[(0, 2)] < 0.0 {
            v.z = -v.z;
        }
        if v.x.abs() < v.y.abs() && v.x.abs() < v.z.abs() && (r[(1, 2)] > 0.0) != (v.y * v.z > 0.0)
        {
            v.z = -v.z;
        }
        return v * (cosine.max(-1.0).acos() / v.norm());
    }
    if sine > 0.0 {
        axis * (sine.atan2(cosine) / sine)
    } else {
        axis
    }
}

/// Where a tag is, and its corners in detection order.
#[derive(Clone, Debug)]
pub(crate) struct TagPlace {
    pub position: Vector3<f64>,
    pub field_to_tag: Matrix4<f64>,
    /// In the field frame.
    pub corners: [Vector3<f64>; 4],
}

/// The field's tags: each ID's pose, and the shared tag size.
#[derive(Clone, Debug)]
pub struct TagLayout {
    tag_size: f64,
    by_id: Vec<Option<TagPlace>>,
}

/// One past the largest tag36h11 ID.
const ID_COUNT: usize = 587;

impl TagLayout {
    /// `tags` gives each ID's `field_to_tag`, in WPILib axes with +X out of the tag's face.
    /// `tag_size` is the side of the black square in meters. IDs outside tag36h11 are ignored,
    /// since they can't be detected.
    pub fn new(tag_size: f64, tags: impl IntoIterator<Item = (i32, Matrix4<f64>)>) -> Self {
        let mut by_id = Vec::new();
        let h = tag_size / 2.0;
        let local = [[h, -h], [-h, -h], [-h, h], [h, h]].map(|[y, z]| Vector3::new(0.0, y, z));
        for (id, field_to_tag) in tags {
            let Some(index) = usize::try_from(id).ok().filter(|&i| i < ID_COUNT) else {
                continue;
            };
            if by_id.len() <= index {
                by_id.resize_with(index + 1, || None);
            }
            let (r, t) = (rotation_of(&field_to_tag), translation_of(&field_to_tag));
            let corners = local.map(|p| r * p + t);
            by_id[index] = Some(TagPlace {
                position: t,
                field_to_tag,
                corners,
            });
        }
        Self { tag_size, by_id }
    }

    /// The side of the black square, in meters.
    pub fn tag_size(&self) -> f64 {
        self.tag_size
    }

    pub fn contains(&self, id: i32) -> bool {
        self.get(id).is_some()
    }

    pub fn field_to_tag(&self, id: i32) -> Option<&Matrix4<f64>> {
        self.get(id).map(|t| &t.field_to_tag)
    }

    pub(crate) fn get(&self, id: i32) -> Option<&TagPlace> {
        self.by_id.get(usize::try_from(id).ok()?)?.as_ref()
    }
}
