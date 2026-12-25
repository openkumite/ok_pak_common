//! Virtua Fighter 4's models as ok_vf4_converter writes them (vf4conv's `gltf::model_to_glb`): a fighter's skin (its
//! joints in the rig's order) with its meshes, the rigid objects and hand shapes under their joints; a stage's
//! meshes placed in the world. Each material is a part of its own (its texture, colour and blending), so the
//! renderer draws a part with its own texture.

use crate::{import_glb, to_image, unpanic, Image, SkinVertex};
use anyhow::Result;
use glam::{Mat4, Quat, Vec3};
use std::sync::Arc;

/// How a part is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    Opaque,
    /// texels of alpha under a half not drawn (the material's MASK)
    Cut,
    Blend,
    /// added (the stages' `_add` lights, reflections)
    Add,
}

/// One material's triangles.
#[derive(Clone, Debug)]
pub struct Part {
    /// Original material index in the converted model (texture animation binding).
    pub material: Option<u32>,
    /// Source mesh name, including facial expression variants.
    pub name: String,
    /// shared by the parts that wear it: an effect's thousands of small ones have a few pictures
    pub texture: Option<Arc<Image>>,
    /// the texture repeats (else clamped)
    pub tiled: bool,
    pub tiled_v: bool,
    pub color: [f32; 4],
    /// the material's ambient over its diffuse (vf4conv's material `extras.ambient`; 1 without): the global ambient
    /// lights by the first, the lights by the second (GL's two terms, the diffuse being in `color`)
    pub ambient: f32,
    /// Material +4 flags retained before the PS2 replaces them with TEX0.
    pub mapping_flags: u32,
    /// Original material specular RGB, independent of diffuse tint.
    pub specular: [f32; 3],
    /// Original mesh carries normals; absent normals must stay unlit.
    pub has_normals: bool,
    /// COLOR_0 selects VF4's normal-light path instead of material lighting.
    pub has_colors: bool,
    pub blend: Blend,
    pub vertices: Vec<SkinVertex>,
    /// per vertex: its colour (COLOR_0; white without)
    pub colors: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    /// the hand shape group it belongs to (`hand_l_3`...; vf4conv's `gltf::hand_group`), shown one at a time
    pub group: Option<String>,
    /// a stage object's display group (vf4conv's node `extras.group`: the EMB1 object header's +0x50), drawn or not
    /// by the stage (kumite_game::virtua_fighter::vf4::stage_groups)
    pub display: Option<u32>,
    /// its object's display flags (vf4conv's node `extras.flags`: the EMB1 object header's +0x44; 0x8 mirror-mapped)
    pub display_flags: u32,
}

/// A model: its skin's joints and inverse binds (none for a stage) and its parts.
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub joints: Vec<String>,
    pub inverse_bind: Vec<Mat4>,
    pub parts: Vec<Part>,
}

impl Model {
    /// From a glb's bytes (any bytes: a bad file is an error, never a panic).
    pub fn from_glb(bytes: &[u8]) -> Result<Self> {
        unpanic(|| parse(bytes))
    }
}

