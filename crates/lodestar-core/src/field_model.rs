//! What stands on the field: AdvantageScope's 3D models, which also say where the tags are.
use crate::Result;
use crate::flash::curl;
use crate::sight::{Scene, Sight, Tops};
use flate2::read::DeflateDecoder;
use lodestone_common::field::{Layout, Tag};
use lodestone_common::geometry::{rot_x, rot_y, rot_z, transform};
use nalgebra::{Matrix3, Matrix4, Quaternion, UnitQuaternion, Vector3};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

const RELEASES: &str =
    "https://api.github.com/repos/Mechanical-Advantage/AdvantageScopeAssets/releases?per_page=100";
/// The first game whose model has the tags in it.
const FIRST_YEAR: u32 = 2026;
/// More than any of them unpacks to.
const MOST_BYTES: u64 = 200_000_000;
/// Something fainter than this can be seen through, such as polycarbonate.
const SEE_THROUGH: f64 = 0.5;
/// Screws and such can't hide a tag.
const SMALLEST_PART_M: f32 = 0.02;

const HIGHEST_M: f32 = 2.5;

type Point = Vector3<f32>;
pub(crate) type Triangle = [Point; 3];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listed {
    /// Such as "2026", or "2025 AndyMark" for one of several.
    pub name: String,
    pub file: String,
    url: String,
    /// Its SHA-256, if GitHub says.
    digest: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

/// "Field3d_2025FRCFieldAndyMarkV3.zip" is of 2025, and called "2025 AndyMark".
fn name_of(file: &str) -> Option<(u32, String)> {
    let rest = file.strip_prefix("Field3d_")?.strip_suffix(".zip")?;
    let (year, kind) = rest.split_at_checked(4)?;
    let kind = kind.strip_prefix("FRCField")?;
    let kind = kind.trim_end_matches(|c: char| c.is_ascii_digit());
    let name = format!("{year} {}", kind.strip_suffix('V')?);
    Some((year.parse().ok()?, name.trim().into()))
}

/// The FRC fields of the newest set, newest first.
fn pick(releases: Vec<Release>) -> Vec<Listed> {
    let number =
        |r: &Release| -> Option<u32> { r.tag_name.strip_prefix("default-assets-v")?.parse().ok() };
    let newest = releases.into_iter().filter(|r| number(r).is_some());
    let assets = newest.max_by_key(number).map_or(vec![], |r| r.assets);
    let mut all: Vec<Listed> = assets
        .into_iter()
        .filter_map(|a| {
            let (year, name) = name_of(&a.name)?;
            (year >= FIRST_YEAR).then_some(Listed {
                name,
                file: a.name,
                url: a.browser_download_url,
                digest: a.digest,
            })
        })
        .collect();
    all.sort_by(|a, b| b.name[..4].cmp(&a.name[..4]).then(a.name.cmp(&b.name)));
    all
}

fn fetch(args: &[&str]) -> Result<Vec<u8>> {
    let out = curl(args).output();
    let out = out.map_err(|e| format!("Can't run curl, which downloads fields: {e}"))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Can't get the field: {}", said.trim()));
    }
    Ok(out.stdout)
}

/// The fields that can be downloaded.
pub fn list() -> Result<Vec<Listed>> {
    let out = fetch(&["--max-time", "20", RELEASES])?;
    let releases = serde_json::from_slice(&out);
    Ok(pick(releases.map_err(|e| {
        format!("Can't read GitHub's list of fields: {e}")
    })?))
}

/// The fields that were downloaded into `dir`, newest first.
pub fn kept(dir: &Path) -> Vec<Listed> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    let names = files.filter_map(|f| f.file_name().into_string().ok());
    let mut all: Vec<Listed> = names
        .filter_map(|file| {
            let (_, name) = name_of(&file)?;
            let (url, digest) = (String::new(), None);
            Some(Listed {
                name,
                file,
                url,
                digest,
            })
        })
        .collect();
    all.sort_by(|a, b| b.file.cmp(&a.file));
    // Of the versions of one field, only the newest
    all.dedup_by(|a, b| a.name == b.name);
    all
}

