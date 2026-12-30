//! Loads the glTF 2.0 and JSON assets produced by OpenKumite's Game data screen.
//! The per-game converter crates handle disc formats.
//!
//! - [`Character`]: skinned mesh, skeleton, every animation (`motion_NNN`, `common_NNN`) as 60 fps tracks.
//! - [`Stage`]: arena geometry flattened into world-space meshes, plus the camera-centred backdrop ("sky")
//!   and, for Force stages, the event nodes (glTF extras).
//!
//! Space: glTF metres, y up (the converters already applied the original hardware → glTF axis change).

pub mod avi;
pub mod console;
pub mod vf4;
pub use kumite_assets::sound;

use anyhow::{bail, Context, Result};
use glam::{Mat4, Quat, Vec3};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// The converted data's layout this engine reads (manifest.json `format`).
pub const FORMAT: u64 = 8;

/// Asset root (`assets/` from convert_all).
#[derive(Clone, Debug)]
pub struct Assets {
    pub root: PathBuf,
}

impl Assets {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        if !kumite_fs::exists(&root.join("manifest.json")) {
            bail!("{} holds no converted game (no manifest.json). Open Game data in OpenKumite and choose your disc image.", root.display());
        }
        let format = kumite_fs::read(&root.join("manifest.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).and_then(|m| m["format"].as_u64()).unwrap_or(0);
        if format < FORMAT {
            bail!("{} holds an older conversion (format {format}, this OpenKumite reads {FORMAT}). Open Game data and choose Convert again.", root.display());
        }
        Ok(Self { root })
    }
    /// The fingerprint of what a fight reads (manifest.json's, from convert_all; empty when it has none).
    pub fn fingerprint(&self) -> String {
        let manifest = kumite_fs::read(&self.root.join("manifest.json")).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        manifest.and_then(|m| m["fingerprint"].as_str().map(str::to_string)).unwrap_or_default()
    }

    pub fn character(&self, model_record: usize) -> Result<Character> {
        Character::load(&self.root.join(format!("characters/model_{model_record:03}.glb")))
    }
    /// A character glb by file name (`characters/<file>`: the attract embu's own meshes).
    pub fn character_file(&self, file: &str) -> Result<Character> {
        // (a plain file name only: one with a folder or a root in it would read outside `characters/`)
        if std::path::Path::new(file).file_name() != Some(file.as_ref()) {
            bail!("a character file that is not a plain file name: {file:?}");
        }
        Character::load(&self.root.join("characters").join(file))
    }
    pub fn stage(&self, id: usize) -> Result<Stage> {
        Stage::load(&self.root.join(format!("stages/stage_{id:02}.glb")))
    }
    /// The arcade game's stage that stands in for stage `id` (the arcade pack's `arcade/stage_NN.glb`), when there
    /// is one.
    pub fn arcade_stage(&self, id: usize) -> Option<Result<Stage>> {
        let path = self.root.join(format!("arcade/stage_{id:02}.glb"));
        kumite_fs::exists(&path).then(|| Stage::load(&path))
    }
    /// The arcade ROM set's arena that no stage of its game uses (the arcade pack's `arcade/hidden.glb`), when the
    /// pack has it.
    pub fn arcade_hidden(&self) -> Option<Result<Stage>> {
        let path = self.root.join("arcade/hidden.glb");
        kumite_fs::exists(&path).then(|| Stage::load(&path))
    }
    /// A JSON file under `gamedata/`, deserialised into `T`.
    pub fn gamedata<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<T> {
        let p = self.root.join("gamedata").join(name);
        let b = kumite_fs::read(&p).with_context(|| format!("opening {}", p.display()))?;
        Ok(serde_json::from_slice(&b)?)
    }
}

/// RGBA8 image (alpha 0 = transparent texel, the original hardware's colour-0 rule).
#[derive(Clone, Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SkinVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    pub joints: [u16; 4],
    pub weights: [f32; 4],
    /// The vertex normal (bind pose; zero when the model has none).
    pub normal: [f32; 3],
    /// Tekken Tag's fighters (TEXCOORD_1, TEXCOORD_2; zero elsewhere): how far its depth lies behind it (metres), its
    /// lighting (0 lit, 1 the texture as it is, 2 environment-mapped, 3 lit with a highlight, 4 the highlight alone),
    /// and the highlight's strength and squarings or the environment map's size in the texture.
    pub look: [f32; 4],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// Tekken Tag's floor cell: its centre (x, z), its level of detail (0: every level) and the floor's count of
    /// levels (0: not a floor cell)
    pub cell: [f32; 4],
    /// Tekken Tag's arena: the normal and (w) how its texture coordinates are made from it (material extras `env`:
    /// 1, 2, 4 or 8; 0 as stored)
    pub normal: [f32; 4],
}

/// Tekken Tag's floor cells (0x340070, 0x341218, 0x340408), metres: a cell shows the level of detail of its square's
/// mean depth (the square `half` each way from its centre) past `limits`; laid in a window of `window` cells of
/// `cell` around the fight, cells as far as `reach` from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloorLevels {
    pub limits: [f32; 4],
    pub half: [f32; 2],
    pub cell: [f32; 2],
    pub window: Option<[f32; 2]>,
    pub reach: f32,
}

/// A node of the skeleton with its rest transform.
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub translation: Vec3,
    pub rotation: Quat,
}

/// One animation, sampled once per 60 Hz frame (the converter writes one key per game frame).
#[derive(Clone, Debug, Default)]
pub struct Clip {
    pub name: String,
    pub frames: usize,
    /// Per node: rotation per frame, or `None` if the node keeps its rest rotation.
    pub rotations: Vec<Option<Vec<Quat>>>,
    /// Per node: translation per frame (the root's: root motion; Tekken Tag's scenes' face nodes' places).
    pub translations: Vec<Option<Vec<Vec3>>>,
    /// Per node: scale per frame (Tekken Tag's scenes' face nodes), else none.
    pub scales: Vec<Option<Vec<Vec3>>>,
    /// Tekken Tag: each frame's 57 channels as the game keeps them (animation extras `angles`: the root's heading,
    /// height and distance, then the 18 joint slots' x, y, z, 65536 a turn); empty when the file has none.
    pub angles: Vec<[u16; 57]>,
    /// Tekken 3: each frame's 49 channels as the PS1 decodes them (animation extras `channels`, 0x80038B4C: the root,
    /// the hands' and feet's targets, their twists, ten joints' x, y, z); empty when the file has none.
    pub channels: Vec<[i16; 49]>,
}

impl Clip {
    /// A clip that moves nothing on a skeleton of `nodes`: what stands in for one that cannot be read.
    fn still(name: &str, nodes: usize) -> Self {
        Self { name: name.to_string(), rotations: vec![None; nodes], translations: vec![None; nodes], scales: vec![None; nodes], ..Self::default() }
    }
}

type MakeClip = Box<dyn Fn() -> Clip + Send + Sync>;

/// A character's clip, made when it is first looked at: a Tekken Tag fighter has some 1,400, a file each, and a fight
/// plays a few dozen of them.
#[derive(Clone)]
pub struct LazyClip(Arc<(OnceLock<Clip>, Option<MakeClip>)>);

impl LazyClip {
    fn new(make: impl Fn() -> Clip + Send + Sync + 'static) -> Self {
        Self(Arc::new((OnceLock::new(), Some(Box::new(make)))))
    }

    /// Whether it was looked at.
    pub fn is_made(&self) -> bool {
        self.0 .0.get().is_some()
    }
}

impl From<Clip> for LazyClip {
    fn from(clip: Clip) -> Self {
        Self(Arc::new((OnceLock::from(clip), None)))
    }
}

impl std::ops::Deref for LazyClip {
    type Target = Clip;
    fn deref(&self) -> &Clip {
        self.0 .0.get_or_init(|| self.0 .1.as_ref().map_or_else(Clip::default, |make| make()))
    }
}

impl std::ops::DerefMut for LazyClip {
    fn deref_mut(&mut self) -> &mut Clip {
        if Arc::get_mut(&mut self.0).is_none_or(|c| c.0.get().is_none()) {
            *self = Self::from(Clip::clone(self));
        }
        // (its own now, and made)
        #[allow(clippy::expect_used)]
        Arc::get_mut(&mut self.0).and_then(|c| c.0.get_mut()).expect("a clip just made")
    }
}

impl std::fmt::Debug for LazyClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0 .0.fmt(f)
    }
}

/// How a donor's tracks go onto a skeleton, node by node ([`Character::with_clips_of`]).
struct Onto {
    /// The donor's node of each node's name, and whether the node is the root.
    from: Vec<(Option<usize>, bool)>,
    size: f32,
}

impl Onto {
    fn new(nodes: &[Node], donor: &[Node]) -> Self {
        let from = nodes.iter().map(|n| (donor.iter().position(|o| o.name == n.name).filter(|_| !n.name.starts_with("bone_")), n.parent.is_none())).collect();
        let leg = |nodes: &[Node]| nodes.iter().filter(|n| n.name == "shin_A" || n.name == "foot_A").map(|n| n.translation.length()).sum::<f32>();
        let size = if leg(donor) > 0.0 && leg(nodes) > 0.0 { leg(nodes) / leg(donor) } else { 1.0 };
        Self { from, size }
    }

    fn clip(&self, c: &Clip) -> Clip {
        fn pick<T: Clone>(from: &[(Option<usize>, bool)], v: &[Option<T>]) -> Vec<Option<T>> {
            from.iter().map(|j| j.0.and_then(|j| v.get(j)?.clone())).collect()
        }
        // (the root's scaled to this skeleton; another node's, a scene's face, as it is)
        let place = |&(j, root): &(Option<usize>, bool)| Some(c.translations.get(j?)?.as_ref()?.iter().map(|t| if root { *t * self.size } else { *t }).collect());
        Clip {
            name: c.name.clone(),
            frames: c.frames,
            rotations: pick(&self.from, &c.rotations),
            translations: self.from.iter().map(place).collect(),
            scales: pick(&self.from, &c.scales),
            angles: c.angles.clone(),
            channels: c.channels.clone(),
        }
    }
}

/// gamedata/shadows.json (export_shadows): the fighters' shadow meshes, each with the model records it serves.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct Shadows {
    pub meshes: Vec<ShadowMesh>,
}

/// A shadow mesh: vertices in their joints' local axes (metres), triangles and quads.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct ShadowMesh {
    pub models: Vec<usize>,
    pub joints: Vec<String>,
    /// (joint, x, y, z).
    pub vertices: Vec<(usize, f32, f32, f32)>,
    pub triangles: Vec<[u32; 3]>,
    pub quads: Vec<[u32; 4]>,
}

impl Shadows {
    /// The mesh a model record casts (the Force soldiers: none).
    pub fn of(&self, record: usize) -> Option<&ShadowMesh> {
        self.meshes.iter().find(|m| m.models.contains(&record))
    }
}

/// Tekken Tag's wings (0x3DE4E0): six nodes (one wing's root, middle and tip, then the other's), and each frame of
/// their track their local turn and scale (x, y, z, w, sx, sy, sz).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct Wings {
    pub nodes: [usize; 6],
    pub frames: Vec<[[f32; 7]; 6]>,
}

/// A Tekken Tag fighter's swaying node (a belt, hair, cloth, a tail: the skin's extras `cloth`, from its pack's part
/// 10), as 0x34D258 moves it each drawn frame.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct ClothNode {
    pub node: usize,
    /// How much of its last frame's direction it keeps, and how much gravity pulls it (the rest goes back to its
    /// bind direction).
    pub keep: f32,
    pub gravity: f32,
    /// The frames its tip's place is averaged over.
    pub frames: i32,
    /// Its tip, this far along its x axis (m).
    pub length: f32,
    /// Its turns about y (max, min) and z (max, min) in radians; a pair alike: unlimited.
    pub limits: [f32; 4],
    /// Bit 2: turned about y first, then z.
    pub flags: u8,
    /// How much of the arena's wind it takes.
    #[serde(default)]
    pub wind: f32,
    /// How much longer along its x it is drawn pointing straight up, and straight down.
    #[serde(default)]
    pub stretch: [f32; 2],
    /// The [`ClothBody`]s that push it, in their order.
    #[serde(default)]
    pub bodies: Vec<usize>,
}

/// What pushes a Tekken Tag fighter's swaying nodes (the skin's extras `bodies`, from its pack's part 9).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct ClothBody {
    /// The node it moves with, and its place there.
    pub node: usize,
    pub matrix: Mat4,
    /// 0 an ellipsoid, 1 an upright elliptic cylinder (`radii.y` half its height), 2 a point the tip stays `radii.z` from.
    pub kind: u32,
    pub radii: Vec3,
}

/// A Tekken 3 fighter's link of hair, a tail or a skirt (the skin's extras `springs`), as 0x80037CBC swings it each
/// frame; its directions and turns in the PS1's axes (y down, z away: glTF's half a turn about x).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct Spring {
    pub node: usize,
    /// Its neutral turn on its parent (rows); the link points along its x.
    pub turn: [[f32; 3]; 3],
    /// How it swings; none: held neutral.
    #[serde(default)]
    pub swing: Option<Swing>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct Swing {
    /// Of 256: how much it keeps where its tip was, and how much gravity pulls it (the rest goes back to neutral).
    pub lag: f32,
    pub gravity: f32,
    /// Its tip along its x (mm).
    pub length: f32,
    /// The pull's direction: of 256, how much of it is level.
    pub pull: i32,
    /// The signs of z, x (yaw), y, the level length (pitch), then of the yaw and the pitch.
    pub signs: [f32; 6],
    /// The thigh it is kept off (a node), the point on it, and the signs of the yaw and the pitch (its 5th and 6th)
    /// that say which side is past it.
    #[serde(default)]
    pub thigh: Option<usize>,
    #[serde(default)]
    pub point: [f32; 3],
    #[serde(default)]
    pub limit_order: [f32; 6],
    /// The signs with the thigh behind it: the thigh's, its own.
    #[serde(default)]
    pub behind: Option<[[f32; 6]; 2]>,
    /// A dress's panel: the knees it hangs between.
    #[serde(default)]
    pub knees: Option<[usize; 2]>,
    /// It turns up and down only.
    #[serde(default)]
    pub no_yaw: bool,
    /// The least pitch, and the most of both turns either way (65536 a turn).
    #[serde(default)]
    pub min_pitch: Option<f32>,
    #[serde(default)]
    pub clamp: Option<f32>,
}

#[derive(Clone)]
pub struct Character {
    pub name: String,
    pub nodes: Vec<Node>,
    /// Node order with parents first.
    order: Vec<usize>,
    /// Skin joints (node indices) and their inverse bind matrices.
    pub joints: Vec<usize>,
    pub inverse_bind: Vec<Mat4>,
    pub vertices: Vec<SkinVertex>,
    pub indices: Vec<u32>,
    /// The indices from here on are the blended primitives' (material `BLEND`: Tekken Tag's), drawn after the others
    /// with their texture's alpha; `indices.len()` when there are none.
    pub blend_from: usize,
    /// Where the blended indices' kinds start: the multiplying ones (`shade`, Cd x As: GS ALPHA 0x89) from
    /// `blend_from`, the additive ones (Cs x As + Cd, 0x48) from `layers[0]`, the ordinary ones from `layers[1]`.
    pub layers: [usize; 2],
    pub texture: Image,
    /// A file of several pictures (Dead or Alive 2's costumes: one a material): each picture, and each primitive's
    /// picture and its indices' range (`[picture, start, end)`, in `indices`' order); both empty with one picture.
    pub textures: Vec<Image>,
    pub parts: Vec<[usize; 3]>,
    /// Dead or Alive 2's: each part's VU1 lighting (its primitive's extras `doa2_light`: the highlight's and the lights'
    /// scales, the colour scale rgba, the highlight's colour, 128 = 1, the program's variant (4 in packs before it) and
    /// the VU1 program, the batch's Q+0x24 (0 in packs before it); character.md 12), its vertices' `look` lighting 7;
    /// empty elsewhere.
    pub part_lights: Vec<[f32; 11]>,
    /// The texture's sampler asks for linear filtering (Tekken Tag's fighters: TEX1 0x61, 0x521CE0); else its texels
    /// are sharp.
    pub filtered: bool,
    /// Tekken Tag's Jin: the texels of his texture channel's other frame, the mark (the texture's extras `mark`: the
    /// rectangle x, y, w, h and where in the texture its marked texels are).
    pub mark: Option<[u32; 6]>,
    /// Tekken Tag's True Ogre and Devil: their wings (the skin's extras `wings`).
    pub wings: Option<Wings>,
    pub clips: Vec<LazyClip>,
    clip_index: HashMap<String, usize>,
    /// Tekken Tag's swaying nodes (none elsewhere).
    pub cloth: Vec<ClothNode>,
    pub cloth_bodies: Vec<ClothBody>,
    /// Tekken 4's cloth vertices (its primitives' extras `ps2_cloth`): each vertex and the particle it is.
    pub particles: Vec<(usize, usize)>,
    /// Tekken Tag's Unknown's wolf (the skin's extras `follow`): each wolf node and the body node whose turn it takes
    /// (0x34CC38), parents first.
    pub follow: Vec<[usize; 2]>,
    /// Tekken Tag's Mokujin's and Unknown's blades (the skin's extras `moveset`): each node and the moveset it is drawn
    /// with (0x34D108).
    pub blades: Vec<[usize; 2]>,
    /// Tekken 3: the 18 joint slots' places on their parents in the PS1's units (the skin's extras `slots`, P+0xF74 +
    /// 32 s + 0x14); empty when the file has none.
    pub slots: Vec<[i32; 3]>,
    /// Tekken 3: the links that swing live, parents first (the skin's extras `springs`; none in an older pack).
    pub springs: Vec<Spring>,
}

/// A converted Tekken 4 bone's parent, displacement and bind rotation.
pub type T4Bone = (Option<usize>, [f32; 3], [[f32; 3]; 3]);

