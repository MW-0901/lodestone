//! Field tag layouts and camera projection helpers.
//!
//! Everything is in WPILib 2027's field coordinates: the origin is the center of the field, and +X
//! points toward the blue alliance wall. Older files are converted as they're read.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::{fmt, fs, io};

use nalgebra::{Matrix3, Matrix4, Vector2, Vector3};
use serde::Serialize;
use serde_json::Value;

use crate::config::{Config, FIELD_LENGTH_M, FIELD_WIDTH_M, SENSOR_H, SENSOR_W};
use crate::geometry::{rigid_inverse, rot_y, rot_z, rotation, transform, translation};
use crate::pycompat::{parse_float, to_float, to_int, to_str};
use crate::settings::expand_user;

const INCH: f64 = 0.0254;
const LAYOUT_EXTS: [&str; 3] = [".csv", ".json", ".fmap"];

pub const DEFAULT_LAYOUT: &str = "field_2026_rebuilt_welded.csv";
/// Layouts built into the program: (file name, contents).
const SHIPPED: [(&str, &str); 1] = [(
    DEFAULT_LAYOUT,
    include_str!("../layouts/field_2026_rebuilt_welded.csv"),
)];

/// WPILib camera axes (x forward, y left, z up) -> OpenCV (x right, y down, z forward).
#[rustfmt::skip]
pub const WPI_TO_CV: Matrix3<f64> = Matrix3::new(
    0.0, -1.0, 0.0,
    0.0, 0.0, -1.0,
    1.0, 0.0, 0.0,
);

#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub id: i32,
    /// The tag's +X points out of its face.
    pub field_to_tag: Matrix4<f64>,
}

impl Tag {
    /// Black-square corners in field coordinates, in OpenCV marker order as seen from
    /// the front: top-left, top-right, bottom-right, bottom-left.
    pub fn corners_field(&self, size: f64) -> [Vector3<f64>; 4] {
        let h = size / 2.0;
        // Facing the tag (looking along the tag's -X, Z up), the viewer's right is
        // forward x up = (-X) x Z = +Y.
        [(-h, h), (h, h), (h, -h), (-h, -h)]
            .map(|(y, z)| rotation(&self.field_to_tag) * Vector3::new(0.0, y, z) + self.position())
    }

    pub fn position(&self) -> Vector3<f64> {
        translation(&self.field_to_tag)
    }

    pub fn normal(&self) -> Vector3<f64> {
        self.field_to_tag.fixed_view::<3, 1>(0, 0).into_owned()
    }
}

/// The tags of a field, in file order, each ID once.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    tags: Vec<Tag>,
}

impl Layout {
    /// Every tag of the 36h11 family, all in the middle of the field and facing along it:
    /// for measuring from any one tag, wherever it really is.
    pub fn any_tag() -> Self {
        let field_to_tag = Matrix4::identity();
        let tags = (0..587).map(|id| Tag { id, field_to_tag }).collect();
        Self { tags }
    }

    pub fn tags(&self) -> &[Tag] {
        &self.tags
    }