/// Downloads it into `dir`, unless it's there already.
pub fn get(dir: &Path, field: &Listed) -> Result<PathBuf> {
    if name_of(&field.file).is_none() || field.file.contains(['/', '\\']) {
        return Err(format!("{} isn't a field.", field.file));
    }
    let path = dir.join(&field.file);
    if path.exists() {
        return Ok(path);
    }
    let zip = fetch(&["--max-time", "300", &field.url])?;
    if let Some(wanted) = field
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
    {
        let hash: String = Sha256::digest(&zip)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if hash != wanted {
            return Err("The field didn't download correctly. Try again.".into());
        }
    }
    let save = |e| format!("Can't save the field in {}: {e}", dir.display());
    fs::create_dir_all(dir).map_err(save)?;
    let new = path.with_extension("new");
    fs::write(&new, zip).map_err(save)?;
    fs::rename(new, &path).map_err(save)?;
    Ok(path)
}

/// A field's tags, and everything on it that light doesn't get through.
pub struct Field {
    pub layout: Layout,
    /// Along x and y, in m.
    pub size: [f64; 2],
    pub(crate) scene: Scene,
    /// What was worked out last, and for which robot. It takes a second or two.
    sight: Mutex<Option<([f64; 7], Arc<Sight>)>>,
}

/// What to draw a field from above with.
#[derive(Debug, Serialize)]
pub struct Overview {
    pub size: [f64; 2],
    pub tags: Vec<TagPlace>,
    pub tops: Tops,
}

#[derive(Debug, Serialize)]
pub struct TagPlace {
    pub id: i32,
    pub x: f64,
    pub y: f64,
    /// Where its face points, in radians.
    pub yaw: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct About {
    #[serde(default)]
    rotations: Vec<Turn>,
    #[serde(default)]
    position: [f64; 3],
    width_inches: f64,
    height_inches: f64,
    #[serde(default)]
    april_tags: Vec<ListedTag>,
    #[serde(default)]
    game_pieces: Vec<GamePiece>,
}

#[derive(Deserialize)]
struct Turn {
    axis: String,
    degrees: f64,
}

#[derive(Deserialize)]
struct ListedTag {
    variant: String,
    id: i32,
    rotations: Vec<Turn>,
    position: [f64; 3],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GamePiece {
    #[serde(default)]
    staged_objects: Vec<String>,
}

/// One after the other, each around the field's axes.
fn turned(turns: &[Turn]) -> Matrix3<f64> {
    turns.iter().fold(Matrix3::identity(), |r, t| {
        let a = t.degrees.to_radians();
        let turn = match t.axis.as_str() {
            "x" => rot_x(a),
            "y" => rot_y(a),
            _ => rot_z(a),
        };
        turn * r
    })
}

impl Field {
    /// Reads one of AdvantageScope's field files.
    pub fn open(path: &Path) -> Result<Self> {
        let zip = fs::read(path).map_err(|e| format!("Can't read {}: {e}", path.display()))?;
        Self::read(&zip)
    }

    fn read(zip: &[u8]) -> Result<Self> {
        let part = |name| {
            unzip(zip, name).ok_or("This isn't one of AdvantageScope's 3D fields.".to_string())
        };
        let about: About = serde_json::from_slice(&part("config.json")?)
            .map_err(|e| format!("Can't read what the field file says about itself: {e}"))?;
        let mut layout = Layout::default();
        for t in &about.april_tags {
            if t.variant != "36h11-6.5in" {
                return Err(format!("Tag {} of this field isn't an FRC tag.", t.id));
            }
            let field_to_tag = transform(&turned(&t.rotations), &Vector3::from(t.position));
            layout.insert(Tag {
                id: t.id,
                field_to_tag,
            });
        }
        if layout.is_empty() {
            return Err(
                "This field file doesn't say where the tags are. Fields from 2026 on do.".into(),
            );
        }
        let pieces = about.game_pieces.iter().flat_map(|g| &g.staged_objects);
        let to_field = transform(&turned(&about.rotations), &Vector3::from(about.position));
        let model = Glb::read(&part("model.glb")?).ok_or("Can't read this field's 3D model.")?;
        let triangles = model.solid(&to_field, &pieces.cloned().collect());
        let triangles = triangles.ok_or("Can't read this field's 3D model.")?;
        Ok(Self {
            layout,
            size: [about.width_inches * 0.0254, about.height_inches * 0.0254],
            scene: Scene::new(triangles),
            sight: Mutex::default(),
        })
    }