/// Tekken 4's later passes over the same triangles (a blended coat on a reflecting one, decals), which its converter
/// writes as opaque ones 0.4 mm further out: taken out of `indices`, to be blended over the first. A part that lies
/// under other parts all over is their reflection, a picture of a ball: its own coordinates mean nothing.
fn overlays(vertices: &mut [SkinVertex], indices: &mut Vec<u32>, prims: &[[usize; 4]], size: [f32; 2]) -> Vec<u32> {
    let part = |at: usize| prims.iter().position(|&[_, list, start, n]| list == 0 && (start..start + n).contains(&at));
    let key = |t: &[u32; 3], vertices: &[SkinVertex], lift: f32, by: f32| {
        let mut k = t.map(|i| {
            let v = &vertices[i as usize];
            std::array::from_fn::<i32, 3, _>(|a| ((v.pos[a] - v.normal[a] * lift + by) * 5.).round() as i32)
        });
        k.sort_unstable();
        k
    };
    let triangles = indices.as_chunks::<3>().0.to_vec();
    let mut under: HashMap<_, Vec<usize>> = HashMap::new();
    for (i, t) in triangles.iter().enumerate() {
        under.entry(key(t, vertices, 0., 0.)).or_default().push(i);
    }
    // (a corner at the edge of a cell of the grid can round to either side)
    let base = |i: usize| (1..4).flat_map(|n| [0., 0.02, -0.02].map(|by| (n, by))).find_map(|(n, by)| under.get(&key(&triangles[i], vertices, 0.4 * n as f32, by))?.iter().copied().find(|&b| b != i));
    let mut covered = vec![std::collections::HashSet::new(); prims.len()];
    let (mut over, mut rest) = (Vec::new(), Vec::new());
    for (i, t) in triangles.iter().enumerate() {
        let Some(b) = base(i) else {
            rest.extend(t);
            continue;
        };
        over.extend(t);
        if let (Some(own), Some(below)) = (part(3 * i), part(3 * b))
            && own != below
        {
            covered[below].insert(b);
        }
    }
    for (&[_, _, start, n], covered) in prims.iter().zip(&covered) {
        if covered.len() * 20 < n / 3 * 17 || covered.is_empty() {
            continue;
        }
        let own: std::collections::BTreeSet<usize> = indices[start..start + n].iter().map(|&i| i as usize).collect();
        let [mut low, mut high] = [[f32::MAX; 2], [f32::MIN; 2]];
        for v in own.iter().map(|&i| vertices[i].uv) {
            (low, high) = (std::array::from_fn(|a| low[a].min(v[a])), std::array::from_fn(|a| high[a].max(v[a])));
        }
        // (the picture may be laid out twice side by side)
        let tall = (high[1] - low[1]) * size[1];
        let wide = ((high[0] - low[0]) * size[0]).min(tall);
        for i in own {
            let [x, y, z] = vertices[i].normal;
            // shortcut: the ball's middle faces front, back and both sides whatever the camera sees, the engine's
            // moving reflections (`look` 2) once every scene has PS2 lights
            let at = [0.5 + x * z * 0.96, 0.5 - y * 0.48];
            vertices[i].uv = [low[0] + at[0] * wide / size[0], low[1] + at[1] * tall / size[1]];
        }
    }
    *indices = rest;
    over
}

impl Character {
    /// A model's file bones (nodes `bone_NNN`): the file bone each hangs on, its place there (mm) and its bind turn (rows).
    pub fn t4_skeleton(&self) -> Vec<T4Bone> {
        let bones: Vec<usize> = (0..).map_while(|f| self.nodes.iter().position(|n| n.name == format!("bone_{f:03}"))).collect();
        let file = |n: usize| bones.iter().position(|&b| b == n);
        let rows = |q: Quat| {
            let m = glam::Mat3::from_quat(q);
            [0, 1, 2].map(|i| [m.x_axis[i], m.y_axis[i], m.z_axis[i]])
        };
        bones.iter().filter_map(|&n| self.nodes.get(n)).map(|n| (n.parent.and_then(file), n.translation.to_array(), rows(n.rotation))).collect()
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = kumite_fs::read(path).with_context(|| format!("loading {}", path.display()))?;
        Self::from_glb(&bytes).with_context(|| format!("loading {}", path.display()))
    }

    /// From a glb's bytes (any bytes: a bad file is an error, never a panic).
    pub fn from_glb(bytes: &[u8]) -> Result<Self> {
        unpanic(|| Self::parse_glb(bytes, false))
    }

    /// Add the clips of a motion file (a glb of named joints and their animations, no mesh: Tekken Tag's
    /// `motions/motion_NNNN.glb`), each track on the node of its name as [`Character::with_clips_of`] takes them.
    pub fn add_motions(&mut self, bytes: &[u8]) -> Result<()> {
        let donor = unpanic(|| Self::parse_glb(bytes, true))?;
        let onto = Onto::new(&self.nodes, &donor.nodes);
        for clip in &donor.clips {
            self.clip_index.insert(clip.name.clone(), self.clips.len());
            self.clips.push(onto.clip(clip).into());
        }
        Ok(())
    }

    /// [`Character::add_motions`] of files of one clip each, named as their file: each read when it is first played. One
    /// that is not there is an error now, one that cannot be read moves nothing then.
    pub fn add_motion_files(&mut self, files: Vec<PathBuf>) -> Result<()> {
        let nodes: Arc<[Node]> = self.nodes.clone().into();
        for file in files {
            if !kumite_fs::exists(&file) {
                bail!("{} is not there", file.display());
            }
            let name = file.file_stem().and_then(|n| n.to_str()).unwrap_or_default().to_string();
            self.clip_index.insert(name.clone(), self.clips.len());
            let nodes = nodes.clone();
            self.clips.push(LazyClip::new(move || {
                let read = || -> Result<Clip> {
                    let donor = unpanic(|| Self::parse_glb(&kumite_fs::read(&file)?, true))?;
                    Ok(Onto::new(&nodes, &donor.nodes).clip(donor.clips.first().context("no clip")?))
                };
                read().unwrap_or_else(|e| {
                    log::warn!("{}: {e:#}", file.display());
                    Clip::still(&name, nodes.len())
                })
            }));
        }
        Ok(())
    }

    /// Tekken 4's costumes (the pack's `t4/fighters/NN_K.glb`, a model alone): `donor`'s clips (its fighter's first
    /// costume), every track on the node of its name as it is (the bones' names and the tracks' mm are the same).
    pub fn take_clips(&mut self, donor: &Character) {
        let from: Vec<Option<usize>> = self.nodes.iter().map(|n| donor.nodes.iter().position(|o| o.name == n.name)).collect();
        fn pick<T: Clone>(from: &[Option<usize>], v: &[Option<T>]) -> Vec<Option<T>> {
            from.iter().map(|j| j.and_then(|j| v.get(j)?.clone())).collect()
        }
        self.clips = (donor.clips.iter())
            .map(|c| Clip {
                name: c.name.clone(),
                frames: c.frames,
                rotations: pick(&from, &c.rotations),
                translations: pick(&from, &c.translations),
                scales: pick(&from, &c.scales),
                angles: c.angles.clone(),
                channels: c.channels.clone(),
            })
            .map(LazyClip::from)
            .collect();
        self.clip_index = donor.clip_index.clone();
    }

    /// Tekken 4's wall reactions (the Tekken 4 pack's `t4/walls.glb`: clips `t4wall_M` on a Tekken 4 fighter's
    /// skeleton, mm) turned onto this skeleton: Tekken Tag's 18 slots take their Tekken 4 bones' turns from the rest
    /// (both rests stand alike: a T facing +z, the same axes on each bone), the root the pelvis's place at this body's
    /// leg length. The clips keep their names.
    pub fn add_t4_clips(&mut self, bytes: &[u8]) -> Result<()> {
        const SLOTS: [(&str, &str); 18] = [
            ("root", "bone_012"),
            ("chest", "bone_002"),
            ("head", "bone_003"),
            ("clavicle_A", "bone_004"),
            ("upperarm_A", "bone_005"),
            ("forearm_A", "bone_006"),
            ("hand_A", "bone_007"),
            ("clavicle_B", "bone_008"),
            ("upperarm_B", "bone_009"),
            ("forearm_B", "bone_010"),
            ("hand_B", "bone_011"),
            ("pelvis", "bone_012"),
            ("thigh_A", "bone_013"),
            ("shin_A", "bone_014"),
            ("foot_A", "bone_015"),
            ("thigh_B", "bone_017"),
            ("shin_B", "bone_018"),
            ("foot_B", "bone_019"),
        ];
        let src = unpanic(|| Self::parse_glb(bytes, true))?;
        let find = |c: &Character, name: &str| c.nodes.iter().position(|n| n.name == name);
        let pairs: Vec<(usize, usize)> = SLOTS.iter().filter_map(|(t, s)| Some((find(self, t)?, find(&src, s)?))).collect();
        let (Some(root), Some(pelvis)) = (find(self, "root"), find(&src, "bone_012")) else { bail!("not a Tekken Tag skeleton, or no Tekken 4 pelvis") };
        let leg = |c: &Character, a: &str, b: &str| [a, b].iter().filter_map(|n| Some(c.nodes.get(find(c, n)?)?.translation.length())).sum::<f32>();
        let size = leg(self, "shin_A", "foot_A") / leg(&src, "bone_014", "bone_015").max(1.0);
        // world turns, parents first (each node list is the glb's: a parent may come after its child)
        let world = |c: &Character, local: &dyn Fn(usize) -> Quat| {
            let mut w: Vec<Option<Quat>> = vec![None; c.nodes.len()];
            for _ in 0..c.nodes.len() {
                for i in 0..c.nodes.len() {
                    if w[i].is_none() {
                        w[i] = match c.nodes[i].parent {
                            None => Some(local(i)),
                            Some(p) => w.get(p).copied().flatten().map(|pw| pw * local(i)),
                        };
                    }
                }
            }
            w.into_iter().map(|q| q.unwrap_or(Quat::IDENTITY)).collect::<Vec<_>>()
        };
        let rest_src = world(&src, &|i| src.nodes[i].rotation);
        let rest_own = world(self, &|i| self.nodes[i].rotation);
        for c in &src.clips {
            let mut rotations: Vec<Option<Vec<Quat>>> = vec![None; self.nodes.len()];
            for f in 0..c.frames {
                let at = |i: usize| c.rotations.get(i).and_then(Option::as_ref).and_then(|v| v.get(f.min(v.len().saturating_sub(1)))).copied().unwrap_or(src.nodes[i].rotation);
                let w4 = world(&src, &at);
                // (a slot's world turn: its bone's from the rest on the slot's rest; the others keep their local rest)
                let mut target: Vec<Option<Quat>> = vec![None; self.nodes.len()];
                for &(t, s) in &pairs {
                    target[t] = Some(w4[s] * rest_src[s].inverse() * rest_own[t]);
                }
                let mut own = vec![Quat::IDENTITY; self.nodes.len()];
                for &i in &self.order {
                    let parent = self.nodes[i].parent.map_or(Quat::IDENTITY, |p| own[p]);
                    own[i] = target[i].unwrap_or(parent * self.nodes[i].rotation);
                    if target[i].is_some() {
                        rotations[i].get_or_insert_with(Vec::new).push((parent.inverse() * own[i]).normalize());
                    }
                }
            }
            let mut translations: Vec<Option<Vec<Vec3>>> = vec![None; self.nodes.len()];
            if let Some(t) = c.translations.get(pelvis).and_then(Option::as_ref) {
                translations[root] = Some(t.iter().map(|p| *p / 1000.0 * size).collect());
            }
            self.clip_index.insert(c.name.clone(), self.clips.len());
            self.clips.push(Clip { name: c.name.clone(), frames: c.frames, rotations, translations, scales: vec![None; self.nodes.len()], angles: Vec::new(), channels: Vec::new() }.into());
        }
        Ok(())
    }