    pub fn get(&self, id: i32) -> Option<&Tag> {
        self.tags.iter().find(|t| t.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tags.len()
    }

    /// Adds a tag, replacing an earlier one with the same ID.
    pub fn insert(&mut self, tag: Tag) {
        match self.tags.iter_mut().find(|t| t.id == tag.id) {
            Some(t) => *t = tag,
            None => self.tags.push(tag),
        }
    }

    /// From the coordinates before 2027: the origin in the blue alliance's right corner, and +X
    /// toward the red alliance.
    fn blue_corner_to_center(&mut self, length: f64, width: f64) {
        for t in &mut self.tags {
            t.field_to_tag[(0, 3)] -= length / 2.0;
            t.field_to_tag[(1, 3)] -= width / 2.0;
        }
        self.turn_around();
    }

    /// Half a turn about the field's center.
    fn turn_around(&mut self) {
        for t in &mut self.tags {
            for row in 0..2 {
                t.field_to_tag.row_mut(row).neg_mut();
            }
        }
    }

    fn check_in_field(&self, length: f64, width: f64, what: &str) -> Result<(), LayoutError> {
        for t in &self.tags {
            let p = t.position();
            let inside = p.x.abs() <= length / 2.0 + 1.0
                && p.y.abs() <= width / 2.0 + 1.0
                && (-0.5..=4.0).contains(&p.z);
            if !inside {
                return Err(invalid(format!(
                    "{what}: tag {} lands at ({:.2}, {:.2}, {:.2}) m, outside a {length:.2} x \
                     {width:.2} m field. Wrong origin convention or field size?",
                    t.id, p.x, p.y, p.z
                )));
            }
        }
        Ok(())
    }
}

/// Summary of a layout file; serializes to what the web UI reads.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LayoutInfo {
    pub format: &'static str,
    pub origin: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag_sizes_mm: Option<Vec<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub families: Option<Vec<String>>,
    /// Length and width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field_m: Option<[f64; 2]>,
    /// Number of tags.
    pub tags: usize,
    pub ids: Vec<i32>,
}

#[derive(Debug)]
pub enum LayoutError {
    Io(io::Error),
    /// The file isn't a usable layout, and why.
    Invalid(String),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Invalid(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for LayoutError {}

impl From<io::Error> for LayoutError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

fn invalid(msg: impl Into<String>) -> LayoutError {
    LayoutError::Invalid(msg.into())
}

/// Where a layout name leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutSource {
    File(PathBuf),
    Shipped {
        name: &'static str,
        contents: &'static str,
    },
}

impl LayoutSource {
    pub fn load(&self) -> Result<(Layout, LayoutInfo), LayoutError> {
        match self {
            Self::File(path) => load_layout(path),
            Self::Shipped { name, contents } => parse_layout(name, contents),
        }
    }
}

/// The `field_layout` setting -> an absolute path, a layout in one of `dirs` (see
/// `SettingsStore::layout_dirs`), or one built into the program. None if there's none.
pub fn resolve_layout(name: &str, dirs: &[PathBuf]) -> Option<LayoutSource> {
    let path = expand_user(Path::new(name));
    if path.is_absolute() {
        return Some(LayoutSource::File(path));
    }
    if let Some(file) = dirs.iter().map(|d| d.join(name)).find(|p| p.exists()) {
        return Some(LayoutSource::File(file));
    }
    let &(name, contents) = SHIPPED.iter().find(|(n, _)| *n == name)?;
    Some(LayoutSource::Shipped { name, contents })
}

/// Names usable as the `field_layout` setting (built in + imported), sorted.
pub fn available_layouts(dirs: &[PathBuf]) -> Vec<String> {
    let mut names: BTreeSet<String> = SHIPPED.iter().map(|(n, _)| n.to_string()).collect();
    for entry in dirs
        .iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flatten()
        .flatten()
    {
        if let Ok(name) = entry.file_name().into_string()
            && LAYOUT_EXTS.contains(&extension(&name))
        {
            names.insert(name);
        }
    }
    names.into_iter().collect()
}

/// The text of a layout built into the program.
pub fn shipped_layout(name: &str) -> Option<&'static str> {
    let &(_, contents) = SHIPPED.iter().find(|(n, _)| *n == name)?;
    Some(contents)
}

/// Whether the file type is one that layouts come in.
pub fn has_layout_type(name: &str) -> bool {
    LAYOUT_EXTS.contains(&extension(name))
}

pub(crate) fn is_layout_name(name: &str, dirs: &[PathBuf]) -> bool {
    LAYOUT_EXTS.contains(&extension(name))
        && (SHIPPED.iter().any(|(n, _)| *n == name) || dirs.iter().any(|d| d.join(name).is_file()))
}