    /// See [`Sight::new`].
    pub(crate) fn sight(
        &self,
        [lowest, highest]: [f64; 2],
        height: f64,
        far: f64,
        slant: f64,
        tag_size: f64,
        radius: f64,
    ) -> Arc<Sight> {
        let of = [lowest, highest, height, far, slant, tag_size, radius];
        let mut last = self.sight.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((for_these, sight)) = &*last
            && *for_these == of
        {
            return sight.clone();
        }
        let heights = [lowest, highest];
        let sight = Sight::new(self, heights, height, far, slant, tag_size, radius);
        let sight = Arc::new(sight);
        *last = Some((of, sight.clone()));
        sight
    }

    pub fn overview(&self) -> Overview {
        let tag = |t: &Tag| {
            let (at, face) = (t.position(), t.normal());
            TagPlace {
                id: t.id,
                x: at.x,
                y: at.y,
                yaw: face.y.atan2(face.x),
            }
        };
        Overview {
            size: self.size,
            tags: self.layout.tags().iter().map(tag).collect(),
            tops: Tops::of(self),
        }
    }

    /// Only tags, with nothing between them.
    #[cfg(test)]
    pub(crate) fn empty(layout: Layout) -> Self {
        use lodestone_common::config::{FIELD_LENGTH_M, FIELD_WIDTH_M};
        Self {
            layout,
            size: [FIELD_LENGTH_M, FIELD_WIDTH_M],
            scene: Scene::new(vec![]),
            sight: Mutex::default(),
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    let b = b.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(b.try_into().ok()?).into())
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    let b = b.get(at..at.checked_add(4)?)?;
    u32::from_le_bytes(b.try_into().ok()?).try_into().ok()
}

/// One file out of a zip.
fn unzip(zip: &[u8], name: &str) -> Option<Vec<u8>> {
    // The list of files is at the end, before a comment of up to 64 KiB
    let from = zip.len().saturating_sub(22 + 65_535);
    let end = from + zip[from..].windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let mut at = u32_at(zip, end + 16)?;
    for _ in 0..u16_at(zip, end + 10)? {
        if zip.get(at..at + 4)? != b"PK\x01\x02" {
            return None;
        }
        let [long, extra, comment] = [28, 30, 32].map(|i| u16_at(zip, at + i));
        let long = long?;
        if zip.get(at + 46..at + 46 + long)? == name.as_bytes() {
            let start = u32_at(zip, at + 42)?;
            let data = start + 30 + u16_at(zip, start + 26)? + u16_at(zip, start + 28)?;
            let data = zip.get(data..data.checked_add(u32_at(zip, at + 20)?)?)?;
            let mut out = Vec::new();
            match u16_at(zip, at + 10)? {
                0 => out.extend(data),
                8 => {
                    let mut all = DeflateDecoder::new(data).take(MOST_BYTES);
                    all.read_to_end(&mut out).ok()?;
                }
                _ => return None,
            }
            return Some(out);
        }
        at += 46 + long + extra? + comment?;
    }
    None
}

// ---- the 3D model, in the binary form of glTF 2.0

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Parts {
    nodes: Vec<Node>,
    scenes: Vec<Root>,
    meshes: Vec<Mesh>,
    materials: Vec<Material>,
    accessors: Vec<Accessor>,
    buffer_views: Vec<View>,
    extensions_required: Vec<String>,
}

#[derive(Deserialize)]
struct Root {
    #[serde(default)]
    nodes: Vec<usize>,
}

#[derive(Deserialize)]
struct Node {
    #[serde(default)]
    name: String,
    mesh: Option<usize>,
    #[serde(default)]
    children: Vec<usize>,
    matrix: Option<[f64; 16]>,
    translation: Option<[f64; 3]>,
    rotation: Option<[f64; 4]>,
    scale: Option<[f64; 3]>,
}

#[derive(Deserialize)]
struct Mesh {
    primitives: Vec<Primitive>,
}

#[derive(Deserialize)]
struct Primitive {
    attributes: Attributes,
    indices: Option<usize>,
    material: Option<usize>,
    mode: Option<u32>,
}

#[derive(Deserialize)]
struct Attributes {
    #[serde(rename = "POSITION")]
    position: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Material {
    alpha_mode: Option<String>,
    pbr_metallic_roughness: Option<Surface>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Surface {
    base_color_factor: Option<[f64; 4]>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Accessor {
    buffer_view: usize,
    #[serde(default)]
    byte_offset: usize,
    component_type: u32,
    count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    #[serde(default)]
    byte_offset: usize,
    byte_stride: Option<usize>,
}

struct Glb {
    parts: Parts,
    data: Vec<u8>,
}

impl Node {
    fn to_parent(&self) -> Matrix4<f64> {
        if let Some(m) = self.matrix {
            return Matrix4::from_column_slice(&m);
        }
        let [x, y, z, w] = self.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let turn = UnitQuaternion::from_quaternion(Quaternion::new(w, x, y, z));
        let scale = Matrix3::from_diagonal(&self.scale.unwrap_or([1.0; 3]).into());
        let turn = turn.to_rotation_matrix().into_inner() * scale;
        transform(&turn, &self.translation.unwrap_or_default().into())
    }
}

impl Material {
    fn hides(&self) -> bool {
        let color = self.pbr_metallic_roughness.as_ref();
        let color = color.and_then(|s| s.base_color_factor);
        self.alpha_mode.as_deref() != Some("BLEND") || color.is_none_or(|c| c[3] >= SEE_THROUGH)
    }
}

impl Glb {
    fn read(file: &[u8]) -> Option<Self> {
        if file.get(..4)? != b"glTF" {
            return None;
        }
        let long = u32_at(file, 12)?;
        let parts: Parts = serde_json::from_slice(file.get(20..20 + long)?).ok()?;
        let data = file.get(28 + long..)?.to_vec();
        parts
            .extensions_required
            .is_empty()
            .then_some(Self { parts, data })
    }

    /// Everything that can hide something, without the game pieces.
    fn solid(&self, to_field: &Matrix4<f64>, pieces: &HashSet<String>) -> Option<Vec<Triangle>> {
        let mut out = Vec::new();
        let first = self.parts.scenes.first()?;
        let mut next: Vec<_> = first.nodes.iter().map(|&n| (n, *to_field, 0)).collect();
        while let Some((i, to_field, depth)) = next.pop() {
            let node = self.parts.nodes.get(i)?;
            // three.js, which AdvantageScope uses, puts these names together differently
            let name = node
                .name
                .replace(' ', "_")
                .replace([':', '[', ']', '.', '/'], "");
            if pieces.contains(&name) || pieces.contains(&node.name) || is_piece(&name, pieces) {
                continue;
            }
            if depth > 64 {
                return None;
            }
            let to_field = to_field * node.to_parent();
            next.extend(node.children.iter().map(|&c| (c, to_field, depth + 1)));
            if let Some(mesh) = node.mesh {
                self.add(self.parts.meshes.get(mesh)?, &to_field.cast(), &mut out)?;
            }
        }
        Some(out)
    }

    fn add(&self, mesh: &Mesh, to_field: &Matrix4<f32>, out: &mut Vec<Triangle>) -> Option<()> {
        for q in &mesh.primitives {
            let material = q.material.and_then(|m| self.parts.materials.get(m));
            if !material.is_none_or(Material::hides) || q.mode.unwrap_or(4) != 4 {
                continue;
            }
            let points = self.points(q.attributes.position, to_field)?;
            let (low, high) = bounds(points.iter());
            if (high - low).max() < SMALLEST_PART_M {
                continue;
            }
            let order = match q.indices {
                Some(i) => self.order(i)?,
                None => (0..points.len()).collect(),
            };
            for t in order.as_chunks::<3>().0 {
                let t = [*points.get(t[0])?, *points.get(t[1])?, *points.get(t[2])?];
                let (low, high) = bounds(t.iter());
                // The carpet, and what's above every tag and lens, hides nothing
                if high.z > 0.02 && low.z < HIGHEST_M {
                    out.push(t);
                }
            }
        }
        Some(())
    }

    fn place(&self, a: &Accessor, size: usize) -> Option<impl Fn(usize) -> usize> {
        let view = self.parts.buffer_views.get(a.buffer_view)?;
        let start = view.byte_offset.checked_add(a.byte_offset)?;
        let step = view.byte_stride.unwrap_or(size);
        // So that a damaged file can't ask for more than there is
        let end = a.count.checked_mul(step)?.checked_add(start)?;
        (end <= self.data.len().checked_add(step)?).then_some(move |i| start + i * step)
    }

    fn points(&self, accessor: usize, to_field: &Matrix4<f32>) -> Option<Vec<Point>> {
        let a = self.parts.accessors.get(accessor)?;
        if a.component_type != 5126 {
            return None;
        }
        let place = self.place(a, 12)?;
        let one = |i| {
            let b = self.data.get(place(i)..place(i) + 12)?;
            let v = |k: usize| f32::from_le_bytes([b[k], b[k + 1], b[k + 2], b[k + 3]]);
            let p = to_field * nalgebra::Vector4::new(v(0), v(4), v(8), 1.0);
            Some(p.xyz())
        };
        (0..a.count).map(one).collect()
    }

    fn order(&self, accessor: usize) -> Option<Vec<usize>> {
        let a = self.parts.accessors.get(accessor)?;
        let size = match a.component_type {
            5121 => 1,
            5123 => 2,
            5125 => 4,
            _ => return None,
        };
        let place = self.place(a, size)?;
        let one = |i| match size {
            1 => self.data.get(place(i)).map(|&b| b.into()),
            2 => u16_at(&self.data, place(i)),
            _ => u32_at(&self.data, place(i)),
        };
        (0..a.count).map(one).collect()
    }
}

/// Every copy of a game piece has the same name in the file, and a number in the list.
fn is_piece(name: &str, pieces: &HashSet<String>) -> bool {
    pieces.contains(&format!("{name}_1"))
}

pub(crate) fn bounds<'a>(points: impl Iterator<Item = &'a Point>) -> (Point, Point) {
    let start = (
        Point::repeat(f32::INFINITY),
        Point::repeat(f32::NEG_INFINITY),
    );
    points.fold(start, |(low, high), p| (low.inf(p), high.sup(p)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lodestone_common::field::{DEFAULT_LAYOUT, resolve_layout};

    #[test]
    fn picks_the_newest_fields() {
        let release = |tag: &str, files: &[&str]| Release {
            tag_name: tag.into(),
            assets: (files.iter())
                .map(|f| Asset {
                    name: f.to_string(),
                    browser_download_url: String::new(),
                    digest: None,
                })
                .collect(),
        };
        let all = pick(vec![
            release("default-assets-v9", &["Field3d_2026FRCFieldV1.zip"]),
            release("frc-6328-assets-v12", &["Field3d_2030FRCFieldV1.zip"]),
            release(
                "default-assets-v10",
                &[
                    "Field2d_2026FRCFieldV2.zip",
                    "Field3d_2025FRCFieldWeldedV3.zip",
                    "Field3d_2026FRCFieldV2.zip",
                    "Field3d_20262027FTCFieldV1.zip",
                    "Field3d_2027FRCFieldWeldedV1.zip",
                    "Field3d_2027FRCFieldAndyMarkV1.zip",
                ],
            ),
        ]);
        let names: Vec<_> = all.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["2027 AndyMark", "2027 Welded", "2026"]);
        assert!(pick(vec![]).is_empty());
    }

    #[test]
    fn refuses_other_files() {
        assert!(Field::read(b"").is_err());
        assert!(Field::read(&[b'P'; 100]).is_err());
        let empty_zip = [b"PK\x05\x06".as_slice(), &[0; 18]].concat();
        assert!(Field::read(&empty_zip).is_err());
    }

    /// `LODESTAR_FIELD` is a downloaded Field3d_2026FRCFieldV2.zip.
    #[test]
    #[ignore = "needs AdvantageScope's 2026 field"]
    fn reads_the_2026_field() {
        let path = std::env::var_os("LODESTAR_FIELD").expect("LODESTAR_FIELD");
        let time = std::time::Instant::now();
        let field = Field::open(Path::new(&path)).unwrap();
        println!(
            "{} triangles in {:.1?}",
            field.scene.triangles.len(),
            time.elapsed()
        );
        let ours = resolve_layout(DEFAULT_LAYOUT, &[])
            .unwrap()
            .load()
            .unwrap()
            .0;
        assert_eq!(field.layout.len(), ours.len());
        for t in ours.tags() {
            let theirs = field.layout.get(t.id).unwrap();
            let off = (t.position() - theirs.position()).norm();
            assert!(off < 0.005, "tag {}: {off}", t.id);
            assert!(t.normal().dot(&theirs.normal()) > 0.9999, "tag {}", t.id);
        }
        let (low, high) = bounds(field.scene.triangles.iter().flatten());
        println!("{low:?} {high:?}");
        assert!(low.x < -8.0 && high.x > 8.0 && high.z > 1.5 && high.z < 5.0);
    }

    #[test]
    #[ignore = "downloads from GitHub"]
    fn downloads_a_field() {
        let dir = std::env::temp_dir().join(format!("lodestar-field-{}", std::process::id()));
        let all = list().unwrap();
        println!("{all:?}");
        let path = get(&dir, all.last().unwrap()).unwrap();
        let tags = Field::open(&path).unwrap().layout.len();
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(tags, 32);
    }
}