    /// `motions_only`: a motion file, its nodes and clips without a skin, mesh or texture.
    fn parse_glb(bytes: &[u8], motions_only: bool) -> Result<Self> {
        let (doc, buffers, images) = import_glb(bytes)?;
        let get = |b: gltf::Buffer| Some(&buffers.get(b.index())?.0[..]);
        let nodes: Vec<Node> = doc
            .nodes()
            .map(|n| {
                let (t, r, _) = n.transform().decomposed();
                Node { name: n.name().unwrap_or_default().to_string(), parent: None, translation: t.into(), rotation: Quat::from_array(r) }
            })
            .collect();
        let mut nodes = nodes;
        for n in doc.nodes() {
            for c in n.children() {
                nodes[c.index()].parent = Some(n.index());
            }
        }
        let skin = if motions_only { None } else { Some(doc.skins().next().context("no skin")?) };
        let joints: Vec<usize> = skin.iter().flat_map(|s| s.joints().map(|j| j.index())).collect();
        let inverse_bind: Vec<Mat4> = match &skin {
            Some(s) => s.reader(get).read_inverse_bind_matrices().context("no inverse bind matrices")?.map(|m| Mat4::from_cols_array_2d(&m)).collect(),
            None => Vec::new(),
        };
        if inverse_bind.len() != joints.len() {
            bail!("a skin's inverse bind matrices are not one a joint");
        }
        let (mut vertices, mut particles) = (Vec::new(), Vec::new());
        // the opaque primitives, and the blended ones by kind: multiplying (`shade`), `additive`, ordinary
        let (mut indices, mut blended) = (Vec::new(), [Vec::new(), Vec::new(), Vec::new()]);
        // each primitive's picture, list (0 opaque, 1.. blended[k - 1]), start in it and count
        let mut prims: Vec<[usize; 4]> = Vec::new();
        let mut part_lights = Vec::new();
        let mesh = if motions_only { None } else { Some(doc.meshes().next().context("no mesh")?) };
        for prim in mesh.iter().flat_map(|m| m.primitives()) {
            let r = prim.reader(get);
            let base = vertices.len() as u32;
            let pos: Vec<[f32; 3]> = r.read_positions().context("positions")?.collect();
            let uv: Vec<[f32; 2]> = r.read_tex_coords(0).context("uv")?.into_f32().collect();
            let jo: Vec<[u16; 4]> = r.read_joints(0).context("joints")?.into_u16().collect();
            let we: Vec<[f32; 4]> = r.read_weights(0).context("weights")?.into_f32().collect();
            let nm: Vec<[f32; 3]> = r.read_normals().map(|n| n.collect()).unwrap_or_default();
            let look = |k| -> Vec<[f32; 2]> { r.read_tex_coords(k).map(|t| t.into_f32().collect()).unwrap_or_default() };
            let (l1, l2) = (look(1), look(2));
            if uv.len() < pos.len() || jo.len() < pos.len() || we.len() < pos.len() || jo.iter().flatten().any(|&j| j as usize >= joints.len()) {
                bail!("a primitive's attributes disagree");
            }
            for (i, (((&pos, &uv), &joints), &weights)) in pos.iter().zip(&uv).zip(&jo).zip(&we).enumerate() {
                let ([a, b], [c, d]) = (l1.get(i).copied().unwrap_or_default(), l2.get(i).copied().unwrap_or_default());
                vertices.push(SkinVertex { pos, uv, joints, weights, normal: nm.get(i).copied().unwrap_or_default(), look: [a, b, c, d] });
            }
            let of = prim.extras().as_ref().and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok());
            let light = of.as_ref().and_then(|e| serde_json::from_value::<Vec<f32>>(e["doa2_light"].clone()).ok()).filter(|l| matches!(l.len(), 9..=11));
            if let Some(l) = light.map(|l| std::array::from_fn(|i| l.get(i).copied().unwrap_or(if i == 9 { 4.0 } else { 0.0 }))) {
                part_lights.push(l);
                // (x -1: one side only, a batch the GS gets with ADC on its triangles facing away; the converter's
                // single-sided material)
                let x = if prim.material().double_sided() { 0.0 } else { -1.0 };
                vertices[base as usize..].iter_mut().for_each(|v| v.look = [x, 7.0, 0.0, 0.0]);
            }
            let of: Vec<u32> = of.and_then(|e| serde_json::from_value(e["ps2_cloth"].clone()).ok()).unwrap_or_default();
            // (u32::MAX: a vertex the converter found no particle for)
            particles.extend(of.iter().enumerate().take(pos.len()).filter(|p| *p.1 != u32::MAX).map(|(i, &p)| (base as usize + i, p as usize)));
            let prim_indices: Vec<u32> = r.read_indices().context("indices")?.into_u32().collect();
            if prim_indices.iter().any(|&i| i as usize >= pos.len()) {
                bail!("an index past the vertices");
            }
            let list = match (prim.material().alpha_mode(), prim.material().name()) {
                (gltf::material::AlphaMode::Blend, Some("shade")) => 1,
                (gltf::material::AlphaMode::Blend, Some("additive")) => 2,
                (gltf::material::AlphaMode::Blend, _) => 3,
                _ => 0,
            };
            let to = if list == 0 { &mut indices } else { &mut blended[list - 1] };
            let picture = prim.material().pbr_metallic_roughness().base_color_texture().map_or(0, |t| t.texture().source().index());
            prims.push([picture, list, to.len(), prim_indices.len()]);
            to.extend(prim_indices.into_iter().map(|i| i + base));
        }
        if part_lights.len() != prims.len() {
            part_lights.clear();
        }
        if doc.as_json().asset.generator.as_deref() == Some("t4conv")
            && let Some(picture) = images.first()
        {
            blended[2].extend(overlays(&mut vertices, &mut indices, &prims, [picture.width as f32, picture.height as f32]));
        }
        let blend_from = indices.len();
        let layers = [blend_from + blended[0].len(), blend_from + blended[0].len() + blended[1].len()];
        let parts: Vec<[usize; 3]> = if images.len() > 1 {
            let at = [0, blend_from, layers[0], layers[1]];
            prims.iter().map(|&[picture, list, start, n]| [picture, at[list] + start, at[list] + start + n]).collect()
        } else {
            Vec::new()
        };
        let textures = if images.len() > 1 { images.iter().map(to_image).collect::<Result<Vec<_>>>()? } else { Vec::new() };
        for b in &mut blended {
            indices.append(b);
        }
        let texture = if motions_only { Image { width: 0, height: 0, rgba: Vec::new() } } else { to_image(images.first().context("no texture")?)? };
        let mut clips = Vec::new();
        for a in doc.animations() {
            let mut clip =
                Clip { name: a.name().unwrap_or_default().to_string(), rotations: vec![None; nodes.len()], translations: vec![None; nodes.len()], scales: vec![None; nodes.len()], ..Clip::default() };
            let extras = a.extras().as_ref().and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok()).unwrap_or_default();
            if let Some(acc) = extras["angles"]
                .as_u64()
                .and_then(|i| doc.accessors().nth(i as usize))
                .filter(|a| a.data_type() == gltf::accessor::DataType::U16 && a.dimensions() == gltf::accessor::Dimensions::Scalar)
            {
                let v: Vec<u16> = gltf::accessor::Iter::<u16>::new(acc, get).map(Iterator::collect).unwrap_or_default();
                clip.angles = v.as_chunks::<57>().0.to_vec();
            }
            if let Some(acc) = extras["channels"]
                .as_u64()
                .and_then(|i| doc.accessors().nth(i as usize))
                .filter(|a| a.data_type() == gltf::accessor::DataType::I16 && a.dimensions() == gltf::accessor::Dimensions::Scalar)
            {
                let v: Vec<i16> = gltf::accessor::Iter::<i16>::new(acc, get).map(Iterator::collect).unwrap_or_default();
                clip.channels = v.as_chunks::<49>().0.to_vec();
            }
            for ch in a.channels() {
                let r = ch.reader(get);
                let node = ch.target().node().index();
                match r.read_outputs().context("animation outputs")? {
                    gltf::animation::util::ReadOutputs::Rotations(q) => {
                        let v: Vec<Quat> = q.into_f32().map(|q| Quat::from_array(q).normalize()).collect();
                        clip.frames = clip.frames.max(v.len());
                        clip.rotations[node] = Some(v);
                    }
                    gltf::animation::util::ReadOutputs::Translations(t) => {
                        let v: Vec<Vec3> = t.map(Vec3::from).collect();
                        clip.frames = clip.frames.max(v.len());
                        clip.translations[node] = Some(v);
                    }
                    gltf::animation::util::ReadOutputs::Scales(s) => {
                        let v: Vec<Vec3> = s.map(Vec3::from).collect();
                        clip.frames = clip.frames.max(v.len());
                        clip.scales[node] = Some(v);
                    }
                    _ => {}
                }
            }
            clips.push(clip);
        }
        let clip_index = clips.iter().enumerate().map(|(i, c): (usize, &Clip)| (c.name.clone(), i)).collect();
        let clips = clips.into_iter().map(LazyClip::from).collect();
        let mut order = Vec::new();
        let mut placed = vec![false; nodes.len()];
        while order.len() < nodes.len() {
            let before = order.len();
            for i in 0..nodes.len() {
                if !placed[i] && nodes[i].parent.is_none_or(|p| placed[p]) {
                    placed[i] = true;
                    order.push(i);
                }
            }
            // (import_glb refuses cycles; this only keeps a loop impossible)
            if order.len() == before {
                bail!("the nodes make a cycle");
            }
        }
        let name = doc.scenes().next().and_then(|s| s.name().map(str::to_string)).unwrap_or_default();
        let extras = doc.textures().next().and_then(|t| serde_json::from_str::<serde_json::Value>(t.extras().as_ref()?.get()).ok());
        let mark = extras.and_then(|e| serde_json::from_value(e["mark"].clone()).ok());
        let filtered = doc.textures().next().is_some_and(|t| t.sampler().mag_filter() == Some(gltf::texture::MagFilter::Linear));
        let extras = doc.skins().next().and_then(|s| serde_json::from_str::<serde_json::Value>(s.extras().as_ref()?.get()).ok());
        let wings = extras.as_ref().and_then(|e| serde_json::from_value::<Wings>(e["wings"].clone()).ok()).filter(|w| w.nodes.iter().all(|&n| n < nodes.len()) && !w.frames.is_empty());
        let pairs = |key: &str| -> Vec<[usize; 2]> { extras.as_ref().and_then(|e| serde_json::from_value(e[key].clone()).ok()).unwrap_or_default() };
        let mut follow = pairs("follow");
        follow.retain(|&[n, of]| n < nodes.len() && of < nodes.len() && n != of);
        follow.sort_by_key(|&[n, _]| order.iter().position(|&o| o == n));
        let mut blades = pairs("moveset");
        blades.retain(|&[n, _]| n < nodes.len());
        let slots: Vec<[i32; 3]> = extras.as_ref().and_then(|e| serde_json::from_value(e["slots"].clone()).ok()).filter(|s: &Vec<[i32; 3]>| s.len() == 18).unwrap_or_default();
        let nodes_of = |s: &Spring| {
            let w = s.swing.as_ref();
            [Some(s.node), w.and_then(|w| w.thigh)].into_iter().chain(w.and_then(|w| w.knees).unwrap_or_default().map(Some)).flatten().all(|n| n < nodes.len())
        };
        let springs: Vec<Spring> = extras.as_ref().and_then(|e| serde_json::from_value(e["springs"].clone()).ok()).filter(|s: &Vec<Spring>| s.iter().all(nodes_of)).unwrap_or_default();
        let cloth_bodies: Vec<ClothBody> = extras.as_ref().and_then(|e| serde_json::from_value(e["bodies"].clone()).ok()).unwrap_or_default();
        let cloth: Vec<ClothNode> = extras.and_then(|e| serde_json::from_value(e["cloth"].clone()).ok()).unwrap_or_default();
        let cloth = cloth.into_iter().filter(|c| nodes.get(c.node).is_some_and(|n| n.parent.is_some())).collect();
        Ok(Self {
            name,
            nodes,
            order,
            joints,
            inverse_bind,
            vertices,
            indices,
            blend_from,
            layers,
            texture,
            textures,
            parts,
            part_lights,
            filtered,
            mark,
            wings,
            clips,
            clip_index,
            cloth,
            cloth_bodies,
            particles,
            follow,
            blades,
            slots,
            springs,
        })
    }

    /// The wings at their track's `frame` (clamped to its end): each wing node turned and scaled so in its parent, its
    /// bind position kept, then the world matrices of `world` (a pose's) made again for them.
    pub fn pose_wings(&self, world: &mut [Mat4], frame: usize) {
        let Some(w) = &self.wings else { return };
        let Some(f) = w.frames.get(frame.min(w.frames.len() - 1)) else { return };
        let mut order: Vec<(usize, &[f32; 7])> = w.nodes.iter().copied().zip(f).collect();
        // (parents first: a wing's root comes before its middle and tip)
        order.sort_by_key(|o| o.0);
        for (i, &[x, y, z, q, sx, sy, sz]) in order {
            let n = &self.nodes[i];
            let local = Mat4::from_scale_rotation_translation(Vec3::new(sx, sy, sz), Quat::from_xyzw(x, y, z, q).normalize(), n.translation);
            world[i] = n.parent.and_then(|p| world.get(p)).map_or(local, |p| *p * local);
        }
    }

    /// Unknown's wolf as 0x34CC38 poses it ([`Character::follow`]): each wolf node keeps its own place in its parent
    /// and takes its body node's turn in that one's parent; the root (the body's root's follower) is `root`
    /// (character space).
    pub fn pose_follow(&self, world: &mut [Mat4], root: Mat4) {
        for &[n, of] in &self.follow {
            let (Some(node), Some(&body)) = (self.nodes.get(n), world.get(of)) else { continue };
            let Some(parent) = node.parent.and_then(|p| world.get(p)).copied() else { continue };
            let new = match self.nodes.get(of).and_then(|b| b.parent).and_then(|p| world.get(p)) {
                Some(q) => parent * Mat4::from_rotation_translation(Quat::from_mat4(&(q.inverse() * body)), node.translation),
                None => root,
            };
            world[n] = new;
        }
    }

    /// A shadow mesh skinned to this skeleton: each vertex in the bind pose, wholly on its joint; the quads split
    /// in two. None when a joint is missing (or the mesh's numbers point nowhere).
    pub fn shadow(&self, mesh: &ShadowMesh) -> Option<(Vec<SkinVertex>, Vec<u32>)> {
        let joints: Vec<usize> = mesh.joints.iter().map(|n| self.joints.iter().position(|&j| self.nodes.get(j).is_some_and(|node| node.name == *n))).collect::<Option<_>>()?;
        let vertices = mesh
            .vertices
            .iter()
            .map(|&(j, x, y, z)| {
                let joint = *joints.get(j)?;
                let pos = self.inverse_bind.get(joint)?.inverse().transform_point3(Vec3::new(x, y, z)).to_array();
                Some(SkinVertex { pos, joints: [joint as u16, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0], ..Default::default() })
            })
            .collect::<Option<Vec<_>>>()?;
        let n = mesh.vertices.len() as u32;
        if mesh.triangles.iter().flatten().chain(mesh.quads.iter().flatten()).any(|&i| i >= n) {
            return None;
        }
        let mut indices: Vec<u32> = mesh.triangles.iter().flatten().copied().collect();
        indices.extend(mesh.quads.iter().flat_map(|q| [q[0], q[1], q[2], q[1], q[3], q[2]]));
        Some((vertices, indices))
    }

    /// Lit as Tekken Tag's select lights its characters (its VU0 programs, 0x4FA7E0): the highlight's program 0x04A is
    /// a copy of the plain light's (0x000), and the highlight alone (0x0EA) ends at once, its strips not drawn.
    pub fn select_look(&mut self) {
        for v in &mut self.vertices {
            if v.look[1] == 3.0 {
                v.look[1] = 0.0;
            }
        }
        let ends = [self.blend_from, self.layers[0], self.layers[1], self.indices.len()];
        let (mut kept, mut start) = (Vec::with_capacity(self.indices.len()), 0);
        let mut at = [0; 4];
        for (k, &end) in ends.iter().enumerate() {
            let alone = |t: &[u32]| t.iter().all(|&i| self.vertices.get(i as usize).is_some_and(|v| v.look[1] == 4.0));
            kept.extend(self.indices.get(start..end).unwrap_or_default().chunks(3).filter(|t| !alone(t)).flatten());
            (at[k], start) = (kept.len(), end);
        }
        (self.blend_from, self.layers, self.indices) = (at[0], [at[1], at[2]], kept);
    }

    pub fn clip(&self, name: &str) -> Option<usize> {
        self.clip_index.get(name).copied()
    }

    /// World matrix of every node for frame `frame` of clip `clip` (rest pose for nodes without a track).
    /// `lock_root_xz` removes horizontal root motion (the simulation moves the fighter itself).
    pub fn pose(&self, clip: usize, frame: usize, lock_root_xz: bool) -> Vec<Mat4> {
        let c = &self.clips[clip];
        let f = frame.min(c.frames.saturating_sub(1));
        let mut world = vec![Mat4::IDENTITY; self.nodes.len()];
        for &i in &self.order {
            let n = &self.nodes[i];
            let r = c.rotations[i].as_ref().map_or(n.rotation, |v| v[f.min(v.len() - 1)]);
            let mut t = c.translations[i].as_ref().map_or(n.translation, |v| v[f.min(v.len() - 1)]);
            if lock_root_xz && n.parent.is_none() && c.translations[i].is_some() {
                t.x = 0.0;
                t.z = 0.0;
            }
            let local = match c.scales[i].as_ref() {
                Some(s) => Mat4::from_scale_rotation_translation(s[f.min(s.len() - 1)], r, t),
                None => Mat4::from_rotation_translation(r, t),
            };
            world[i] = n.parent.map_or(local, |p| world[p] * local);
        }
        world
    }

    /// Like [`Character::pose`], but playing another character's clip on this skeleton: tracks are matched by
    /// node name (the original's skeletons share their joint names); bones the other character lacks keep their
    /// rest pose, and only the root takes the other clip's translation (bone lengths stay this character's).
    pub fn pose_from(&self, other: &Character, clip: usize, frame: usize, lock_root_xz: bool) -> Vec<Mat4> {
        let c = &other.clips[clip];
        let f = frame.min(c.frames.saturating_sub(1));
        let mut world = vec![Mat4::IDENTITY; self.nodes.len()];
        for &i in &self.order {
            let n = &self.nodes[i];
            let j = other.nodes.iter().position(|o| o.name == n.name);
            let r = j.and_then(|j| c.rotations[j].as_ref()).map_or(n.rotation, |v| v[f.min(v.len() - 1)]);
            let mut t = n.translation;
            if n.parent.is_none()
                && let Some(v) = j.and_then(|j| c.translations[j].as_ref())
            {
                t = v[f.min(v.len() - 1)];
                if lock_root_xz {
                    t.x = 0.0;
                    t.z = 0.0;
                }
            }
            let local = Mat4::from_rotation_translation(r, t);
            world[i] = n.parent.map_or(local, |p| world[p] * local);
        }
        world
    }

    /// This body with `donor`'s clips in place of its own (the copying character): each track goes to the node of
    /// the same name, as [`Character::pose_from`] plays one; only the root takes a translation track, and the
    /// accessory bones (`bone_*`: a stick, hair, wings) keep their rest pose. The root's track is the donor's at
    /// this body's size (a model's size, 90 % to 106 %, is in its bones and its root motion: by the legs' lengths).
    pub fn with_clips_of(&self, donor: &Character) -> Character {
        Character {
            name: self.name.clone(),
            nodes: self.nodes.clone(),
            order: self.order.clone(),
            joints: self.joints.clone(),
            inverse_bind: self.inverse_bind.clone(),
            vertices: self.vertices.clone(),
            indices: self.indices.clone(),
            blend_from: self.blend_from,
            layers: self.layers,
            texture: self.texture.clone(),
            textures: self.textures.clone(),
            parts: self.parts.clone(),
            part_lights: self.part_lights.clone(),
            filtered: self.filtered,
            mark: self.mark,
            wings: self.wings.clone(),
            clips: self.clips_of(donor),
            clip_index: donor.clip_index.clone(),
            cloth: self.cloth.clone(),
            cloth_bodies: self.cloth_bodies.clone(),
            particles: self.particles.clone(),
            follow: self.follow.clone(),
            blades: self.blades.clone(),
            slots: self.slots.clone(),
            springs: self.springs.clone(),
        }
    }

    /// `donor`'s clips on this skeleton, as [`Character::with_clips_of`] takes them.
    fn clips_of(&self, donor: &Character) -> Vec<LazyClip> {
        let onto = Arc::new(Onto::new(&self.nodes, &donor.nodes));
        let one = |c: &LazyClip| {
            let (onto, c) = (onto.clone(), c.clone());
            LazyClip::new(move || onto.clip(&c))
        };
        donor.clips.iter().map(one).collect()
    }

    /// Skinning matrices (joint world × inverse bind) for a node pose, with a placement transform applied.
    pub fn skin_matrices(&self, node_world: &[Mat4], placement: Mat4) -> Vec<Mat4> {
        self.joints.iter().zip(&self.inverse_bind).map(|(&j, ibm)| placement * node_world[j] * *ibm).collect()
    }
}

/// An arcade stage's sky (0x801A7688 of the arcade program): a panorama of one full turn, scrolled by the camera's
/// yaw (512 columns of the 512 x 480 screen show `fov` degrees) and moved by its pitch: its top row at screen row
/// `-pitch * pitchmul / 256 + ybase` (pitch 4096 a turn, down positive), kept within `min_y..=max_y`; above it the
/// `top` colour, below it (to row 360) the `bottom` colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyPicture {
    /// Index into [`Stage::textures`].
    pub image: usize,
    pub fov: f32,
    pub ybase: f32,
    pub pitchmul: f32,
    pub top: Option<[u8; 3]>,
    pub bottom: Option<[u8; 3]>,
    pub max_y: Option<f32>,
    pub min_y: Option<f32>,
}

/// A textured mesh in world space (texture = index into [`Stage::textures`]).
#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub texture: usize,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// How it moves (the primitive's extras: the arcade stages' carousel, helicopter rotors and flames).
    pub motion: Option<Motion>,
    /// 1 added to what is behind it, 2 multiplying it (its material named `additive` or `shade`: Tekken Tag's
    /// lights and gloss, its painted shadows), 3 blended over it by the texel's and the vertex's alpha; 0 drawn over
    /// it; 4 its texels of full alpha drawn over it, the others blended (Tekken Tag's floor cells); 5 the frame before
    /// in place of its texture, its texture coordinates across that frame's 4:3 picture (its material named
    /// `previous_frame`: Tekken 2's Devil stage's window); 7 drawn first, without depth (a Tekken 4
    /// underlay), 21-23 1-3 among the underlays (a Tekken 4 batch at Z 0, `ps2_z0`); 10 only its alpha written to the frame's (a Tekken 4 mask, `ps2_alpha_only`), 11 added by that
    /// alpha (`ps2_dst_alpha`: Cs x Ad + Cd), 24 subtracted from it (its material named `subtract`), 13 blended over it by that alpha (an `alpha` pass's: Cs x Ad + Cd x (1 -
    /// Ad)), all after the other strips; 12 drawn over, a hair nearer (a Tekken 4 effect node's opaque layer).
    pub blend: u8,
    /// A still Tekken 4 node's fades (its `ps2_fx`, [`Fade::at`]) and this layer's part in them: 0 a blended layer,
    /// its colours times the fade; 1 an opaque layer, drawn while the node shows whole; 2 that layer's blended copy,
    /// drawn while it fades, its alpha the fade.
    pub fade: Option<(Fade, u8)>,
    /// Its texture coordinates' slide a frame (a Tekken 4 arena's water and lights: material extras `ps2_scroll`).
    pub scroll: [f32; 2],
    /// Its picture's tiles a page unit (material extras `ps2_uvscale`): an effect node's own slide in its own units.
    pub scale: [f32; 2],
    /// Its texture and the frames after it shown in turn, each for frames of 1/60 s (a Tekken 4 arena's flames:
    /// material extras `ps2_frames`, `ps2_fps`; the game uploads one picture at a time over the texture), whatever
    /// moves it. A Dead or Alive 2 stage's flip-book (0x30A380; its draw code picks the frame).
    pub frames: Option<(usize, u32)>,
    /// A Tekken 4 node's a breakable object's script shows or hides: its id (node extras `ps2_brk`; drawn while
    /// `kumite_sim::breaks::Breaks::shown`).
    pub brk: Option<u32>,
    /// A Tekken 4 mask's, the pass reading its alpha's or a batch at Z 0's: its first batch's place in the arena's draw
    /// (primitive extras `ps2_order`).
    pub order: Option<u32>,
    /// A Dead or Alive 2 stage chunk's number (primitive extras `chunk`): the stage's draw code shows it by the eye.
    pub chunk: Option<u32>,
    /// A Dead or Alive 2 stage's lit batch's VU1 lighting (primitive extras `doa2_light`, as [`Character::part_lights`]'):
    /// its vertices' colours are the engine's; last the VU1 program (0 in packs before it).
    pub doa2_light: Option<[f32; 10]>,
    /// A Dead or Alive 2 stage batch's list (primitive extras `doa2_list`, its Q+0x34: 1 or 2; 0 none): drawn after the
    /// fighters and their shadows.
    pub doa2_list: u8,
}

/// A stage mesh's motion, by frames of 1/60 s.
#[derive(Clone, Debug, PartialEq)]
pub enum Motion {
    /// It turns about the line through `pivot` (m) along `axis`, `rate` radians a frame (extras `spin`); after
    /// `period` frames, where it has one, it is back where it began (a carousel whose model is its near half).
    Spin { pivot: Vec3, axis: Vec3, rate: f32, period: Option<u32> },
    /// Its texture and the `frames - 1` after it follow one another, each shown for `step` frames (extras `frames`,
    /// `step`).
    Frames { frames: usize, step: u32 },
    /// Its vertices are in the axes of the last of these nodes, each placed in the one before (the first in the
    /// stage's): a Tekken Tag arena's object (scene node `objects`) as its arena's code moves it.
    Track(Vec<Joint>),
}

/// Tekken 3's floor colours (0x80048E58, 0x80049848): mode 0 fades the far floor by `shade` (the `fade` table at
/// depths past the eye's distance to the fighters, scaled by `fade_depth`: before the match is decided, after), mode 1
/// lights it from each fighter (`spot[0]` / d²), mode 2 from their midpoint (`spot[1]` / d², at most `cap`), Tekken
/// Force's 3 from the player and 4 from beside the eye (`spot[2]`, `spot[3]`); with True Ogre in the fight mode 0 is
/// mode 2 at most `true_ogre_cap`. The grid's `tile` in game units. The arcade's and Tekken 2's: the fade's product
/// rounded toward 0 (`round_to_zero`, 0x801A9B44 of the arcade's, not down as the PS1's Tekken 3), Tekken 2's fade
/// from a fixed depth (`fade_near`, 0x8008324C) and not from the eye's distance to the fighters.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct FloorShading {
    pub mode: u32,
    pub shade: i32,
    pub tile: i32,
    pub spot: Vec<i32>,
    pub cap: i32,
    pub true_ogre_cap: i32,
    pub fade: Vec<u8>,
    pub fade_depth: [i32; 2],
    #[serde(default)]
    pub round_to_zero: bool,
    #[serde(default)]
    pub fade_near: Option<i32>,
}

/// A Tekken Tag texture channel over one of a stage's textures: the rectangle (x, y, w, h) its frames change in
/// texture `image`, the textures holding each frame's texels there (`first`, `frames` of them), its speed (256ths of
/// a frame a frame) and first frame ([`channel_frame`]); a still one an arena's task plays (speed 0, resting on
/// `start`) names its `channel`.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct TextureChannel {
    pub image: usize,
    pub rect: [u32; 4],
    pub first: usize,
    pub frames: usize,
    pub speed: u32,
    pub start: u32,
    #[serde(default)]
    pub channel: Option<usize>,
}