/// With the dot; empty for a name like ".csv".
fn extension(name: &str) -> &str {
    let stem_start = name.len() - name.trim_start_matches('.').len();
    name[stem_start..]
        .rfind('.')
        .map_or("", |i| &name[stem_start + i..])
}

/// Reads a layout file; see [`parse_layout`].
pub fn load_layout(path: &Path) -> Result<(Layout, LayoutInfo), LayoutError> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let text = String::from_utf8(fs::read(path)?)
        .map_err(|_| invalid(format!("{name}: not a UTF-8 text file")))?;
    parse_layout(&name, &text)
}

/// Layout text -> tags and summary. The format goes by the name's extension:
/// - `.json`: WPILib AprilTagFieldLayout JSON (meters, quaternions)
/// - `.fmap`: Limelight field map
/// - anything else: WPILib field-layout CSV (inches, degrees)
pub fn parse_layout(name: &str, text: &str) -> Result<(Layout, LayoutInfo), LayoutError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (layout, mut info) = match extension(name) {
        ".fmap" => parse_fmap(name, text)?,
        ".json" => parse_wpilib_json(name, text)?,
        _ => parse_wpilib_csv(name, text)?,
    };
    info.tags = layout.len();
    info.ids = layout.tags.iter().map(|t| t.id).collect();
    info.ids.sort_unstable();
    Ok((layout, info))
}

/// Summary of a layout to import; refuses unknown file types and files without tags.
pub fn layout_info(name: &str, text: &str) -> Result<LayoutInfo, LayoutError> {
    let ext = extension(name);
    if !LAYOUT_EXTS.contains(&ext) {
        return Err(invalid(format!(
            "unsupported layout type '{ext}' (use .fmap, .json or .csv)"
        )));
    }
    let (layout, info) = parse_layout(name, text)?;
    if layout.is_empty() {
        return Err(invalid("no tags in the file"));
    }
    Ok(info)
}

fn info(format: &'static str, origin: &'static str, field_m: Option<[f64; 2]>) -> LayoutInfo {
    let (tag_sizes_mm, families) = (None, None);
    LayoutInfo {
        format,
        origin,
        tag_sizes_mm,
        families,
        field_m,
        tags: 0,
        ids: Vec::new(),
    }
}

fn parse_wpilib_csv(name: &str, text: &str) -> Result<(Layout, LayoutInfo), LayoutError> {
    let mut rows = csv_rows(text).into_iter().enumerate();
    let header = rows.next().map(|(_, r)| r).unwrap_or_default();
    // WPILib fixed this column's name when it moved the origin. It was always the pitch.
    let new = header.iter().any(|h| h == "Y-Rotation");
    let pitch = if new { "Y-Rotation" } else { "X-Rotation" };
    let mut layout = Layout::default();
    for (i, row) in rows {
        let cell = |column: &str| {
            let at = header.iter().rposition(|h| h == column);
            at.and_then(|c| row.get(c))
                .ok_or_else(|| invalid(format!("{name}: row {}: no {column}", i + 1)))
        };
        let bad = |c: &str, v: &str| invalid(format!("{name}: row {}: bad {c} '{v}'", i + 1));
        let num = |c: &str| cell(c).and_then(|v| parse_float(v).ok_or_else(|| bad(c, v)));
        let id = cell("ID")?;
        let id = tag_id(&Value::from(id.as_str())).ok_or_else(|| bad("ID", id))?;
        let r = rot_z(num("Z-Rotation")?.to_radians()) * rot_y(num(pitch)?.to_radians());
        let position = Vector3::new(num("X")? * INCH, num("Y")? * INCH, num("Z")? * INCH);
        layout.insert(Tag {
            id,
            field_to_tag: transform(&r, &position),
        });
    }
    let origin = if new {
        "field center"
    } else {
        layout.blue_corner_to_center(FIELD_LENGTH_M, FIELD_WIDTH_M);
        "blue corner"
    };
    Ok((layout, info("wpilib csv", origin, None)))
}