fn parse(bytes: &[u8]) -> Result<Model> {
    let (doc, buffers, images) = import_glb(bytes)?;
    let get = |b: gltf::Buffer| Some(&buffers.get(b.index())?.0[..]);
    let nodes: Vec<gltf::Node> = doc.nodes().collect();
    let mut parent = vec![None; nodes.len()];
    for n in &nodes {
        for c in n.children() {
            if let Some(p) = parent.get_mut(c.index()) {
                *p = Some(n.index());
            }
        }
    }
    let local = |n: &gltf::Node| {
        let (t, r, s) = n.transform().decomposed();
        Mat4::from_scale_rotation_translation(Vec3::from(s), Quat::from_array(r), Vec3::from(t))
    };
    let skin = doc.skins().next();
    let joint_nodes: Vec<usize> = skin.iter().flat_map(|s| s.joints().map(|j| j.index())).collect();
    let inverse_bind: Vec<Mat4> = match &skin {
        Some(s) => s.reader(get).read_inverse_bind_matrices().map(|m| m.map(|m| Mat4::from_cols_array_2d(&m)).collect()).unwrap_or_default(),
        None => Vec::new(),
    };
    let joints = joint_nodes.iter().filter_map(|&j| nodes.get(j).map(|n| n.name().unwrap_or_default().to_string())).collect();
    let images: Vec<Option<Arc<Image>>> = images.iter().map(|d| to_image(d).ok().map(Arc::new)).collect();
    let mut parts: Vec<Part> = Vec::new();
    for node in &nodes {
        let Some(mesh) = node.mesh() else { continue };
        // where it hangs: a joint above it (rigid, in that joint's bind space), a hand group on the way
        let (mut at, mut chain, mut group, mut joint) = (parent.get(node.index()).copied().flatten(), local(node), None, None);
        while let Some(p) = at {
            if let Some(j) = joint_nodes.iter().position(|&n| n == p) {
                joint = Some(j);
                break;
            }
            let n = nodes.get(p);
            match n.and_then(|n| n.name()).filter(|name| name.starts_with("hand_")) {
                // (the group node's scale only says which shape shows)
                Some(name) => group = Some(name.to_string()),
                None => chain = n.map_or(Mat4::IDENTITY, local) * chain,
            }
            at = parent.get(p).copied().flatten();
        }
        let skinned = node.skin().is_some();
        let extras = node.extras().as_ref().and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok()).unwrap_or_default();
        let display = extras["group"].as_u64().and_then(|g| u32::try_from(g).ok());
        let display_flags = extras["flags"].as_u64().and_then(|g| u32::try_from(g).ok()).unwrap_or(0);
        let place = match joint {
            Some(j) if !skinned => inverse_bind.get(j).map_or(Mat4::IDENTITY, |m| m.inverse()) * chain,
            _ if skinned => Mat4::IDENTITY,
            _ => chain,
        };
        for prim in mesh.primitives() {
            let r = prim.reader(get);
            let Some(pos) = r.read_positions() else { continue };
            let pos: Vec<[f32; 3]> = pos.map(|p| place.transform_point3(Vec3::from(p)).to_array()).collect();
            let uv: Vec<[f32; 2]> = r.read_tex_coords(0).map(|t| t.into_f32().collect()).unwrap_or_default();
            let nm: Vec<[f32; 3]> = r.read_normals().map(|n| n.map(|n| place.transform_vector3(Vec3::from(n)).normalize_or_zero().to_array()).collect()).unwrap_or_default();
            let jo: Vec<[u16; 4]> = r.read_joints(0).map(|j| j.into_u16().collect()).unwrap_or_default();
            let we: Vec<[f32; 4]> = r.read_weights(0).map(|w| w.into_f32().collect()).unwrap_or_default();
            let co: Vec<[f32; 4]> = r.read_colors(0).map(|c| c.into_rgba_f32().collect()).unwrap_or_default();
            let rigid = joint.unwrap_or(0) as u16;
            let vertices = (0..pos.len())
                .map(|i| {
                    let (joints, weights) = match (skinned, jo.get(i), we.get(i)) {
                        (true, Some(j), Some(w)) if j.iter().all(|&j| (j as usize) < joint_nodes.len()) => (*j, *w),
                        _ => ([rigid, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
                    };
                    SkinVertex { pos: pos[i], uv: uv.get(i).copied().unwrap_or_default(), joints, weights, normal: nm.get(i).copied().unwrap_or_default(), look: [0.0; 4] }
                })
                .collect::<Vec<_>>();
            let Some(indices) = r.read_indices().map(|i| i.into_u32().collect::<Vec<_>>()) else { continue };
            if indices.iter().any(|&i| i as usize >= vertices.len()) {
                anyhow::bail!("an index past the vertices");
            }
            let m = prim.material();
            let pbr = m.pbr_metallic_roughness();
            let tex = pbr.base_color_texture().map(|t| t.texture());
            let texture = tex.as_ref().and_then(|t| images.get(t.source().index()).cloned().flatten());
            let tiled = tex.as_ref().is_none_or(|t| t.sampler().wrap_s() == gltf::texture::WrappingMode::Repeat);
            let tiled_v = tex.as_ref().is_none_or(|t| t.sampler().wrap_t() == gltf::texture::WrappingMode::Repeat);
            let blend = match (m.alpha_mode(), m.name().is_some_and(|n| n.ends_with("_add"))) {
                (_, true) => Blend::Add,
                (gltf::material::AlphaMode::Blend, _) => Blend::Blend,
                (gltf::material::AlphaMode::Mask, _) => Blend::Cut,
                _ => Blend::Opaque,
            };
            let color_scale = extras["color_scale"].as_f64().filter(|v| v.is_finite() && *v > 0.0 && *v <= 2.0).unwrap_or(1.0) as f32;
            let colors = (0..vertices.len())
                .map(|i| {
                    let mut c = co.get(i).copied().unwrap_or([1.0; 4]);
                    if !co.is_empty() {
                        c[..3].iter_mut().for_each(|v| *v *= color_scale);
                    }
                    c
                })
                .collect();
            let material_extras = m.extras().as_ref().and_then(|x| serde_json::from_str::<serde_json::Value>(x.get()).ok()).unwrap_or_default();
            let ambient = material_extras["ambient"].as_f64().unwrap_or(1.0) as f32;
            let mapping_flags = material_extras["mapping_flags"].as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
            let material = m.name().and_then(|s| s.strip_prefix("tex_")).and_then(|s| s.split('_').next()).and_then(|s| s.parse().ok());
            parts.push(Part {
                name: node.name().unwrap_or_default().to_string(),
                material,
                texture,
                tiled,
                tiled_v,
                color: pbr.base_color_factor(),
                ambient,
                mapping_flags,
                specular: std::array::from_fn(|i| material_extras["specular"][i].as_f64().filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 1.0) as f32),
                has_normals: r.read_normals().is_some(),
                has_colors: r.read_colors(0).is_some(),
                blend,
                vertices,
                colors,
                indices,
                group: group.clone(),
                display,
                display_flags,
            });
        }
    }
    Ok(Model { joints, inverse_bind, parts })
}