/// The picture a Tekken Tag texture channel of `frames` shows on frame `t` (0x3A6C80, state 4): it starts on `start`
/// and goes on `speed` / 256 a frame; past the last it goes back to 0 (the fraction dropped).
pub fn channel_frame(frames: u32, speed: u32, start: u32, t: u64) -> usize {
    let (end, speed, first) = (u64::from(frames.max(1)) << 8, u64::from(speed.max(1)), u64::from(start.min(frames.saturating_sub(1))) << 8);
    // (frames to the end from the start, and of a whole loop)
    let (lead, period) = ((end - first).div_ceil(speed), end.div_ceil(speed));
    let at = if t < lead { first + t * speed } else { (t - lead) % period * speed };
    (at >> 8) as usize
}

/// A stage node: its place in its parent (translation, rotation, scale) and its animation, a key a frame (glTF
/// channels; the converter writes one a frame): after the last key the first comes again, so the last one is only
/// where the motion goes on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Joint {
    pub rest: (Vec3, Quat, Vec3),
    pub translations: Vec<Vec3>,
    pub rotations: Vec<Quat>,
    /// Turned about y to face the eye, its other turns kept (node extras `"face": "camera"`: Xiaoyu's lamps).
    pub face: bool,
    /// Kept under the eye in x and z, its height kept (node extras `ps2_eye`: a Tekken 4 set of type 3, 0x23E1D8 with
    /// +0x50 set laying its copy at the eye; PCSX2 RAM, Beach: the env plane under the sea at the eye's x, z).
    pub eye: bool,
    /// Its node's name (`object_K`: what the engine moves itself, `kumite_game::tekken::arena_motion`).
    pub name: String,
    /// A Tekken 4 effect node's fades (its alpha times [`Fade::at`]).
    pub fade: Option<Fade>,
}

/// A Tekken 4 effect node's fades as the model draw routine 0x181108 gives them (t4conv's node extras `ps2_fx`; its
/// stage.rs `Fx`): `flags` 0x100 by the view's angle to the node's z `axis` (0x1814f4: d the cosine in the xz plane,
/// all negated when a <= b, (d - b) / (a - b)), 0x200, when that gave 1, by the eye's distance from its `centre`
/// (0x181cbc: out from `near` to `far`, or in when near >= far). Metres, in the arena's place. 0x20, when the angle
/// gave 1, the ghost (0x1816EC): see [`Fade::ghost`] (its span `half` along `side` from `origin`, at least `low`).
/// 0x10 / 0x08, when those gave 1, the near fade (0x181A70 / 0x181C04): see [`Fade::near_fade`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fade {
    pub flags: u32,
    pub a: f32,
    pub b: f32,
    pub near: f32,
    pub far: f32,
    pub axis: Vec3,
    pub centre: Vec3,
    pub half: f32,
    pub low: f32,
    pub side: Vec3,
    pub origin: Vec3,
    /// A still node of floors only: [our rule] it keeps no angle fade (0x100) for another game's camera, which stands
    /// beyond the railing over Hon-Maru's outer boards (Tekken Tag's), where they would leave the void under it;
    /// Tekken 4's own fight clears it (PCSX2 hides those boards so).
    pub floors: bool,
    pub gone: f32,
    pub shift: f32,
    pub gain: f32,
    pub radius: f32,
}

impl Fade {
    /// The factor (0..1) for the eye at `eye` looking along `forward` through `view_proj`, the fighters' hips at
    /// `hips`, and whether the node takes it at once (the distance fade's, 0x181CB8) or eases to it 0.1 a frame.
    pub fn at(&self, eye: Vec3, forward: Vec3, view_proj: Mat4, hips: &[Vec3]) -> (f32, bool) {
        let mut f = 1.0;
        let mut instant = false;
        if self.flags & 0x100 != 0 && !self.floors {
            let (view, axis) = (Vec3::new(-forward.x, 0.0, -forward.z).normalize_or_zero(), Vec3::new(self.axis.x, 0.0, self.axis.z).normalize_or_zero());
            let (mut d, mut a, mut b) = (view.dot(axis), self.a, self.b);
            if a <= b {
                (d, a, b) = (-d, -a, -b);
            }
            f = if d - b <= a - b { ((d - b) / (a - b)).clamp(0.0, 1.0) } else { 1.0 };
        }
        if self.flags & 0x20 != 0 && f >= 1.0 {
            f = self.ghost(eye, forward, view_proj, hips);
        }
        if self.flags & 0x18 != 0 && f >= 1.0 {
            f = self.near_fade(eye, forward, view_proj, hips);
        }
        if self.flags & 0x200 != 0 && f >= 1.0 {
            instant = true;
            let dist = eye.distance(self.centre);
            let (near, far) = (self.near, self.far);
            f = if near < far {
                if dist <= near {
                    1.0
                } else {
                    (far - dist) / (far - near)
                }
            } else if dist >= near {
                1.0
            } else {
                (dist - far) / (near - far)
            };
        }
        let f = f.clamp(0.0, 1.0);
        (if f < 1.0 / 255.0 { 0.0 } else { f }, instant)
    }

    /// 0x1816EC: for each fighter whose hips stand beyond the node's plane (its `axis` through `origin`, in xz) from
    /// the eye, and on screen (x) within the node's span (`origin` -/+ `half` x `side`; an end behind the eye opens it
    /// to that side), the node fades to 1 - (how far in from either end the hips are) / (500 mm at their depth), the
    /// least of them (a span wider than a metre there is gone), at least `low`.
    fn ghost(&self, eye: Vec3, forward: Vec3, view_proj: Mat4, hips: &[Vec3]) -> f32 {
        let beyond = |p: Vec3| (p - self.origin).x * self.axis.x + (p - self.origin).z * self.axis.z < 0.0;
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let clip = |p: Vec3| view_proj * p.extend(1.0);
        let (l, r) = (clip(self.origin - self.side * self.half), clip(self.origin + self.side * self.half));
        let mut f = 1.0f32;
        for &h in hips.iter().filter(|&&h| beyond(h) != beyond(eye)) {
            let c = clip(h);
            let x = c.x / c.w;
            let span = match (l.w > 0.0, r.w > 0.0) {
                (false, _) if r.x / r.w < x => (r.x / r.w, f32::INFINITY),
                (false, _) => (f32::NEG_INFINITY, r.x / r.w),
                (true, false) if l.x / l.w < x => (l.x / l.w, f32::INFINITY),
                (true, false) => (f32::NEG_INFINITY, l.x / l.w),
                _ => ((l.x / l.w).min(r.x / r.w), (l.x / l.w).max(r.x / r.w)),
            };
            if !(span.0 < x && x < span.1) {
                continue;
            }
            // (500 mm at the hips' depth, on screen)
            let ramp = (clip(h + right * 0.5).x / clip(h + right * 0.5).w - x).abs();
            let (in_l, in_r) = (x - span.0, span.1 - x);
            let a = if in_l > 0.0 { (ramp - in_l) / ramp } else { 1.0 };
            let b = if in_r > 0.0 { (ramp - in_r) / ramp } else { 1.0 };
            f = f.min(a).min(b);
        }
        f.max(self.low)
    }

    /// 0x181A70 / 0x181C04: with 0x08, or with 0x10 when `origin` is behind the eye or, on screen (x), within `radius`
    /// at its depth of a fighter's hips, the node whose `origin`, `shift` farther, stands nearer the eye than the
    /// farther fighter's hips fades to (how far beyond `gone` it stands) / (how far beyond `gone` they stand) x `gain`,
    /// at least 0 (Underground's crates before the eye: gone 2 m out).
    fn near_fade(&self, eye: Vec3, forward: Vec3, view_proj: Mat4, hips: &[Vec3]) -> f32 {
        let forward = forward.normalize_or_zero();
        let depth = |p: Vec3| (p - eye).dot(forward);
        let x = |p: Vec3| {
            let c = view_proj * p.extend(1.0);
            c.x / c.w
        };
        let z = depth(self.origin);
        let reach = (x(self.origin + forward.cross(Vec3::Y).normalize_or_zero() * self.radius) - x(self.origin)).abs();
        let near = z < 0.0 || hips.iter().any(|&h| (x(self.origin) - x(h)).abs() < reach);
        let Some(far) = hips.iter().map(|&h| depth(h)).reduce(f32::max) else { return 1.0 };
        if (self.flags & 0x08 == 0 && !near) || z - self.shift >= far {
            return 1.0;
        }
        let beyond = z - self.shift - self.gone;
        if beyond < 0.0 {
            0.0
        } else {
            (beyond / (far - self.gone) * self.gain).max(0.0)
        }
    }
}

impl Joint {
    /// Its place in its parent at `frame`.
    pub fn at(&self, frame: u64) -> Mat4 {
        let key = |n: usize| (n > 1).then(|| (frame % (n as u64 - 1)) as usize);
        let t = key(self.translations.len()).and_then(|k| self.translations.get(k)).copied().unwrap_or(self.rest.0);
        let r = key(self.rotations.len()).and_then(|k| self.rotations.get(k)).copied().unwrap_or(self.rest.1);
        Mat4::from_scale_rotation_translation(self.rest.2, r, t)
    }

    /// A chain's place (the first joint's in the stage) at `frame`, under `place`; a joint that faces the eye turned
    /// about y towards `eye` (0x3D5640: its turn the camera's less its parent's).
    pub fn chain(chain: &[Joint], frame: u64, place: Mat4, eye: Vec3) -> Mat4 {
        Self::chain_with(chain, frame, place, eye, &|_| None)
    }

    /// [`Joint::chain`], a joint's place in its parent `over`'s where it names one by the joint's name.
    pub fn chain_with(chain: &[Joint], frame: u64, place: Mat4, eye: Vec3, over: &dyn Fn(&str) -> Option<Mat4>) -> Mat4 {
        chain.iter().fold(place, |m, j| {
            let local = over(&j.name).unwrap_or_else(|| j.at(frame));
            if j.eye {
                let w = m * local;
                return Mat4::from_translation(Vec3::new(eye.x - w.w_axis.x, 0.0, eye.z - w.w_axis.z)) * w;
            }
            if !j.face {
                return m * local;
            }
            let (s, _, t) = local.to_scale_rotation_translation();
            let (to, ahead) = (eye - (m * local).w_axis.truncate(), m.transform_vector3(Vec3::Z));
            let turn = to.x.atan2(to.z) - ahead.x.atan2(ahead.z);
            // (a Tekken 4 node of flag 0x2000, 0x180EF0: its x and z rows the eye's direction over its whole length,
            // so narrower as the eye looks up or down at it)
            let k = if j.fade.is_some_and(|f| f.flags & 0x2000 != 0) { Vec3::new(to.x, 0.0, to.z).length() / to.length().max(1e-6) } else { 1.0 };
            m * Mat4::from_scale_rotation_translation(s * Vec3::new(k, 1.0, k), Quat::from_rotation_y(turn), t)
        })
    }
}

/// A Force placement (glTF node extras written by export_stages).
#[derive(Clone, Debug)]
pub struct Placement {
    pub name: String,
    pub position: Vec3,
    pub extras: serde_json::Value,
}

pub struct Stage {
    pub name: String,
    pub textures: Vec<Image>,
    /// The backdrop drum (centred on the origin): the game draws it centred on the fighters' midpoint, its base
    /// `sky_base_y` metres below the floor, after the floor and without depth.
    pub sky: Vec<Mesh>,
    /// Depth of the drum's base ring below the floor (metres; the EXE's per-stage table 0x80025138).
    pub sky_base_y: f32,
    /// View-space Y scale of the drum against the world (its 5/3 Y row vs 7122/4096).
    pub sky_y_scale: f32,
    /// The drum is drawn before the floor (on the stage stages.json names), else after it.
    pub sky_first: bool,
    /// The full-screen fill behind everything (sRGB 0..255; 0x800482B0: one stage's sky blue, black elsewhere).
    pub background: [u8; 3],
    /// Repeat period of the floor map (m, x and z) when the floor is laid around the fighters (every arena but
    /// Force): the floor meshes may be shifted by whole periods.
    pub floor_period: Option<[f32; 2]>,
    /// Everything else, flattened to world space (floor copies).
    pub meshes: Vec<Mesh>,
    /// Force: `sky` is the backdrop wall (world space), the original's 2D strip.
    pub backdrop_wall: bool,
    /// Pickup sprite meshes (node-local; place at each item placement).
    pub item_mesh: Option<Mesh>,
    /// Ball's sky: a unit drum carrying the 2D strip, and where the strip goes (game units: its bottom at
    /// the point `bottom_ahead` in front of the camera at height `bottom_y`, y down; `height` px tall).
    pub strip: Option<(Mesh, [f32; 3])>,
    /// An extra stage: its sky is a unit drum centred on the camera (the panorama and its fills),
    /// drawn first without depth.
    pub camera_drum: bool,
    /// The extra stages' and the arcade's floor patch: tile size (m) and tiles a side, laid around the fighters' midpoint snapped to
    /// whole tiles (the engine clips the floor copies to it).
    pub floor_patch: Option<[f32; 2]>,
    /// Tekken 3's, the arcade game's and Tekken 2's floor colours per vertex (scene extras `floor_shading`;
    /// `kumite_game::tekken::floor`).
    pub floor_shading: Option<FloorShading>,
    /// Tekken Tag's floor cells (scene extras `floor_levels`): their levels of detail and the window they are laid in.
    pub floor_levels: Option<FloorLevels>,
    /// Tekken Tag's arena fog (scene extras `fog`): FOGCOL (0..1) and the coefficient `line[0] + line[1] x depth` (mm,
    /// 255 none) and its floor (0); the fogged strips' vertices have 16 added to their normal's w.
    pub fog: Option<([f32; 3], [f32; 3])>,
    /// Tekken Tag's looping texture channels (scene extras `channels`).
    pub channels: Vec<TextureChannel>,
    pub placements: Vec<Placement>,
    /// Per texture (image): the glb asks for linear filtering (with mipmaps) and tiling both ways, as the
    /// extra levels do; the game's own stages ask for nearest and clamp.
    pub filtered: Vec<bool>,
    /// Per texture (image): the glb asks for linear filtering without mipmaps, tiling both ways (Tekken Tag's
    /// arenas: the PS2's TEX1 MXL 0).
    pub smooth: Vec<bool>,
    /// Per smooth texture (image): the glb clamps it both ways (the GS's CLAMP REGION_CLAMP).
    pub clamped: Vec<bool>,
    /// Per texture (image): the glb asks for sharp texels tiling both ways (the arcade stages' tiles).
    pub tiled: Vec<bool>,
    /// The sky is the stage's own model (scene extras `drum: "model"`: the arcade stages), not a drum of panels:
    /// both sides of its faces are drawn, but with `sky_cull` (`drum_cull`: wound anticlockwise from the front).
    pub sky_model: bool,
    pub sky_cull: bool,
    /// Scene extras `drum_depth: "floor"`: Tekken Tag's arenas, which the PS2 draws with one z-buffer for the model,
    /// the floor and the fighters.
    pub sky_floor_depth: bool,
    /// The 2D panorama behind the model (scene extras `sky`), and how it follows the camera.
    pub sky_picture: Option<SkyPicture>,
    /// An extra level (scene extras `level`): its name.
    pub extra_level: Option<String>,
    /// Its walk grid (scene extras `walls`): origin (m, x / z), cell (m), size (cells), rows (bit set = blocked).
    pub walls: Option<StageWalls>,
    /// The free floor the camera may stand over (scene extras `camera_walls`; the fighters' grid when absent).
    pub camera_walls: Option<StageWalls>,
    /// A Tekken 4 arena's fighter light (scene extras `fighter_light`, the Tekken 4 pack's): `ambient` and up to three
    /// `lights` (`dir` towards the light, `rgb`), 0..255 (128 = 1).
    pub fighter_light: Option<serde_json::Value>,
    /// The effects a Tekken 4 arena starts at once (scene extras `ps2_emitters`: Laboratory's steam vents): each one's kind,
    /// place (m) and way out, in the arena's place.
    pub emitters: Vec<(usize, Vec3, Vec3)>,
    /// A Tekken 4 arena's floor mist (scene extras `ps2_mist`: Laboratory's) and the arena's place (the placing root, m).
    pub mist: Option<(serde_json::Value, Mat4)>,
    /// A Tekken 4 arena's ground: its still opaque, blended (Lab's see-through floor) or underlaid (Arena's) faces turned
    /// up (to 37 degrees) within 3 m of the fight's floor, but those of nodes fading by the view's angle (Hon-Maru's
    /// rails and the boards beyond them), metres (t4conv's README: every drawn floor lies at its collision floor's
    /// height): what the feet stand on (and the shadows fall on where [`Self::shadow_sheets`] is empty).
    pub ground: Vec<[Vec3; 3]>,
    /// A Tekken 4 arena's turn about y in its place (radians; the pack's placing root): its reflections are of its own
    /// axes (None: not a Tekken 4 arena).
    pub env_turn: Option<f32>,
    /// A Tekken 4 arena's place: the pack's placing root, the PS2's arena metres to the fight's.
    pub t4_place: Mat4,
    /// How many of [`Self::ground`]'s faces, first, are solid (the others blended: Lab's see-through floor, Jungle's
    /// water).
    pub ground_solid: usize,
    /// A Tekken 4 arena's shadow receivers near the fight's floor, metres: the PS2 draws a fighter's shadow on these
    /// alone, once (GS dump of Beach: one sheet just over the sand and its wash). Laboratory's has none.
    pub shadow_sheets: Vec<[Vec3; 3]>,
    /// A Tekken 4 arena's collision floor (scene extras `t4_floor`, its UNDNEW polygons): those of group flag 1 turned
    /// up, as triangles (m).
    pub floor: Vec<[Vec3; 3]>,
    /// Its floor polygons of group flag 0x2000 (the bands along its walls), as triangles (m): over them both, the
    /// fight camera rises ([`kumite_sim::Floor::rise`]).
    pub t4_rise: Vec<[Vec3; 3]>,
    /// Its floor polygons of group flag 0x400 (the wet ones: Beach's sea, Jungle's stream) and of flag 0x1000 (the
    /// water's surface over them, 0x18A228), as triangles (m): the floor effects' splashes and rings.
    pub t4_wet: Vec<[Vec3; 3]>,
    pub t4_water: Vec<[Vec3; 3]>,
    /// Its floor polygons of group flag 0x8000, as triangles (m): where an event camera may stand.
    pub t4_cam: Vec<[Vec3; 3]>,
    /// The group flags of each triangle of [`Stage::floor`] (what its ground sounds like), and its polygons of group flag
    /// 2, as triangles (m): the ceilings.
    pub t4_flags: Vec<u32>,
    pub t4_roof: Vec<[Vec3; 3]>,
    /// A Tekken 4 arena's walls at the fighters' height (scene extras `t4_walls`, its MHO quads' feet): each one's ends
    /// x, z to x, z and its outward normal x, z (m).
    pub t4_walls: Vec<[f32; 6]>,
    /// ... and all its wall quads whole for Tekken 4's own rules (scene extras `t4_quads`, mm): the four corners x, y, z
    /// in order, then the outward normal x, y, z.
    pub t4_quads: Vec<[f32; 15]>,
    /// ... and its breakable objects (scene extras `t4_breaks`: `kumite_sim::breaks::Breaks::from_pack`), Null when it
    /// has none.
    pub t4_breaks: serde_json::Value,
}