/// Non-empty CSV rows, with optional double quotes around cells.
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    loop {
        match chars.next() {
            Some('"') if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            Some('"') if quoted => quoted = false,
            Some('"') if cell.is_empty() => quoted = true,
            Some(',') if !quoted => row.push(std::mem::take(&mut cell)),
            Some(c) if quoted || !matches!(c, '\r' | '\n') => cell.push(c),
            end => {
                if !row.is_empty() || !cell.is_empty() {
                    row.push(std::mem::take(&mut cell));
                    rows.push(std::mem::take(&mut row));
                }
                if end.is_none() {
                    return rows;
                }
            }
        }
    }
}

/// Limelight .fmap: `{"fiducials": [{"id": 1, "family": "apriltag3_36h11_classic",
/// "size": 165.1 (mm), "transform": [16 numbers, row-major 4x4, meters]}, ...]}`.
///
/// Each transform is the tag's pose with +X out of its face (as WPILib), with the origin at the
/// center of the field and +X toward the red alliance, so it's turned around here. If every tag
/// has x, y >= 0, the file is taken to use the blue corner instead.
fn parse_fmap(name: &str, text: &str) -> Result<(Layout, LayoutInfo), LayoutError> {
    let doc = parse_json(name, text)?;
    let fiducials = doc
        .get("fiducials")
        .and_then(Value::as_array)
        .filter(|f| !f.is_empty());
    let fiducials = fiducials.ok_or_else(|| {
        invalid(format!(
            "{name}: no 'fiducials' list; not a Limelight .fmap"
        ))
    })?;
    let mut layout = Layout::default();
    let mut sizes: Vec<f64> = Vec::new();
    let mut families = BTreeSet::new();
    for (i, f) in fiducials.iter().enumerate() {
        let bad = |what: &str| invalid(format!("{name}: fiducial #{i}: {what}"));
        let id = f
            .get("id")
            .and_then(tag_id)
            .ok_or_else(|| bad("missing or bad 'id'"))?;
        let m = f
            .get("transform")
            .and_then(matrix4)
            .ok_or_else(|| bad("'transform' is not a list of 16 numbers"))?;
        if layout.get(id).is_some() {
            return Err(invalid(format!("{name}: tag {id} appears twice")));
        }
        let r = checked_rotation(&rotation(&m), id)?;
        layout.tags.push(Tag {
            id,
            field_to_tag: transform(&r, &translation(&m)),
        });
        if let Some(size) = f.get("size").filter(|s| !s.is_null()) {
            let size = to_float(size).ok_or_else(|| bad("bad 'size'"))?;
            sizes.push(format!("{size:.2}").parse().unwrap_or(size));
        }
        if let Some(family) = f.get("family").filter(|v| truthy(v)) {
            families.insert(to_str(family));
        }
    }
    sizes.sort_by(f64::total_cmp);
    sizes.dedup();
    let centered = layout
        .tags
        .iter()
        .map(Tag::position)
        .any(|p| p.x < -0.01 || p.y < -0.01);
    if centered {
        layout.turn_around();
    } else {
        layout.blue_corner_to_center(FIELD_LENGTH_M, FIELD_WIDTH_M);
    }
    layout.check_in_field(FIELD_LENGTH_M, FIELD_WIDTH_M, name)?;
    let origin = if centered {
        "field center"
    } else {
        "blue corner"
    };
    let info = LayoutInfo {
        tag_sizes_mm: Some(sizes),
        families: Some(families.into_iter().collect()),
        ..info(
            "limelight fmap",
            origin,
            Some([FIELD_LENGTH_M, FIELD_WIDTH_M]),
        )
    };
    Ok((layout, info))
}