/// A Tekken 4 arena's still solid meshes' free-standing pieces, a metre tall or more on a footprint of 2 m or less
/// (Statue's pillars, merged by the converter into its world mesh), moved into meshes of their own after the others:
/// what stands between the eye and a fighter shows as a ghost, as PCSX2 shows Tekken 4 drawing them (`app`'s
/// `Scene::ghosts`). Pieces: triangles sharing corners (to the mm). Their count.
fn split_pieces(sky: &mut Vec<Mesh>) -> usize {
    let mut pieces = vec![];
    for m in sky.iter_mut().filter(|m| m.blend == 0 && m.motion.is_none() && m.fade.is_none() && m.frames.is_none() && m.brk.is_none()) {
        let tris: Vec<[u32; 3]> = m.indices.as_chunks::<3>().0.iter().copied().filter(|t| t.iter().all(|&i| (i as usize) < m.vertices.len())).collect();
        // (each corner's place, mm, its piece by union-find)
        let mut ids: HashMap<[i32; 3], usize> = HashMap::new();
        let corner: Vec<usize> = (m.vertices.iter())
            .map(|v| {
                let n = ids.len();
                *ids.entry(v.pos.map(|c| (c * 1000.0).round() as i32)).or_insert(n)
            })
            .collect();
        let mut up: Vec<usize> = (0..ids.len()).collect();
        fn root(up: &mut [usize], mut i: usize) -> usize {
            while up[i] != i {
                up[i] = up[up[i]];
                i = up[i];
            }
            i
        }
        for t in &tris {
            let (a, b, c) = (root(&mut up, corner[t[0] as usize]), root(&mut up, corner[t[1] as usize]), root(&mut up, corner[t[2] as usize]));
            up[b] = a;
            let c2 = root(&mut up, c);
            up[c2] = a;
        }
        let mut groups: std::collections::BTreeMap<usize, Vec<[u32; 3]>> = std::collections::BTreeMap::new();
        for t in &tris {
            let r = root(&mut up, corner[t[0] as usize]);
            groups.entry(r).or_default().push(*t);
        }
        if groups.len() < 2 {
            continue;
        }
        let mut kept = vec![];
        for g in groups.into_values() {
            let ps = g.iter().flatten().map(|&i| Vec3::from(m.vertices[i as usize].pos));
            let [lo, hi] = ps.fold([Vec3::MAX, Vec3::MIN], |[lo, hi], p| [lo.min(p), hi.max(p)]);
            if hi.y - lo.y < 1.0 || hi.x - lo.x > 2.0 || hi.z - lo.z > 2.0 {
                kept.extend(g);
                continue;
            }
            let mut at: HashMap<u32, u32> = HashMap::new();
            let mut vertices = vec![];
            let indices = (g.iter().flatten())
                .map(|&i| {
                    *at.entry(i).or_insert_with(|| {
                        vertices.push(m.vertices[i as usize]);
                        vertices.len() as u32 - 1
                    })
                })
                .collect();
            pieces.push(Mesh { vertices, indices, ..m.clone() });
        }
        m.indices = kept.into_iter().flatten().collect();
    }
    // (a mesh all of whose pieces moved: gone)
    sky.retain(|m| !m.indices.is_empty());
    let n = pieces.len();
    sky.extend(pieces);
    n
}

/// A Tekken 4 arena's ground's height under `x`, `z` (metres, [`Stage::ground`]): its highest face there not over
/// `up`; None: no face.
pub fn ground_at(ground: &[[Vec3; 3]], x: f32, z: f32, up: f32) -> Option<f32> {
    ground_face(ground, x, z, up).map(|g| g.0)
}

/// [`ground_at`] and that face's normal (turned up).
pub fn ground_face(ground: &[[Vec3; 3]], x: f32, z: f32, up: f32) -> Option<(f32, Vec3)> {
    let p = glam::Vec2::new(x, z);
    let flat = |v: Vec3| glam::Vec2::new(v.x, v.z);
    (ground.iter())
        .filter_map(|&[a, b, c]| {
            // (its barycentric weights at p, the height they give)
            let (e, f, g) = (flat(b) - flat(a), flat(c) - flat(a), p - flat(a));
            let d = e.perp_dot(f);
            if d.abs() < 1e-9 {
                return None;
            }
            let (v, w) = (g.perp_dot(f) / d, e.perp_dot(g) / d);
            // Only normalize the face under the sample. Most stage
            // triangles miss every point of the sole.
            (v >= 0.0 && w >= 0.0 && v + w <= 1.0).then(|| {
                let n = (b - a).cross(c - a).normalize_or_zero();
                (a.y + v * (b.y - a.y) + w * (c.y - a.y), n * n.y.signum())
            })
        })
        .filter(|g| g.0 <= up)
        .reduce(|a, b| if b.0 > a.0 { b } else { a })
}

#[derive(Clone, Debug)]
pub struct StageWalls {
    pub origin: [f32; 2],
    pub cell: f32,
    pub size: [usize; 2],
    pub rows: Vec<Vec<u8>>,
}