fn parse_wpilib_json(name: &str, text: &str) -> Result<(Layout, LayoutInfo), LayoutError> {
    let doc = parse_json(name, text)?;
    // WPILib 2027 renamed these when it moved the origin
    let new = doc.get("field-tags").is_some();
    let (tags, size) = match new {
        true => ("field-tags", "field-dimensions"),
        false => ("tags", "field"),
    };
    let tags = doc
        .get(tags)
        .and_then(Value::as_array)
        .ok_or_else(|| invalid(format!("{name}: no 'tags' list; not a WPILib field layout")))?;
    let mut layout = Layout::default();
    for (i, t) in tags.iter().enumerate() {
        let num = |path: &str| {
            t.pointer(path)
                .and_then(to_float)
                .ok_or_else(|| invalid(format!("{name}: tag #{i}: missing or bad {path}")))
        };
        let id = t
            .get("ID")
            .and_then(tag_id)
            .ok_or_else(|| invalid(format!("{name}: tag #{i}: missing or bad 'ID'")))?;
        let q = |k| num(&format!("/pose/rotation/quaternion/{k}"));
        let (w, x, y, z) = (q("W")?, q("X")?, q("Y")?, q("Z")?);
        let n = (w * w + x * x + y * y + z * z).sqrt();
        if n < 1e-9 {
            return Err(invalid(format!("tag {id}: zero quaternion")));
        }
        let (w, x, y, z) = (w / n, x / n, y / n, z / n);
        #[rustfmt::skip]
        let r = Matrix3::new(
            1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w),
            2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w),
            2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y),
        );
        let c = |k| num(&format!("/pose/translation/{k}"));
        let position = Vector3::new(c("x")?, c("y")?, c("z")?);
        layout.insert(Tag {
            id,
            field_to_tag: transform(&r, &position),
        });
    }
    let dimension = |key: &str, default: f64| match doc.get(size).and_then(|f| f.get(key)) {
        None => Ok(default),
        Some(v) => to_float(v).ok_or_else(|| invalid(format!("{name}: bad field {key}"))),
    };
    let field = [
        dimension("length", FIELD_LENGTH_M)?,
        dimension("width", FIELD_WIDTH_M)?,
    ];
    let origin = if new {
        "field center"
    } else {
        layout.blue_corner_to_center(field[0], field[1]);
        "blue corner"
    };
    layout.check_in_field(field[0], field[1], name)?;
    Ok((layout, info("wpilib json", origin, Some(field))))
}

fn parse_json(name: &str, text: &str) -> Result<Value, LayoutError> {
    serde_json::from_str(text).map_err(|e| invalid(format!("{name}: {e}")))
}

fn tag_id(v: &Value) -> Option<i32> {
    i32::try_from(to_int(v)?).ok()
}

/// 16 numbers in row-major order, flat or in nested lists.
fn matrix4(v: &Value) -> Option<Matrix4<f64>> {
    fn flatten(v: &Value, out: &mut Vec<f64>) -> Option<()> {
        match v {
            Value::Array(a) => a.iter().try_for_each(|x| flatten(x, out)),
            _ => {
                out.push(to_float(v)?);
                Some(())
            }
        }
    }
    let mut numbers = Vec::new();
    flatten(v, &mut numbers)?;
    (numbers.len() == 16).then(|| Matrix4::from_row_slice(&numbers))
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn checked_rotation(r: &Matrix3<f64>, id: i32) -> Result<Matrix3<f64>, LayoutError> {
    let bad = || {
        invalid(format!(
            "tag {id}: rotation is not a proper rotation matrix"
        ))
    };
    let identity = Matrix3::identity();
    let orthonormal = (r * r.transpose())
        .iter()
        .zip(identity.iter())
        .all(|(a, b): (&f64, &f64)| (a - b).abs() <= 1e-3 + 1e-5 * b.abs());
    if !orthonormal || (r.determinant() - 1.0).abs() > 1e-3 {
        return Err(bad());
    }
    let svd = r.svd(true, true); // re-orthonormalize rounding in the file
    Ok(svd.u.ok_or_else(bad)? * svd.v_t.ok_or_else(bad)?)
}

/// A field point's pixel in full-sensor coordinates, and its depth.
pub fn project(
    point_field: &Vector3<f64>,
    cam_to_field: &Matrix4<f64>,
    camera_matrix: &Matrix3<f64>,
) -> (Vector2<f64>, f64) {
    let p = WPI_TO_CV * (rotation(cam_to_field) * point_field + translation(cam_to_field));
    let z = if p.z.abs() < 1e-9 { 1e-9 } else { p.z };
    ((camera_matrix * p).xy() / z, p.z)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedTag {
    pub tag_id: i32,
    /// Black square, full-sensor pixels.
    pub corners: [Vector2<f64>; 4],
    pub distance: f64,
    /// Vertical span including the quiet zone (full-sensor rows).
    pub top: f64,
    pub bottom: f64,
    pub fully_in_frame: bool,
    pub side_px: f64,
}

pub const DEFAULT_MAX_DISTANCE_M: f64 = 10.0;
pub const DEFAULT_MAX_VIEW_ANGLE_DEG: f64 = 75.0;

/// Tags in front of the camera, facing it, at least partly on the sensor.
pub fn visible_tags(
    cfg: &Config,
    layout: &Layout,
    field_to_cam: &Matrix4<f64>,
    max_distance: f64,
    max_view_angle_deg: f64,
) -> Vec<ProjectedTag> {
    let cam_pos = translation(field_to_cam);
    let cam_to_field = rigid_inverse(field_to_cam);
    let cos_max = max_view_angle_deg.to_radians().cos();
    let (sensor_w, sensor_h) = (f64::from(SENSOR_W), f64::from(SENSOR_H));
    let project_tag = |tag: &Tag| {
        let to_cam = cam_pos - tag.position();
        let distance = to_cam.norm();
        if !(0.15..=max_distance).contains(&distance)
            || tag.normal().dot(&(to_cam / distance)) < cos_max
        {
            return None;
        }
        let projected = tag
            .corners_field(cfg.tag_size_m)
            .map(|p| project(&p, &cam_to_field, &cfg.camera_matrix));
        if projected.iter().any(|(_, z)| *z < 0.1) {
            return None;
        }
        let corners = projected.map(|(uv, _)| uv);
        let b = CornerBounds::of(&corners);
        if b.right < 0.0 || b.left > sensor_w || b.bottom < 0.0 || b.top > sensor_h {
            return None;
        }
        let q = b.quiet_zone;
        let (top, bottom) = (b.top - q, b.bottom + q);
        Some(ProjectedTag {
            tag_id: tag.id,
            corners,
            distance,
            top,
            bottom,
            fully_in_frame: b.left - q >= 0.0
                && b.right + q < sensor_w
                && top >= 0.0
                && bottom < sensor_h,
            side_px: b.side,
        })
    };
    layout.tags.iter().filter_map(project_tag).collect()
}

/// Pixel extent of a projected tag's black square.
pub(crate) struct CornerBounds {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
    /// Mean side length.
    pub side: f64,
    /// Width of the white border the detector needs.
    pub quiet_zone: f64,
}

impl CornerBounds {
    pub fn of(corners: &[Vector2<f64>; 4]) -> Self {
        let min = |f: fn(&Vector2<f64>) -> f64| corners.iter().map(f).fold(f64::INFINITY, f64::min);
        let max =
            |f: fn(&Vector2<f64>) -> f64| corners.iter().map(f).fold(f64::NEG_INFINITY, f64::max);
        let side = (0..4)
            .map(|i| (corners[i] - corners[(i + 3) % 4]).norm())
            .sum::<f64>()
            / 4.0;
        Self {
            left: min(|c| c.x),
            right: max(|c| c.x),
            top: min(|c| c.y),
            bottom: max(|c| c.y),
            side,
            quiet_zone: side / 8.0 + 2.0,
        }
    }
}