impl Stage {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = kumite_fs::read(path).with_context(|| format!("loading {}", path.display()))?;
        Self::from_glb(&bytes).with_context(|| format!("loading {}", path.display()))
    }

    /// From a glb's bytes (any bytes: a bad file is an error, never a panic).
    pub fn from_glb(bytes: &[u8]) -> Result<Self> {
        unpanic(|| Self::parse_glb(bytes))
    }

    fn parse_glb(bytes: &[u8]) -> Result<Self> {
        let (doc, buffers, images) = import_glb(bytes)?;
        let get = |b: gltf::Buffer| Some(&buffers.get(b.index())?.0[..]);
        let textures = images.iter().map(to_image).collect::<Result<Vec<_>>>()?;
        let see_through: Vec<bool> = textures.iter().map(translucent).collect();
        // a Tekken 4 arena (scene extras `t4`: the Tekken 4 pack's, t4conv's glb as its gallery draws it)
        let t4 = doc.scenes().next().and_then(|s| s.extras().as_ref().and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok())).is_some_and(|v| v["t4"].is_u64());
        // a Tekken Tag arena (its scene's `drum_depth`)
        let tag = !t4 && doc.scenes().next().and_then(|s| s.extras().as_ref().and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok())).is_some_and(|v| v["drum_depth"] == "floor");
        // a Dead or Alive 2 stage (doa2conv's): its BLEND materials, named by their picture, are the GS's blended
        // strips (render flags 0x10/0x90, ABE 1)
        let doa2 = doc.as_json().asset.generator.as_deref() == Some("doa2conv");
        let mesh_data = |m: gltf::Mesh, xf: Mat4| -> Result<Vec<Mesh>> {
            let mut out = Vec::new();
            for prim in m.primitives() {
                let r = prim.reader(get);
                let pos: Vec<[f32; 3]> = r.read_positions().context("positions")?.collect();
                let uv: Vec<[f32; 2]> = r.read_tex_coords(0).context("uv")?.into_f32().collect();
                let col: Vec<[f32; 4]> = match r.read_colors(0) {
                    Some(c) => c.into_rgba_f32().collect(),
                    None => vec![[1.0; 4]; pos.len()],
                };
                if uv.len() < pos.len() || col.len() < pos.len() {
                    bail!("a primitive's attributes disagree");
                }
                let texture = prim.material().pbr_metallic_roughness().base_color_texture().map_or(0, |t| t.texture().source().index());
                // a floor's cells (TEXCOORD_1 the centre's x, z, TEXCOORD_2 the level and the count)
                let cells: Vec<[f32; 4]> = match (r.read_tex_coords(1), r.read_tex_coords(2)) {
                    (Some(c), Some(l)) => c
                        .into_f32()
                        .zip(l.into_f32())
                        .map(|([x, z], [l, n])| {
                            let c = xf.transform_point3(Vec3::new(x, 0.0, z));
                            [c.x, c.z, l, n]
                        })
                        .collect(),
                    _ => vec![[0.0; 4]; pos.len()],
                };
                if cells.len() < pos.len() {
                    bail!("a primitive's attributes disagree");
                }
                // Tekken Tag's arena: the normals of a material whose texture coordinates are made from them (extras `env`)
                let extras = prim.material().extras().as_ref().and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok()).unwrap_or_default();
                // (Tekken 4's `ps2_envmode`, its reflection's u, v from the normal (t4conv's gallery): 7 the cylinder, 7;
                // 1 the plane, 6 (kumite_render's env_uv). Their `ps2_envmap` scale and offset are all 1, 0)
                let env = if t4 { [(7, 7.0), (1, 6.0)].into_iter().find(|m| extras["ps2_envmode"].as_u64() == Some(m.0)).map_or(0.0, |m| m.1) } else { extras["env"].as_f64().unwrap_or(0.0) as f32 };
                // (and its fogged strips: 16 more)
                let w = env + if extras["fog"].as_f64().is_some_and(|f| f > 0.0) { 16.0 } else { 0.0 };
                // (a shade whose picture's alpha is the GS's, 128 = 1 (extras `gs_alpha`): the blend's As up to ~2,
                // arena 4's sky glow)
                // (Tekken 4's, `ps2_alpha_raw`: the same)
                let gs_alpha = if extras["gs_alpha"].as_f64().is_some_and(|f| f > 0.0) || extras["ps2_alpha_raw"] == true { 255.0 / 128.0 } else { 1.0 };
                // (Tekken 4's fogged materials, `ps2_fog`)
                let w = if t4 && extras["ps2_fog"] == true { env + 16.0 } else { w };
                // (Tekken 4's batches at Z 0, `ps2_z0`: 64 more, laid at the far plane, hiding nothing)
                let z0 = t4 && extras["ps2_z0"] == true;
                let w = if z0 { w + 64.0 } else { w };
                // (Tekken 4's vertex colours are (v / 128)^2.2, three.js multiplying linear texels: the arena is drawn on
                // the frame's sRGB bytes (`sky_floor_depth`, Camera::gamma), the GS's v / 128)
                let gamma = |c: f32| if t4 { c.max(0.0).powf(1.0 / 2.2) } else { c };
                // (Tekken 4's node scale, `ps2_envscale`: its VU1 program reflects about the normal as its node turns and
                // scales it, unnormalised)
                let env_scale = extras["ps2_envscale"].as_f64().unwrap_or(1.0) as f32;
                // (and Dead or Alive 2's: its stages' lit batches are lit by them)
                let normals: Vec<[f32; 4]> = match r.read_normals().filter(|_| env > 0.0 || doa2) {
                    // (Tekken 4's turned with their node)
                    Some(n) if t4 => n.map(|n| (xf.transform_vector3(Vec3::from(n)).normalize_or_zero() * env_scale).extend(w).to_array()).collect(),
                    Some(n) => n.map(|n| [n[0], n[1], n[2], w]).collect(),
                    None => vec![[0.0, 0.0, 0.0, w]; pos.len()],
                };
                if normals.len() < pos.len() {
                    bail!("a primitive's attributes disagree");
                }
                let vertices: Vec<Vertex> = pos
                    .iter()
                    .zip(&uv)
                    .zip(&col)
                    .zip(&cells)
                    .zip(&normals)
                    .map(|((((&p, &uv), &[r, g, b, a]), &cell), &normal)| Vertex {
                        pos: xf.transform_point3(Vec3::from(p)).to_array(),
                        uv,
                        color: [gamma(r), gamma(g), gamma(b), a * gs_alpha],
                        cell,
                        normal,
                    })
                    .collect();
                let indices: Vec<u32> = r.read_indices().context("indices")?.into_u32().collect();
                if indices.iter().any(|&i| i as usize >= pos.len()) {
                    bail!("an index past the vertices");
                }
                let prim_extras = prim.extras().as_ref().and_then(|e| serde_json::from_str::<serde_json::Value>(e.get()).ok()).unwrap_or_default();
                let order = prim_extras["ps2_order"].as_u64().and_then(|o| u32::try_from(o).ok());
                let chunk = prim_extras["chunk"].as_u64().and_then(|o| u32::try_from(o).ok());
                let motion = match prim.extras() {
                    Some(e) => {
                        let v: serde_json::Value = serde_json::from_str(e.get())?;
                        let vec = |a: &serde_json::Value| Some(Vec3::new(a[0].as_f64()? as f32, a[1].as_f64()? as f32, a[2].as_f64()? as f32));
                        let spin = &v["spin"];
                        match (vec(&spin["pivot"]), vec(&spin["axis"]).and_then(Vec3::try_normalize), spin["rate"].as_f64(), v["frames"].as_u64(), v["step"].as_u64()) {
                            (Some(pivot), Some(axis), Some(rate), ..) => {
                                let period = spin["period"].as_u64().and_then(|p| u32::try_from(p).ok()).filter(|p| *p > 0);
                                Some(Motion::Spin { pivot: xf.transform_point3(pivot), axis: xf.transform_vector3(axis), rate: rate as f32, period })
                            }
                            // (the frames are images of the glb)
                            (.., Some(frames), Some(step)) if (1..=64).contains(&frames) && texture + frames as usize <= images.len() => {
                                Some(Motion::Frames { frames: frames as usize, step: (step as u32).max(1) })
                            }
                            _ => None,
                        }
                    }
                    None => None,
                };
                let blend = match (t4, extras["ps2_blend"].as_str(), prim.material().name()) {
                    // Tekken 4's passes (t4conv's `ps2_blend`): Cs + Cd, Cd x As, Cs over Cd by As; the rest drawn over.
                    // A mask writing only the frame's alpha (10), the pass weighted by it (11: Cs x Ad + Cd)
                    (true, _, _) if extras["ps2_alpha_only"] == true => 10,
                    (true, Some("alpha"), _) if extras["ps2_dst_alpha"] == true => 13,
                    (true, _, _) if extras["ps2_dst_alpha"] == true => 11,
                    (true, Some("additive"), _) => 1,
                    (true, Some("multiply"), _) => 2,
                    (true, Some(_), _) => 3,
                    (true, None, _) if prim.material().alpha_mode() == gltf::material::AlphaMode::Blend => 3,
                    // (opaque at Z 0: drawn first without depth, as an underlay)
                    (true, None, _) if z0 && prim.material().alpha_mode() == gltf::material::AlphaMode::Opaque => 8,
                    (true, None, _) if z0 => 7,
                    // (opaque: its picture's alpha unread, as three.js draws an OPAQUE material; 5 until `t4_nodes`
                    // gives it an opaque copy of its picture)
                    (true, None, _) if prim.material().alpha_mode() == gltf::material::AlphaMode::Opaque => 5,
                    (true, None, _) => 0,
                    _ if doa2 && prim.material().alpha_mode() == gltf::material::AlphaMode::Blend => 3,
                    (_, _, Some("additive")) => 1,
                    (_, _, Some("shade")) => 2,
                    (_, _, Some("subtract")) => 24,
                    (_, _, Some("previous_frame")) => 5,
                    // Tekken Tag's ordinary blend (ALPHA 0x44, unnamed) faded by its vertices' alpha: the hall's
                    // floor's dark edge, a mist
                    (_, _, None) if prim.material().alpha_mode() == gltf::material::AlphaMode::Blend && col.iter().any(|c| c[3] < 1.0) => 3,
                    // ... or by its picture's own: scenery mostly see-through (King's waterfall, Eddy's clouds) is
                    // blended, as the GS blends every 0x44 strip; a cut-out at half would leave its shape solid
                    // shortcut: the rest of the scenery is cut at half; upgrade: as the floor's cells below
                    (_, _, None) if prim.material().alpha_mode() == gltf::material::AlphaMode::Blend && see_through.get(texture) == Some(&true) && cells.iter().all(|c| c[3] == 0.0) => 3,
                    // ... a floor cell's (Eddy's grass): its texels of full alpha drawn with their depth, the others
                    // blended over them (TEST 0x5180B: AFAIL FB_ONLY)
                    (_, _, None) if prim.material().alpha_mode() == gltf::material::AlphaMode::Blend && cells.iter().any(|c| c[3] > 0.0) => 4,
                    // ... its strips without blending are solid: TEST 0x5180B's AFAIL FB_ONLY writes the colour of every
                    // texel, the alpha only what a later pass reads (the dojo's ceiling, lit by its own); 5 until
                    // `opaque_copies`
                    // shortcut: a texel of alpha under half also hides what is behind it, which the GS leaves out of
                    // the depth; upgrade: a blend that writes no depth for them
                    // (not what lies over 30 m up: before the converter named it, arena 10's subtracting cloud was
                    // marked as one too, and stays cut out there)
                    _ if tag && prim.material().alpha_mode() == gltf::material::AlphaMode::Mask && pos.iter().any(|p| p[1] < 30.0) => 5,
                    _ => 0,
                };
                // (a pass at Z 0 painted among the underlays, in its order)
                let blend = if z0 && matches!(blend, 1..=3) { 20 + blend } else { blend };
                // (a Tekken 4 material of both sides: its triangles again the other way round, the arena's model being
                // drawn one side only)
                let mut indices = indices;
                if t4 && prim.material().double_sided() {
                    let back: Vec<u32> = indices.as_chunks::<3>().0.iter().flat_map(|&[a, b, c]| [a, c, b]).collect();
                    indices.extend(back);
                }
                // (Tekken 4's slide: t4conv's estimate a second, `ps2_scroll`, in its picture's tiles (`ps2_uvscale`))
                let pair = |k: &str| [0, 1].map(|i| extras[k][i].as_f64().unwrap_or(0.0) as f32);
                let scroll = if t4 { pair("ps2_scroll").map(|v| v / 60.0) } else { [0.0; 2] };
                // (an effect node's own a frame is in its page's units: its picture's `ps2_uvscale` turns them to its own)
                let scale = if t4 { pair("ps2_uvscale") } else { [0.0; 2] };
                // (Tekken 4's flipbook: its frames' images in a row, the first shown at the start)
                let flip: Vec<usize> = extras["ps2_frames"].as_array().into_iter().flatten().filter_map(|t| doc.textures().nth(t.as_u64()? as usize).map(|t| t.source().index())).collect();
                let in_row = flip.len() > 1 && flip.windows(2).all(|w| w[1] == w[0] + 1) && flip.last().is_some_and(|&l| l < images.len());
                let (texture, frames) = match flip.first() {
                    Some(&first) if (t4 || doa2) && in_row => (first, Some((flip.len(), (60.0 / extras["ps2_fps"].as_f64().unwrap_or(30.0).max(1.0)).round().max(1.0) as u32))),
                    _ => (texture, None),
                };
                let doa2_light =
                    serde_json::from_value::<Vec<f32>>(prim_extras["doa2_light"].clone()).ok().filter(|l| matches!(l.len(), 9 | 10)).map(|l| std::array::from_fn(|i| l.get(i).copied().unwrap_or(0.0)));
                let doa2_list = prim_extras["doa2_list"].as_u64().and_then(|l| u8::try_from(l).ok()).unwrap_or(0);
                out.push(Mesh { texture, vertices, indices, motion, blend, fade: None, scroll, scale, frames, brk: None, order, chunk, doa2_light, doa2_list });
            }
            Ok(out)
        };
        let mut st = Stage {
            name: String::new(),
            textures,
            sky: vec![],
            sky_base_y: 0.0,
            sky_y_scale: 1.0,
            sky_first: false,
            backdrop_wall: false,
            background: [0; 3],
            floor_period: None,
            meshes: vec![],
            item_mesh: None,
            strip: None,
            camera_drum: false,
            floor_patch: None,
            floor_shading: None,
            floor_levels: None,
            fog: None,
            channels: vec![],
            placements: vec![],
            filtered: vec![false; images.len()],
            tiled: vec![false; images.len()],
            smooth: vec![false; images.len()],
            clamped: vec![false; images.len()],
            sky_model: false,
            sky_cull: false,
            sky_floor_depth: false,
            sky_picture: None,
            extra_level: None,
            walls: None,
            camera_walls: None,
            fighter_light: None,
            emitters: Vec::new(),
            mist: None,
            ground: vec![],
            env_turn: None,
            t4_place: Mat4::IDENTITY,
            ground_solid: 0,
            shadow_sheets: Vec::new(),
            floor: vec![],
            t4_rise: vec![],
            t4_wet: vec![],
            t4_water: vec![],
            t4_cam: vec![],
            t4_flags: vec![],
            t4_roof: vec![],
            t4_walls: vec![],
            t4_quads: vec![],
            t4_breaks: serde_json::Value::Null,
        };
        for t in doc.textures() {
            let s = t.sampler();
            if s.mag_filter() == Some(gltf::texture::MagFilter::Linear) {
                let mipmaps = s.min_filter() != Some(gltf::texture::MinFilter::Linear);
                if let Some(f) = if mipmaps { &mut st.filtered } else { &mut st.smooth }.get_mut(t.source().index()) {
                    *f = true;
                }
                let clamp = gltf::texture::WrappingMode::ClampToEdge;
                if let (false, true, Some(c)) = (mipmaps, s.wrap_s() == clamp && s.wrap_t() == clamp, st.clamped.get_mut(t.source().index())) {
                    *c = true;
                }
            } else if s.wrap_t() == gltf::texture::WrappingMode::Repeat
                && let Some(f) = st.tiled.get_mut(t.source().index())
            {
                *f = true;
            }
        }
        // (Tekken 4's pictures are shared by textures of both wraps: one that any tiles tiles, its reflections' v past 0)
        if t4 {
            for t in doc.textures().filter(|t| t.sampler().wrap_s() == gltf::texture::WrappingMode::Repeat || t.sampler().wrap_t() == gltf::texture::WrappingMode::Repeat) {
                if let Some(c) = st.clamped.get_mut(t.source().index()) {
                    *c = false;
                }
            }
        }
        let scene = doc.scenes().next().context("no scene")?;
        st.name = scene.name().unwrap_or_default().to_string();
        if let Some(extras) = scene.extras() {
            let v: serde_json::Value = serde_json::from_str(extras.get())?;
            st.sky_base_y = v["drum_base_y"].as_f64().unwrap_or(0.0) as f32 / 1000.0;
            st.sky_y_scale = v["drum_y_scale"].as_f64().unwrap_or(1.0) as f32;
            st.sky_first = v["drum_before_floor"].as_bool().unwrap_or(false);
            st.sky_model = v["drum"] == "model";
            st.sky_cull = v["drum_cull"] == true;
            st.sky_floor_depth = v["drum_depth"] == "floor";
            let sky = &v["sky"];
            if let Some(image) = sky["image"].as_u64().map(|i| i as usize).filter(|&i| i < images.len()) {
                let num = |k: &str| sky[k].as_f64().map(|x| x as f32);
                let rgb = |k: &str| sky[k].as_array().filter(|a| a.len() == 3).map(|a| std::array::from_fn(|i| a[i].as_u64().unwrap_or(0).min(255) as u8));
                st.sky_picture = Some(SkyPicture {
                    image,
                    fov: num("fov").filter(|f| *f >= 1.0).unwrap_or(40.0),
                    ybase: num("ybase").unwrap_or(0.0),
                    pitchmul: num("pitchmul").unwrap_or(288.0),
                    top: rgb("top"),
                    bottom: rgb("bottom"),
                    max_y: num("max_y"),
                    min_y: num("min_y"),
                });
            }
            if let Some(rgb) = v["background_rgb"].as_array() {
                st.background = std::array::from_fn(|k| rgb.get(k).and_then(|c| c.as_u64()).unwrap_or(0) as u8);
            }
            let p = &v["panorama_strip"];
            let strip_at = p.is_object().then(|| [p["bottom_ahead"].as_f64().unwrap_or(6656.0) as f32, p["bottom_y"].as_f64().unwrap_or(256.0) as f32, p["height"].as_f64().unwrap_or(256.0) as f32]);
            st.strip = strip_at.map(|a| (Mesh::default(), a));
            st.floor_period = v["floor_period"].as_array().and_then(|a| Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32]));
            st.camera_drum = v["camera_drum"].as_bool().unwrap_or(false);
            let fl = &v["floor_levels"];
            let num = |x: &serde_json::Value| x.as_f64().map(|v| v as f32);
            st.floor_levels = (|| {
                let limits = [num(&fl["limits"][0])?, num(&fl["limits"][1])?, num(&fl["limits"][2])?, num(&fl["limits"][3])?];
                let cell = [num(&fl["cell"][0])?, num(&fl["cell"][1])?];
                let window = (|| Some([num(&fl["window"][0])?, num(&fl["window"][1])?]))().filter(|w| w.iter().all(|n| (1.0..=64.0).contains(n)));
                let corner = num(&fl["corner"])?;
                Some(FloorLevels { limits, half: cell.map(|c| c * corner / 2.0), cell, window, reach: num(&fl["reach"]).unwrap_or(f32::MAX) })
            })()
            .filter(|l| l.cell.iter().all(|c| *c > 0.0));
            let fog = &v["fog"];
            st.fog = (|| Some(([0, 1, 2].map(|k| fog["colour"][k].as_f64().unwrap_or(0.0) as f32 / 255.0), [fog["line"][0].as_f64()? as f32, fog["line"][1].as_f64()? as f32, 0.0])))();
            // (each channel's textures among the stage's, its rectangle inside its image)
            let fits = |c: &TextureChannel| {
                let (Some(im), Some(last)) = (st.textures.get(c.image), c.first.checked_add(c.frames).filter(|e| *e <= st.textures.len())) else { return false };
                let [x, y, w, h] = c.rect.map(u64::from);
                c.frames > 0 && x + w <= u64::from(im.width) && y + h <= u64::from(im.height) && st.textures[c.first..last].iter().all(|t| (u64::from(t.width), u64::from(t.height)) == (w, h))
            };
            st.channels = serde_json::from_value::<Vec<TextureChannel>>(v["channels"].clone()).unwrap_or_default().into_iter().filter(fits).collect();
            st.floor_patch = v["floor_patch"].as_array().and_then(|a| Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32]));
            st.extra_level = v["level"].as_str().map(str::to_string);
            let grid = |w: &serde_json::Value| {
                let f = |x: &serde_json::Value| x.as_f64().unwrap_or(0.0) as f32;
                let hex = |r: &str| (0..r.len() / 2).filter_map(|i| u8::from_str_radix(r.get(2 * i..2 * i + 2)?, 16).ok()).collect();
                w.is_object().then(|| StageWalls {
                    origin: [f(&w["origin"][0]), f(&w["origin"][1])],
                    cell: f(&w["cell"]),
                    size: [w["size"][0].as_u64().unwrap_or(0) as usize, w["size"][1].as_u64().unwrap_or(0) as usize],
                    rows: w["rows"].as_array().into_iter().flatten().map(|r| hex(r.as_str().unwrap_or_default())).collect(),
                })
            };
            st.walls = grid(&v["walls"]);
            let f = |x: &serde_json::Value| x.as_f64().unwrap_or(0.0) as f32;
            for p in v["t4_floor"].as_array().into_iter().flatten() {
                let c: Vec<Vec3> = p["v"].as_array().into_iter().flatten().map(|c| Vec3::new(f(&c[0]), f(&c[1]), f(&c[2]))).collect();
                let tris = (2..c.len()).filter_map(|k| Some([*c.first()?, *c.get(k - 1)?, *c.get(k)?]));
                let flags = p["f"].as_u64().unwrap_or(0);
                if flags & 0x2000 != 0 {
                    st.t4_rise.extend(tris.clone());
                }
                if flags & 0x400 != 0 {
                    st.t4_wet.extend(tris.clone());
                }
                if flags & 0x1000 != 0 {
                    st.t4_water.extend(tris.clone());
                }
                if flags & 0x8000 != 0 {
                    st.t4_cam.extend(tris.clone());
                }
                if flags & 2 != 0 {
                    st.t4_roof.extend(tris.clone());
                }
                // (the floor is group flag 1's, 0x18AC68 with mask 1: not the water's surface over Beach's sea, Jungle's stream)
                if flags & 1 != 0 && f(&p["n"][1]) > 0.05 {
                    st.floor.extend(tris);
                    st.t4_flags.resize(st.floor.len(), flags as u32);
                }
            }
            st.t4_walls = (v["t4_walls"].as_array().into_iter().flatten()).filter_map(|w| w.as_array().filter(|a| a.len() == 6).map(|a| std::array::from_fn(|k| a.get(k).map_or(0.0, f)))).collect();
            st.t4_breaks = v["t4_breaks"].clone();
            st.t4_quads = (v["t4_quads"].as_array().into_iter().flatten()).filter_map(|w| w.as_array().filter(|a| a.len() == 15).map(|a| std::array::from_fn(|k| a.get(k).map_or(0.0, f)))).collect();
            st.camera_walls = grid(&v["camera_walls"]).or_else(|| st.walls.clone());
            st.floor_shading =
                serde_json::from_value::<FloorShading>(v["floor_shading"].clone()).ok().filter(|l| l.fade.len() == 1024 && (1..=0xFFFF).contains(&l.tile) && l.fade_depth.iter().all(|d| *d > 0));
            // an arcade stage: the game draws only the 10 x 10 floor tiles round the fighters' midpoint snapped to
            // whole tiles (0x801AA9C0), the model's ring and sky beyond them, not a floor for ever
            if st.sky_model && st.floor_patch.is_none() {
                st.floor_patch = st.floor_shading.as_ref().map(|l| [l.tile as f32 / 1000.0, 10.0]);
            }
        }
        if t4 {
            Self::t4_nodes(&mut st, &doc, &scene, &buffers, &mesh_data)?;
            opaque_copies(&mut st, true);
            // (the batches at Z 0 in the PS2's draw order, `ps2_order`: later ones cover earlier ones, Underground's
            // stands its far city)
            let at: Vec<usize> = (0..st.sky.len()).filter(|&i| st.sky.get(i).is_some_and(|m| matches!(m.blend, 7 | 21..=23))).collect();
            let mut under: Vec<Mesh> = at.iter().filter_map(|&i| st.sky.get_mut(i).map(std::mem::take)).collect();
            under.sort_by_key(|m| m.order.unwrap_or(u32::MAX));
            for (&i, m) in at.iter().zip(under) {
                if let Some(s) = st.sky.get_mut(i) {
                    *s = m;
                }
            }
            // (the pieces not ground: shown as ghosts, a shadow's depth on them would hide the fighters)
            let pieces = split_pieces(&mut st.sky);
            let whole = st.sky.len() - pieces;
            let pos = |m: &Mesh, i: u32| m.vertices.get(i as usize).map(|v| Vec3::from(v.pos));
            // (the solid faces first, then the blended ones; not a node's that fades away by the view, 0x100, or the
            // eye's nearness, 0x18: its shadow would float there)
            let faces = |solid: bool| {
                (st.sky[..whole].iter())
                    .filter(move |m| {
                        m.motion.is_none() && matches!(m.blend, 0 | 3 | 7 | 12 | 23) && (!matches!(m.blend, 3 | 23)) == solid && m.fade.is_none_or(|(f, part)| part != 2 && f.flags & 0x118 == 0)
                    })
                    .flat_map(|m| {
                        // Laboratory's sloped ring is a blended underlay (23). Keep only
                        // underlays on the walkable floor, excluding distant scenery.
                        let floor = &st.floor;
                        m.indices.as_chunks::<3>().0.iter().filter_map(move |t| {
                            let tri = [pos(m, t[0])?, pos(m, t[1])?, pos(m, t[2])?];
                            if m.blend == 23 {
                                let mid = (tri[0] + tri[1] + tri[2]) / 3.0;
                                let y = ground_at(floor, mid.x, mid.z, mid.y + 0.025)?;
                                if (mid.y - y).abs() > 0.025 {
                                    return None;
                                }
                            }
                            Some(tri)
                        })
                    })
                    .filter(|[a, b, c]| (b - a).cross(c - a).normalize_or_zero().y.abs() > 0.8 && [a, b, c].iter().all(|v| v.y.abs() < 3.0))
            };
            // (the shadow receivers' faces, [`Stage::t4_nodes`]: not drawn and no ground, 6 to 30 mm over the floor)
            let receivers = std::mem::take(&mut st.ground);
            // (one side of each: a two-sided one is here twice, and would darken twice)
            st.shadow_sheets = receivers.into_iter().filter(|[a, b, c]| (b - a).cross(c - a).normalize_or_zero().y > 0.8 && [a, b, c].iter().all(|v| v.y.abs() < 3.0)).collect();
            st.ground = faces(true).collect();
            st.ground_solid = st.ground.len();
            st.ground.extend(faces(false).collect::<Vec<_>>());
            return Ok(st);
        }
        // the objects' animations: each node's keys
        let mut keys: HashMap<usize, (Vec<Vec3>, Vec<Quat>)> = HashMap::new();
        for ch in doc.animations().flat_map(|a| a.channels()) {
            let k = keys.entry(ch.target().node().index()).or_default();
            match ch.reader(get).read_outputs().context("animation outputs")? {
                gltf::animation::util::ReadOutputs::Translations(t) => k.0 = t.map(Vec3::from).collect(),
                gltf::animation::util::ReadOutputs::Rotations(q) => k.1 = q.into_f32().map(|q| Quat::from_array(q).normalize()).collect(),
                _ => {}
            }
        }
        // (a node under `objects` carries its chain of joints)
        let mut stack: Vec<(gltf::Node, Mat4, Option<Vec<Joint>>)> = scene.nodes().map(|n| (n, Mat4::IDENTITY, None)).collect();
        while let Some((n, parent, chain)) = stack.pop() {
            let xf = parent * Mat4::from_cols_array_2d(&n.transform().matrix());
            let name = n.name().unwrap_or_default();
            if let Some(mut chain) = chain {
                let (t, r, s) = n.transform().decomposed();
                let (translations, rotations) = keys.remove(&n.index()).unwrap_or_default();
                let face = n.extras().as_ref().and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok()).is_some_and(|x| x["face"] == "camera");
                chain.push(Joint { rest: (Vec3::from(t), Quat::from_array(r).normalize(), Vec3::from(s)), translations, rotations, face, eye: false, name: name.to_string(), fade: None });
                if let Some(m) = n.mesh() {
                    st.sky.extend(mesh_data(m, Mat4::IDENTITY)?.into_iter().map(|mesh| Mesh { motion: Some(Motion::Track(chain.clone())), ..mesh }));
                }
                stack.extend(n.children().map(|c| (c, xf, Some(chain.clone()))));
                continue;
            }
            if name == "objects" {
                stack.extend(n.children().map(|c| (c, xf, Some(vec![]))));
                continue;
            }
            if let Some(extras) = n.extras() {
                let v: serde_json::Value = serde_json::from_str(extras.get())?;
                st.placements.push(Placement { name: name.to_string(), position: xf.w_axis.truncate(), extras: v });
                if let (Some(m), None) = (n.mesh(), &st.item_mesh) {
                    st.item_mesh = mesh_data(m, Mat4::IDENTITY)?.into_iter().next();
                }
            } else if let Some(m) = n.mesh() {
                if name == "sky" {
                    st.sky.extend(mesh_data(m, Mat4::IDENTITY)?);
                } else if name == "backdrop_wall" {
                    st.sky.extend(mesh_data(m, xf)?);
                    st.backdrop_wall = true;
                } else if name == "panorama_strip" {
                    if let (Some(mesh), Some(strip)) = (mesh_data(m, Mat4::IDENTITY)?.into_iter().next(), st.strip.as_mut()) {
                        strip.0 = mesh;
                    }
                } else {
                    st.meshes.extend(mesh_data(m, xf)?);
                }
            }
            stack.extend(n.children().map(|c| (c, xf, None)));
        }
        if tag {
            opaque_copies(&mut st, false);
        }
        Ok(st)
    }

    /// A blended Tekken 4 layer's triangles of full alpha, solid (5), and the rest of it: the PS2 blends both, but a texel
    /// of As 0x80 writes its depth too (TEST 0x51809: ATST EQUAL 0x80, AFAIL FB_ONLY), so Jungle's bank hides the water
    /// level under it.
    /// shortcut: opaque pictures only, a cut-out one's full texels write none; upgrade: the grass's two passes (4)
    fn t4_solid(mut m: Mesh, textures: &[Image]) -> Vec<Mesh> {
        let opaque = textures.get(m.texture).is_some_and(|t| t.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        if m.blend != 3 || m.fade.is_some() || m.order.is_some() || !opaque {
            return vec![m];
        }
        let full = |t: &[u32; 3]| t.iter().all(|&i| m.vertices.get(i as usize).is_some_and(|v| v.color[3] >= 0.996));
        let (solid, rest): (Vec<[u32; 3]>, Vec<[u32; 3]>) = m.indices.as_chunks::<3>().0.iter().partition(|t| full(t));
        if solid.is_empty() {
            return vec![m];
        }
        let solid = Mesh { blend: 5, indices: solid.into_flattened(), ..m.clone() };
        m.indices = rest.into_flattened();
        [solid, m].into_iter().filter(|m| !m.indices.is_empty()).collect()
    }

    /// A Tekken 4 arena's nodes (t4conv's glb, under the pack's placing root): everything is its model (`sky`, drawn as
    /// the arcade stages' model); a node that moves (its animation: helicopters' flights and rotors), faces the eye
    /// (`ps2_billboard`: light glows, turned about y) or follows it (`camera_locked`: the far scenery) is a chain of
    /// joints. Its underlay floors (`ps2_underlay`) are drawn first without depth, as the PS2 draws them (blended ones 50 cm lower). Its fog
    /// (`ps2_fog`: colour, near and far in m, the coefficient at each) is the GS's line; the PS2 clears to black, not to
    /// the fog's colour; its fighter light is kept.
    fn t4_nodes<'a>(st: &mut Stage, doc: &'a gltf::Document, scene: &gltf::Scene<'a>, buffers: &[gltf::buffer::Data], mesh_data: &impl Fn(gltf::Mesh<'a>, Mat4) -> Result<Vec<Mesh>>) -> Result<()> {
        let get = |b: gltf::Buffer| Some(&buffers.get(b.index())?.0[..]);
        let extras = |x: Option<&Box<serde_json::value::RawValue>>| x.and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok()).unwrap_or_default();
        let v = extras(scene.extras().as_ref());
        (st.sky_model, st.sky_cull, st.sky_floor_depth) = (true, true, true);
        let fog = &v["ps2_fog"];
        let near = fog["near"].as_f64().unwrap_or(0.0);
        if let Some(far) = fog["far"].as_f64().filter(|f| *f > near) {
            // (0x2534D0: the coefficient `at_near` at near to `at_far` at far; older packs: 255 to 0)
            let (a, b) = (fog["at_near"].as_f64().unwrap_or(255.0), fog["at_far"].as_f64().unwrap_or(0.0));
            let k = (b - a) / ((far - near) * 1000.0);
            st.fog = Some(([0, 1, 2].map(|c| fog["color"][c].as_f64().unwrap_or(0.0) as f32), [(a - k * near * 1000.0) as f32, k as f32, 0.0]));
        }
        st.fighter_light = v.get("fighter_light").cloned();
        // (the effects it starts: the way out the record's z turned by its YXZ angles, in the arena's place)
        let root = scene.nodes().next().map_or(Mat4::IDENTITY, |n| Mat4::from_cols_array_2d(&n.transform().matrix()));
        st.env_turn = Some((-root.x_axis.z).atan2(root.x_axis.x));
        st.t4_place = root;
        let num = |a: &serde_json::Value, k: usize| a[k].as_f64().unwrap_or(0.0) as f32;
        let emitters = v["ps2_emitters"].as_array().into_iter().flatten();
        st.emitters = emitters
            .filter_map(|w| {
                let (p, r) = (&w["p"], &w["r"]);
                let out = Quat::from_euler(glam::EulerRot::YXZ, num(r, 1), num(r, 0), num(r, 2)) * Vec3::Z;
                Some((w["kind"].as_u64()? as usize, root.transform_point3(Vec3::new(num(p, 0), num(p, 1), num(p, 2))), root.transform_vector3(out).normalize_or_zero()))
            })
            .collect();
        st.mist = v.get("ps2_mist").cloned().map(|m| (m, root));
        // the animations' keys, one a frame (60 Hz), the last the first again
        let mut keys: HashMap<usize, (Vec<Vec3>, Vec<Quat>)> = HashMap::new();
        for ch in doc.animations().flat_map(|a| a.channels()) {
            let r = ch.reader(get);
            let times: Vec<f32> = r.read_inputs().context("animation inputs")?.collect();
            let end = times.last().copied().filter(|t| t.is_finite() && *t > 0.0 && *t < 600.0);
            let (Some(end), true) = (end, times.windows(2).all(|w| w[0] <= w[1])) else { continue };
            let frames = (end * 60.0).round().max(1.0) as usize;
            // (the keys around time t and the share of the next)
            let at = |t: f32| {
                let k = times.partition_point(|x| *x <= t).clamp(1, times.len().max(1)) - 1;
                let (a, b) = (times.get(k).copied().unwrap_or(0.0), times.get(k + 1).copied());
                (k, b.filter(|b| *b > a).map_or(0.0, |b| ((t - a) / (b - a)).clamp(0.0, 1.0)))
            };
            let k = keys.entry(ch.target().node().index()).or_default();
            match r.read_outputs().context("animation outputs")? {
                gltf::animation::util::ReadOutputs::Translations(t) => {
                    let t: Vec<Vec3> = t.map(Vec3::from).collect();
                    k.0 = (0..=frames)
                        .filter_map(|f| {
                            let (i, u) = at(f as f32 / 60.0);
                            Some(t.get(i)?.lerp(*t.get(i + 1).or(t.get(i))?, u))
                        })
                        .collect();
                }
                gltf::animation::util::ReadOutputs::Rotations(q) => {
                    let q: Vec<Quat> = q.into_f32().map(|q| Quat::from_array(q).normalize()).collect();
                    k.1 = (0..=frames)
                        .filter_map(|f| {
                            let (i, u) = at(f as f32 / 60.0);
                            Some(q.get(i)?.slerp(*q.get(i + 1).or(q.get(i))?, u))
                        })
                        .collect();
                }
                _ => {}
            }
        }
        let (mut masked, mut glows) = (vec![], vec![]);
        let mut stack: Vec<(gltf::Node, Vec<Joint>, bool, bool)> = scene.nodes().map(|n| (n, vec![], false, false)).collect();
        stack.reverse();
        while let Some((n, mut chain, moving, under)) = stack.pop() {
            let ex = extras(n.extras().as_ref());
            let (t, r, s) = n.transform().decomposed();
            let (translations, rotations) = keys.remove(&n.index()).unwrap_or_default();
            let face = ex["ps2_billboard"] == true;
            let eye = ex["ps2_eye"] == true;
            let moving = moving || face || eye || !translations.is_empty() || !rotations.is_empty();
            // (a node a breakable object's script shows or hides)
            let brk = ex["ps2_brk"].as_u64().and_then(|v| u32::try_from(v).ok());
            let under = under || ex["ps2_underlay"] == true;
            // (its fades, `ps2_fx`, in the arena's place: the placing root's turn and shift)
            let fx = &ex["ps2_fx"];
            let place = chain.first().map_or(Mat4::IDENTITY, |j| j.at(0));
            let v3 = |v: &serde_json::Value| Vec3::new(v[0].as_f64().unwrap_or(0.0) as f32, v[1].as_f64().unwrap_or(0.0) as f32, v[2].as_f64().unwrap_or(0.0) as f32);
            let num = |k: &str| fx[k].as_f64().unwrap_or(0.0) as f32;
            let fade = fx["flags"].as_u64().map(|f| f as u32).filter(|f| f & 0x338 != 0).map(|flags| Fade {
                flags,
                a: num("a"),
                b: num("b"),
                near: num("near"),
                far: num("far"),
                axis: place.transform_vector3(v3(&fx["axis"])),
                centre: place.transform_point3(v3(&ex["centre"])),
                half: num("half"),
                low: num("low"),
                side: place.transform_vector3(v3(&fx["side"])),
                origin: place.transform_point3(v3(&fx["origin"])),
                floors: false,
                gone: num("gone"),
                shift: num("shift"),
                gain: num("gain"),
                radius: num("radius"),
            });
            chain.push(Joint { rest: (Vec3::from(t), Quat::from_array(r).normalize(), Vec3::from(s)), translations, rotations, face, eye, name: n.name().unwrap_or_default().to_string(), fade });
            if let Some(m) = n.mesh() {
                let xf = Joint::chain(&chain, 0, Mat4::IDENTITY, Vec3::ZERO);
                let mut meshes = mesh_data(m.clone(), if moving { Mat4::IDENTITY } else { xf })?;
                // (an effect node, all its passes blended, fades as the eye moves: it moves, its joint fading it; the
                // gallery's, which leaves the solid ones' fades (the game's culling) out; PCSX2: Hon-Maru's walls with
                // fades stay drawn where the camera looks at them)
                let fading = !moving && fade.is_some() && meshes.iter().all(|m| matches!(m.blend, 1..=4 | 10 | 11));
                if fading {
                    meshes = mesh_data(m, Mat4::IDENTITY)?;
                } else if let (false, Some(f)) = (moving && !face, fade) {
                    // (a still node, or one turned to the eye (0x180EF0: TEKKEN FORCE stage 2's trees), with solid layers
                    // fades too, 0x1814f4 on every node: its blended layers by their
                    // colours, its opaque ones swapped for a blended copy while under 1; the converter's axis is the
                    // runtime node's +0x20, PCSX2 RAM, Hon-Maru: the railing gone with the eye beyond it)
                    // (a node of floors only: `Fade::floors`)
                    let flat = meshes.iter().all(|m| {
                        m.indices.as_chunks::<3>().0.iter().all(|t| {
                            let p = t.map(|i| m.vertices.get(i as usize).map_or(Vec3::ZERO, |v| Vec3::from(v.pos)));
                            (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero().y.abs() > 0.8
                        })
                    });
                    let f = Fade { floors: flat, ..f };
                    let copies: Vec<Mesh> = (meshes.iter_mut())
                        .filter_map(|m| {
                            m.fade = match m.blend {
                                5 => Some((f, 1)),
                                1..=4 => Some((f, 0)),
                                _ => None,
                            };
                            (m.blend == 5).then(|| Mesh { blend: 3, fade: Some((f, 2)), ..m.clone() })
                        })
                        .collect();
                    meshes.extend(copies);
                }
                let moving = moving || fading;
                if !moving {
                    meshes = meshes.into_iter().flat_map(|m| Self::t4_solid(m, &st.textures)).collect();
                }
                for mesh in &mut meshes {
                    mesh.brk = brk;
                    // (the arena's own reflecting batches are clipped at the picture's edge, an effect node's triangle dropped
                    // whole (GS dump of Beach: the wash's sky ends on the clip edge, node 303's plane past it): cell x 1)
                    if n.name().is_some_and(|n| n.contains("_world")) {
                        mesh.vertices.iter_mut().filter(|v| v.normal[3] % 16.0 == 6.0).for_each(|v| v.cell[0] = 1.0);
                    }
                    // (an underlay: an opaque one drawn first without depth (8, 7 once its picture is made opaque), a
                    // blended one 50 cm lower, under the floors it fills in for)
                    if under && mesh.blend == 5 {
                        mesh.blend = 8;
                    } else if under && ex["ps2_shadow_only"] != true {
                        mesh.vertices.iter_mut().for_each(|v| v.pos[1] -= 0.5);
                    }
                    // (an effect node's sliding opaque picture (12): over the wall at its depth, as the PS2 draws the nodes
                    // after the arena's world (Mall's screens over their dark walls))
                    // shortcut: only the sliding ones (the others fight the floors laid over them); upgrade: the PS2's
                    // node draw order and ZTEST for every effect node
                    if mesh.blend == 5 && fx.is_object() && mesh.scroll != [0.0; 2] {
                        mesh.blend = 12;
                    }
                    // (an effect node's slide is its own, 0x181170: du, dv a frame in its picture's tiles)
                    if mesh.scroll != [0.0; 2] && fx["flags"].as_u64().is_some_and(|f| f & 0x400 != 0) {
                        mesh.scroll = [fx["du"].as_f64().unwrap_or(0.0) as f32 * mesh.scale[0], fx["dv"].as_f64().unwrap_or(0.0) as f32 * mesh.scale[1]];
                    }
                    if moving {
                        mesh.motion = Some(Motion::Track(chain.clone()));
                    } else if mesh.scroll != [0.0; 2] {
                        // (a still one sliding: moved each frame as it lies)
                        mesh.motion = Some(Motion::Track(vec![]));
                    }
                }
                // (a shadow receiver, not drawn: the PS2 draws only the fighters' shadow on it (Hon-Maru's floor-sized quad,
                // Jungle's grey ribbon); its faces are kept, [`Stage::shadow_sheets`])
                if ex["ps2_shadow_only"] == true {
                    for m in meshes.drain(..) {
                        let at = |i: u32| m.vertices.get(i as usize).map(|v| Vec3::from(v.pos));
                        st.ground.extend(m.indices.as_chunks::<3>().0.iter().filter_map(|t| Some([at(t[0])?, at(t[1])?, at(t[2])?])));
                    }
                }
                // (the masks and the passes reading them in the PS2's batch order (`ps2_order`); an older pack's in the
                // gallery's: an effect node's by its number, the others' masks before them, their passes after)
                let number = n.name().and_then(|s| s.rsplit("node").next()?.parse::<u32>().ok()).unwrap_or(0);
                let (late, meshes): (Vec<Mesh>, Vec<Mesh>) = meshes.into_iter().partition(|m| m.blend >= 10);
                masked.extend(late.into_iter().map(|m| {
                    (
                        if let Some(o) = m.order {
                            o
                        } else if fx.is_object() {
                            100 + number
                        } else if m.blend == 10 {
                            98
                        } else {
                            u32::MAX
                        },
                        m,
                    )
                }));
                if face { &mut glows } else { &mut st.sky }.extend(meshes);
            }
            // (in the PS2's order: the arena's world (last in the file), then its nodes in turn (0x3DE6C0, 0x3D10D0): Jungle's
            // caustics under its stream, not over it (GS dump t4fx23), Arena's light beams over its roof. The stack pops
            // the last first)
            let mut children: Vec<gltf::Node> = n.children().collect();
            children.sort_by_key(|c| !c.name().is_some_and(|n| n.contains("_world")));
            stack.extend(children.into_iter().rev().map(|c| (c, chain.clone(), moving, under)));
        }
        // (the lights' glows, first in the file, over the arena)
        st.sky.append(&mut glows);
        masked.sort_by_key(|(k, _)| *k);
        st.sky.extend(masked.into_iter().map(|(_, m)| m));
        // (OpenKumite draws to 400 m: the still scenery past 150 m (Beach's 1 km sky) drawn in along its line from the
        // arena's middle, the farthest at 380 m)
        let most = st.sky.iter().filter(|m| m.motion.is_none()).flat_map(|m| &m.vertices).map(|v| Vec3::from(v.pos).length()).fold(0.0, f32::max);
        if most > 380.0 {
            for v in st.sky.iter_mut().filter(|m| m.motion.is_none()).flat_map(|m| m.vertices.iter_mut()) {
                let d = Vec3::from(v.pos).length();
                if d > 150.0 {
                    v.pos = (Vec3::from(v.pos) * ((150.0 + (d - 150.0) * 230.0 / (most - 150.0)) / d)).to_array();
                }
            }
        }
        Ok(())
    }
}

/// `gltf::import_slice`, but first the checks its validation lacks (gltf 1.4.1 panics, or asks for all the memory, on
/// such files: found by fuzzing, `fuzz/`, and review): a primitive's attribute naming no accessor, a buffer view
/// outside its buffer, a value out of range, an image not a PNG of the glb's own or too big, a sparse accessor or one
/// without data or outside its view (or strided tighter than its elements), an accessor of a kind its use cannot
/// take (gltf's readers have `unreachable!` there), an animation or skin naming no node, nodes not a tree. Only what
/// the converter writes passes.
fn import_glb(bytes: &[u8]) -> Result<(gltf::Document, Vec<gltf::buffer::Data>, Vec<gltf::image::Data>)> {
    let raw = gltf::Gltf::from_slice_without_validation(bytes)?;
    let json = raw.document.as_json();
    for m in &json.meshes {
        for p in &m.primitives {
            if p.attributes.values().any(|a| a.value() >= json.accessors.len()) {
                bail!("a mesh's attribute names no accessor");
            }
        }
    }
    for v in &json.buffer_views {
        let end = v.byte_offset.map_or(0, |o| o.0 as usize).checked_add(v.byte_length.0 as usize);
        let fits = json.buffers.get(v.buffer.value()).is_some_and(|b| end.is_some_and(|e| e <= b.byte_length.0 as usize));
        if !fits {
            bail!("a buffer view outside its buffer");
        }
    }
    // (a value the parser could not read, kept as `Invalid` and unwrapped by gltf later, does not serialise)
    if serde_json::to_writer(std::io::sink(), json).is_err() {
        bail!("a glb with values out of range");
    }
    // the images: PNGs in the glb's own data (as the converter writes them), of a size worth decoding
    let blob = raw.blob.as_deref().unwrap_or_default();
    let mut pixels = 0u64;
    for i in &json.images {
        let png = i.buffer_view.as_ref().and_then(|v| json.buffer_views.get(v.value())).filter(|v| v.buffer.value() == 0 && json.buffers.first().is_some_and(|b| b.uri.is_none()));
        let png = png.and_then(|v| {
            let at = v.byte_offset.map_or(0, |o| o.0 as usize);
            blob.get(at..at.checked_add(v.byte_length.0 as usize)?)
        });
        let size = png.filter(|_| i.mime_type.as_ref().is_some_and(|m| m.0 == "image/png")).and_then(png_size);
        if !size.is_some_and(|(w, h)| w <= MAX_TEXTURE && h <= MAX_TEXTURE) {
            bail!("an image that is not a PNG of the glb's own, or too big");
        }
        pixels += size.map_or(0, |(w, h)| u64::from(w) * u64::from(h));
    }
    if pixels > MAX_PIXELS {
        bail!("images of more pixels together than a glb has");
    }
    // (a character's clips keep a track per node)
    if json.animations.len().saturating_mul(json.nodes.len()) > MAX_ELEMENTS {
        bail!("more animations times nodes than a glb has");
    }
    // the accessors: plain (no sparse ones), with data, each element whole inside its view
    for a in &json.accessors {
        let (Some(view), true) = (a.buffer_view.as_ref().and_then(|v| json.buffer_views.get(v.value())), a.sparse.is_none()) else {
            bail!("an accessor without its own data");
        };
        let (gltf::json::validation::Checked::Valid(c), gltf::json::validation::Checked::Valid(t)) = (&a.component_type, &a.type_) else {
            bail!("an accessor of no type");
        };
        let element = c.0.size() * t.multiplicity();
        let stride = view.byte_stride.map_or(element, |s| s.0);
        let count = a.count.0 as usize;
        let end = (count.checked_sub(1)).and_then(|n| n.checked_mul(stride)).and_then(|n| n.checked_add(element)).and_then(|n| n.checked_add(a.byte_offset.map_or(0, |o| o.0 as usize)));
        if stride < element || count > MAX_ELEMENTS || !end.is_some_and(|e| e <= view.byte_length.0 as usize) {
            bail!("an accessor outside its view");
        }
    }
    // what reading it takes: a mesh as often as nodes place it, a sampler's output as often as channels use it (a small
    // file using one accessor again and again would otherwise ask for many times its size)
    let count = |i: usize| json.accessors.get(i).map_or(0, |a| a.count.0 as usize);
    let mut uses = vec![0usize; json.meshes.len()];
    for m in json.nodes.iter().filter_map(|n| n.mesh.as_ref()) {
        if let Some(u) = uses.get_mut(m.value()) {
            *u += 1;
        }
    }
    let meshes = json.meshes.iter().zip(&uses).map(|(m, &u)| {
        let size = m.primitives.iter().map(|p| p.attributes.values().map(|a| count(a.value())).sum::<usize>() + p.indices.as_ref().map_or(0, |i| count(i.value()))).sum::<usize>();
        size.saturating_mul(u.max(1))
    });
    let clips = json.animations.iter().flat_map(|a| a.channels.iter().filter_map(|c| a.samplers.get(c.sampler.value()))).map(|s| count(s.output.value()));
    if meshes.chain(clips).fold(0usize, usize::saturating_add) > MAX_READ {
        bail!("more to read than a glb has");
    }
    // each accessor of the kind gltf's readers take for its use (another is an `unreachable!` in them)
    {
        use gltf::json::accessor::{ComponentType as C, Type as T};
        use gltf::json::validation::Checked::Valid;
        let kind = |i: usize| match json.accessors.get(i) {
            Some(gltf::json::Accessor { component_type: Valid(c), type_: Valid(t), .. }) => Some((c.0, *t)),
            _ => None,
        };
        let is = |i: usize, ok: &dyn Fn(C, T) -> bool| kind(i).is_some_and(|(c, t)| ok(c, t));
        let float_or_norm = |c: C| matches!(c, C::F32 | C::U8 | C::U16);
        for p in json.meshes.iter().flat_map(|m| &m.primitives) {
            use gltf::json::mesh::Semantic as S;
            if p.targets.is_some() || !p.indices.as_ref().is_none_or(|i| is(i.value(), &|c, t| matches!(c, C::U8 | C::U16 | C::U32) && t == T::Scalar)) {
                bail!("a primitive's indices of no index type (or morph targets)");
            }
            for (semantic, a) in &p.attributes {
                let ok = match semantic {
                    Valid(S::Positions | S::Normals) => is(a.value(), &|c, t| c == C::F32 && t == T::Vec3),
                    Valid(S::Tangents) => is(a.value(), &|c, t| c == C::F32 && t == T::Vec4),
                    Valid(S::TexCoords(_)) => is(a.value(), &|c, t| float_or_norm(c) && t == T::Vec2),
                    Valid(S::Colors(_)) => is(a.value(), &|c, t| float_or_norm(c) && matches!(t, T::Vec3 | T::Vec4)),
                    Valid(S::Joints(_)) => is(a.value(), &|c, t| matches!(c, C::U8 | C::U16) && t == T::Vec4),
                    Valid(S::Weights(_)) => is(a.value(), &|c, t| float_or_norm(c) && t == T::Vec4),
                    _ => false,
                };
                if !ok {
                    bail!("a primitive's attribute of the wrong kind");
                }
            }
        }
        for an in &json.animations {
            for ch in &an.channels {
                use gltf::json::animation::Property as P;
                let Some(sampler) = an.samplers.get(ch.sampler.value()) else { bail!("an animation channel with no sampler") };
                let output = match ch.target.path {
                    Valid(P::Translation | P::Scale) => is(sampler.output.value(), &|c, t| c == C::F32 && t == T::Vec3),
                    Valid(P::Rotation) => is(sampler.output.value(), &|c, t| c != C::U32 && t == T::Vec4),
                    _ => false,
                };
                if ch.target.node.value() >= json.nodes.len() || !output || !is(sampler.input.value(), &|c, t| c == C::F32 && t == T::Scalar) {
                    bail!("an animation channel of the wrong kind, or of no node");
                }
            }
        }
        for sk in &json.skins {
            let ibm = sk.inverse_bind_matrices.as_ref().is_none_or(|i| is(i.value(), &|c, t| c == C::F32 && t == T::Mat4));
            if !ibm || sk.joints.iter().chain(&sk.skeleton).any(|j| j.value() >= json.nodes.len()) {
                bail!("a skin of the wrong kind, or of no node");
            }
        }
    }
    // the nodes: a tree (one parent at most, no cycle)
    let mut parent = vec![None; json.nodes.len()];
    for (i, n) in json.nodes.iter().enumerate() {
        for c in n.children.iter().flatten() {
            match parent.get_mut(c.value()) {
                Some(p @ None) => *p = Some(i),
                _ => bail!("a node with two parents"),
            }
        }
    }
    for i in 0..parent.len() {
        let (mut at, mut steps) = (i, 0);
        while let Some(p) = parent[at] {
            (at, steps) = (p, steps + 1);
            if steps > parent.len() {
                bail!("the nodes make a cycle");
            }
        }
    }
    Ok(gltf::import_slice(bytes)?)
}

/// A glb's largest texture side (pixels: an arcade stage's sky is one full turn, up to 5120 wide), its images' pixels
/// together (the largest converted ~4M), its largest accessor (elements) and animations times nodes.
const MAX_TEXTURE: u32 = 8192;
const MAX_PIXELS: u64 = 1 << 24;
const MAX_ELEMENTS: usize = 1 << 22;
/// The elements a glb's meshes and clips read at most, all told (the converter's largest: about 2.4 million).
const MAX_READ: usize = 2 * MAX_ELEMENTS;

/// A PNG's width and height (its header's IHDR).
fn png_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.get(..8)? != b"\x89PNG\r\n\x1a\n" || b.get(12..16)? != b"IHDR" {
        return None;
    }
    let be = |o: usize| Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?));
    Some((be(16)?, be(20)?))
}

/// Natively a panic still left in gltf on a bad file is an error; on the web (no unwinding) the checks of
/// [`import_glb`] are what keep it from one.
fn unpanic<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| bail!("a bad glb"))
}

/// The opaque meshes' pictures (blend 5; Tekken 4's `t4` layers too): a copy of full alpha, made once, where the
/// picture has any less.
fn opaque_copies(st: &mut Stage, t4: bool) {
    let mut copies: HashMap<usize, usize> = HashMap::new();
    let mut meshes = std::mem::take(&mut st.sky);
    let sky = meshes.len();
    meshes.append(&mut st.meshes);
    for m in &mut meshes {
        if !(m.blend == 5 || t4 && (matches!(m.blend, 8 | 12) || m.fade.is_some_and(|f| f.1 == 2))) {
            continue;
        }
        m.blend = match m.blend {
            8 => 7,
            b @ (3 | 12 | 21..=23) => b,
            _ => 0,
        };
        if let Some(&k) = copies.get(&m.texture) {
            m.texture = k;
            continue;
        }
        // (a cut-out's half: what is over it shows whole as it is; an animated picture is drawn over in its place)
        let least = if t4 { 255 } else { 128 };
        let still = !st.channels.iter().any(|c| c.image == m.texture);
        let Some(t) = st.textures.get(m.texture).filter(|t| still && t.rgba.as_chunks::<4>().0.iter().any(|p| p[3] < least)) else {
            copies.insert(m.texture, m.texture);
            continue;
        };
        let copy = Image { width: t.width, height: t.height, rgba: t.rgba.as_chunks::<4>().0.iter().flat_map(|&[r, g, b, _]| [r, g, b, 255]).collect() };
        for v in [&mut st.filtered, &mut st.smooth, &mut st.clamped, &mut st.tiled] {
            let f = v.get(m.texture).copied().unwrap_or(false);
            v.push(f);
        }
        st.textures.push(copy);
        copies.insert(m.texture, st.textures.len() - 1);
        m.texture = st.textures.len() - 1;
    }
    st.meshes = meshes.split_off(sky);
    st.sky = meshes;
}

/// A picture most of whose seen texels (alpha over 16) are partly see-through (alpha under 240).
fn translucent(t: &Image) -> bool {
    let seen = t.rgba.as_chunks::<4>().0.iter().filter(|p| p[3] > 16);
    let (all, part) = seen.fold((0usize, 0usize), |(n, k), p| (n + 1, k + usize::from(p[3] < 240)));
    part * 2 > all
}

fn to_image(d: &gltf::image::Data) -> Result<Image> {
    use gltf::image::Format;
    let rgba = match d.format {
        Format::R8G8B8A8 => d.pixels.clone(),
        Format::R8G8B8 => d.pixels.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        f => bail!("unsupported texture format {f:?}"),
    };
    Ok(Image { width: d.width, height: d.height, rgba })
}

#[cfg(test)]
mod tests {
    use super::channel_frame;

    /// Jungle's bank: its triangles of full alpha are solid and come first, the thinning edge stays blended; a cut-out
    /// picture's layer stays whole.
    #[test]
    fn a_blended_layers_full_triangles_are_solid() {
        let v = |a: f32| super::Vertex { color: [1.0, 1.0, 1.0, a], ..Default::default() };
        let picture = |a: u8| super::Image { width: 1, height: 1, rgba: vec![255, 255, 255, a] };
        let m = super::Mesh { blend: 3, vertices: vec![v(1.0), v(1.0), v(1.0), v(0.0)], indices: vec![1, 2, 3, 0, 1, 2], ..Default::default() };
        let split = |m: &super::Mesh, a: u8| super::Stage::t4_solid(m.clone(), &[picture(a)]).into_iter().map(|m| (m.blend, m.indices)).collect::<Vec<_>>();
        assert_eq!(split(&m, 255), [(5, vec![0, 1, 2]), (3, vec![1, 2, 3])]);
        assert_eq!(split(&m, 0), [(3, m.indices.clone())]);
        assert_eq!(split(&super::Mesh { blend: 1, ..m.clone() }, 255), [(1, m.indices.clone())]);
    }

    /// 0x1816EC: a rail 6 m wide across the view, 5 m out, is hidden by a fighter beyond it, not by one on the eye's
    /// side; a post 0.4 m wide fades by how far in from its ends the fighter is (1 - the farther / 500 mm).
    #[test]
    fn a_node_before_a_fighter_ghosts() {
        use glam::{Mat4, Vec3};
        let rail = super::Fade { flags: 0x20, axis: Vec3::Z, origin: Vec3::new(0.0, 1.0, 5.0), side: Vec3::X, half: 3.0, ..Default::default() };
        let (eye, forward) = (Vec3::new(0.0, 1.0, 0.0), Vec3::Z);
        // (screen x = x / z, w the depth)
        let vp = Mat4::from_cols(glam::Vec4::X, glam::Vec4::Y, glam::Vec4::W, -glam::Vec4::Y);
        let at = |p: Vec3| rail.at(eye, forward, vp, &[p]).0;
        assert_eq!(at(Vec3::new(0.0, 1.0, 10.0)), 0.0);
        assert_eq!(at(Vec3::new(0.0, 1.0, 3.0)), 1.0);
        // (a post 0.4 m wide there spans 0.8 m at the fighter's 10 m: 0.4 m of the 0.5 m ramp in from either end)
        let post = super::Fade { half: 0.2, ..rail };
        let k = post.at(eye, forward, vp, &[Vec3::new(0.0, 1.0, 10.0)]).0;
        assert!((0.15..0.25).contains(&k), "{k}");
    }

    /// 0x181C04: a crate 3 m out, gone 2 m out, the fighters 4 m out: half shown; 1 m out gone; past them whole. With
    /// 0x10 alone only while a fighter stands within its radius on screen.
    #[test]
    fn a_node_before_the_fighters_fades_by_its_depth() {
        use glam::{Mat4, Vec3};
        let (eye, forward) = (Vec3::ZERO, Vec3::Z);
        let vp = Mat4::from_cols(glam::Vec4::X, glam::Vec4::Y, glam::Vec4::W, -glam::Vec4::Y);
        let hips = [Vec3::new(0.0, 0.0, 4.0)];
        let at = |flags, z: f32, x: f32| super::Fade { flags, origin: Vec3::new(x, 0.0, z), gone: 2.0, gain: 1.0, radius: 0.5, ..Default::default() }.at(eye, forward, vp, &hips).0;
        assert_eq!((at(0x08, 3.0, 2.0), at(0x08, 1.0, 2.0), at(0x08, 5.0, 2.0)), (0.5, 0.0, 1.0));
        assert_eq!((at(0x10, 3.0, 0.2), at(0x10, 3.0, 2.0)), (0.5, 1.0));
    }

    /// A floor quad and a pillar's two faces in one mesh: the pillar moved into a mesh of its own, the floor left.
    #[test]
    fn a_world_meshs_pillar_is_its_own_piece() {
        let v = |x: f32, y: f32, z: f32| super::Vertex { pos: [x, y, z], ..Default::default() };
        let vertices = vec![v(-5.0, 0.0, -5.0), v(5.0, 0.0, -5.0), v(5.0, 0.0, 5.0), v(0.0, 0.0, 0.0), v(0.5, 0.0, 0.0), v(0.5, 3.0, 0.0), v(0.0, 3.0, 0.0)];
        let mut sky = vec![super::Mesh { vertices, indices: vec![0, 1, 2, 3, 4, 5, 3, 5, 6], ..Default::default() }];
        assert_eq!(super::split_pieces(&mut sky), 1);
        assert_eq!(sky.len(), 2);
        assert_eq!(sky[0].indices, [0, 1, 2]);
        assert_eq!((sky[1].vertices.len(), sky[1].indices.len()), (4, 6));
    }

    #[test]
    fn a_texture_channel_loops_from_its_start() {
        // 4 pictures at 0.75 a frame from picture 2: 2, 2, 3, then from 0 (the fraction dropped): 0, 0, 1, 2, 3, 3
        let shown: Vec<usize> = (0..9).map(|t| channel_frame(4, 0xC0, 2, t)).collect();
        assert_eq!(shown, [2, 2, 3, 0, 0, 1, 2, 3, 3]);
        assert_eq!((0..5).map(|t| channel_frame(2, 0x100, 0, t)).collect::<Vec<_>>(), [0, 1, 0, 1, 0]);
    }

    /// Each Tekken 4 arena but Laboratory has its shadow sheets, one side of each, over most of its floor and at most
    /// 5 cm above it (Mall's lay 47 cm under it), and they are no ground (OK_T4_ROOT, as below).
    #[test]
    fn shadow_sheets_lie_on_the_floor() {
        let Some(dir) = std::env::var_os("OK_T4_ROOT").map(|r| std::path::PathBuf::from(r).join("packs/t4/assets/t4")).filter(|d| d.is_dir()) else {
            return eprintln!("skipping: no OK_T4_ROOT");
        };
        for k in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 16] {
            let file = dir.join(format!("stage_{k:02}.glb"));
            if !file.is_file() {
                continue;
            }
            let st = super::Stage::load(&file).unwrap();
            assert_eq!(st.shadow_sheets.is_empty(), k == 6, "arena {k}");
            assert!(st.shadow_sheets.iter().all(|[a, b, c]| (*b - *a).cross(*c - *a).y > 0.0), "arena {k}: a sheet's back");
            assert!(!st.shadow_sheets.iter().any(|t| st.ground.contains(t)), "arena {k}: a sheet as ground");
            let over = (0..1600).filter_map(|i| {
                let (x, z) = ((i % 40) as f32 - 19.8, (i / 40) as f32 - 19.7);
                let g = super::ground_at(&st.ground, x, z, super::ground_at(&st.floor, x, z, 3.0)? + 0.3)?;
                Some((-0.001..0.05).contains(&(super::ground_at(&st.shadow_sheets, x, z, g + 0.3)? - g)))
            });
            let (on, all) = over.fold((0, 0), |(on, all), o| (on + u32::from(o), all + 1));
            assert!(k == 6 || on * 2 > all, "arena {k}: {on} of {all} places");
        }
    }

    /// Hon-Maru's four flame materials play their 32 pictures at 30 a second (OK_T4_ROOT: a game folder with the
    /// Tekken 4 pack; skipped without it).
    #[test]
    fn hon_marus_flames_are_flipbooks() {
        let Some(file) = std::env::var_os("OK_T4_ROOT").map(|r| std::path::PathBuf::from(r).join("packs/t4/assets/t4/stage_16.glb")).filter(|f| f.is_file()) else {
            return eprintln!("skipping: no OK_T4_ROOT");
        };
        let st = super::Stage::load(&file).unwrap();
        let flames: Vec<_> = st.sky.iter().filter_map(|m| m.frames).collect();
        assert!(flames.len() >= 4 && flames.iter().all(|&f| f == (32, 2)), "{flames:?}");
    }

    /// Arena's front-row crowd and the cage's flicker play the pictures the PS2 streams into them, one each two frames:
    /// 100 crowd and 129 flicker pictures (converter `arena::STREAMS`), each picture a texture of its own.
    #[test]
    fn arenas_crowd_and_flicker_are_flipbooks() {
        let Some(file) = std::env::var_os("OK_T4_ROOT").map(|r| std::path::PathBuf::from(r).join("packs/t4/assets/t4/stage_09.glb")).filter(|f| f.is_file()) else {
            return eprintln!("skipping: no OK_T4_ROOT");
        };
        let st = super::Stage::load(&file).unwrap();
        let books: Vec<_> = st.sky.iter().filter_map(|m| Some((m.texture, m.frames?))).collect();
        assert!(books.iter().any(|b| b.1 == (100, 2)) && books.iter().any(|b| b.1 == (129, 2)), "{books:?}");
        let crowd: Vec<usize> = books.iter().filter(|b| b.1 == (100, 2)).map(|b| b.0).collect();
        let first = &st.textures[crowd[0]];
        assert!(crowd.iter().any(|&t| t != crowd[0]) && st.textures[crowd[0] + 15].rgba != first.rgba, "the pictures differ");
    }

    /// Hon-Maru's outer boards (node 185, 570 mm over the fight floor) seen from the fight camera standing over them
    /// (PCSX2 RAM 0x1CCC040 with the fighters at the fence, t4eng21/ps/face.py) fade out by the view's angle, so the
    /// fighter beyond their edge stands on the floor in full view; another game's camera keeps them (`Fade::floors`).
    #[test]
    fn hon_marus_outer_boards_fade_by_the_angle() {
        use glam::{Mat4, Vec3};
        let Some(file) = std::env::var_os("OK_T4_ROOT").map(|r| std::path::PathBuf::from(r).join("packs/t4/assets/t4/stage_16.glb")).filter(|f| f.is_file()) else {
            return eprintln!("skipping: no OK_T4_ROOT");
        };
        let st = super::Stage::load(&file).unwrap();
        // (the arena's place of PS2 world mm: t4_place)
        let at = |x: f32, y: f32, z: f32| Vec3::new(z + 7488.4, y - 4139.2, 34678.7 - x) / 1000.0;
        let (eye, look) = (at(32658.0, 5137.0, -15025.0), at(29795.0, 5175.0, -11511.0));
        let boards = st.sky.iter().filter_map(|m| m.fade).map(|f| f.0).find(|f| f.floors && f.origin.distance(at(28556.4, 4710.9, -15493.7)) < 0.01).expect("node 185's fade");
        let shown = |f: super::Fade| f.at(eye, (look - eye).normalize(), Mat4::IDENTITY, &[]).0;
        assert_eq!((shown(super::Fade { floors: false, ..boards }), shown(boards)), (0.0, 1.0));
    }

    /// Underground's stacked crates (node 45, flags 0x88) fade out 2 m before the eye, 0x181C04: Tekken Tag's camera
    /// of Paul vs Law at frame 800, 0.8 m behind them, saw the upper one as a dark box over a quarter of the screen.
    #[test]
    fn undergrounds_crates_before_the_eye_are_gone() {
        use glam::Vec3;
        let Some(file) = std::env::var_os("OK_T4_ROOT").map(|r| std::path::PathBuf::from(r).join("packs/t4/assets/t4/stage_08.glb")).filter(|f| f.is_file()) else {
            return eprintln!("skipping: no OK_T4_ROOT");
        };
        let st = super::Stage::load(&file).unwrap();
        let (eye, hips) = (Vec3::new(5.117, 1.043, -0.160), [Vec3::new(1.172, 1.0, -1.414), Vec3::new(2.037, 1.0, -2.736)]);
        let target = (hips[0] + hips[1]) / 2.0;
        let vp = glam::camera::rh::proj::directx::perspective(0.7, 4.0 / 3.0, 0.05, 400.0) * glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y);
        let crate_at = Vec3::new(4.04, 1.76, -1.06);
        let solid: Vec<_> = (st.sky.iter()).filter(|m| m.blend != 3 && m.indices.iter().filter_map(|&i| m.vertices.get(i as usize)).any(|v| Vec3::from(v.pos).distance(crate_at) < 0.7)).collect();
        assert!(!solid.is_empty());
        for m in solid {
            // (the way it looks as the app gives it: not of length 1)
            let k = m.fade.map(|(f, _)| f.at(eye, (target - eye) * 50.0, vp, &hips).0);
            assert_eq!(k, Some(0.0), "a solid mesh of the crate before the eye");
        }
    }
}

#[test]
fn a_later_pass_is_blended_over_its_reflection() {
    let at = |x: f32, y: f32, z: f32| SkinVertex { pos: [x, y, z], uv: [x / 100., y / 100.], normal: [0., 0., 1.], ..Default::default() };
    let corners = [(0., 0.), (100., 0.), (0., 100.)];
    let mut vertices: Vec<_> = corners.iter().map(|c| at(c.0, c.1, 0.)).chain(corners.iter().map(|c| at(c.0, c.1, 0.4))).chain(corners.iter().map(|c| at(c.0, c.1, 9.))).collect();
    let mut indices: Vec<u32> = (0..9).collect();
    let over = overlays(&mut vertices, &mut indices, &[[0, 0, 0, 3], [0, 0, 3, 6]], [64., 64.]);
    assert_eq!((over, indices), (vec![3, 4, 5], vec![0, 1, 2, 6, 7, 8]));
    // the ball's middle faces the front; the pass over it and the part apart keep their own coordinates
    assert!(vertices[..3].iter().all(|v| v.uv == [0.5; 2]) && vertices[4].uv == [1., 0.] && vertices[7].uv == [1., 0.]);
}
