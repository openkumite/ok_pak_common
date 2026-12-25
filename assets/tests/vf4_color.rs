//! PS2 RGB uses 128 as neutral; glTF COLOR_0 must remain within [0,1].
#![allow(clippy::unwrap_used)]
use ok_pak_assets::vf4::Model;
use serde_json::json;

fn triangle(scale: Option<f32>, mapping: Option<u32>) -> Vec<u8> {
    let (j, bin) = parts_of_triangle(scale, mapping);
    glb(&j, bin)
}

fn parts_of_triangle(scale: Option<f32>, mapping: Option<u32>) -> (serde_json::Value, Vec<u8>) {
    let mut bin = Vec::new();
    for x in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
        bin.extend(x.to_le_bytes());
    }
    for _ in 0..3 {
        for x in [1.0f32, 128.0 / 255.0, 0.0, 0.5] {
            bin.extend(x.to_le_bytes());
        }
    }
    for i in [0u16, 1, 2] {
        bin.extend(i.to_le_bytes());
    }
    let mut node = json!({"mesh":0,"extras":{"group":3,"flags":0}});
    if let Some(scale) = scale {
        node["extras"]["color_scale"] = json!(scale);
    }
    let mut j = json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[node],
        "buffers":[{"byteLength":bin.len()}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":48},{"buffer":0,"byteOffset":84,"byteLength":6}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},
        {"bufferView":1,"componentType":5126,"count":3,"type":"VEC4"},{"bufferView":2,"componentType":5123,"count":3,"type":"SCALAR"}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"COLOR_0":1},"indices":2}]}]});
    if let Some(mapping) = mapping {
        j["materials"] = json!([{"extras":{"mapping_flags":mapping,"ambient":0.25}}]);
        j["meshes"][0]["primitives"][0]["material"] = json!(0);
    }
    (j, bin)
}

fn glb(j: &serde_json::Value, mut bin: Vec<u8>) -> Vec<u8> {
    let mut text = serde_json::to_vec(j).unwrap();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let mut out = Vec::new();
    for w in [0x46546c67u32, 2, (28 + text.len() + bin.len()) as u32, text.len() as u32, 0x4e4f534a] {
        out.extend(w.to_le_bytes());
    }
    out.extend(text);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(0x004e4942u32.to_le_bytes());
    out.extend(bin);
    out
}

#[test]
fn restores_overbright_rgb_without_changing_alpha_or_legacy_packs() {
    for (scale, expected) in [(Some(255.0 / 128.0), [255.0 / 128.0, 1.0, 0.0, 0.5]), (None, [1.0, 128.0 / 255.0, 0.0, 0.5])] {
        let model = Model::from_glb(&triangle(scale, None)).unwrap();
        let part = &model.parts[0];
        assert_eq!(part.display, Some(3));
        assert!(!part.has_normals);
        assert!(part.has_colors);
        for color in &part.colors {
            for (a, b) in color.iter().zip(expected) {
                assert!((a - b).abs() < 1e-6);
            }
        }
    }
}

#[test]
fn generated_mapping_is_material_state_and_defaults_off() {
    for flags in [None, Some(4), Some(8)] {
        let model = Model::from_glb(&triangle(None, flags)).unwrap();
        assert_eq!(model.parts[0].mapping_flags, flags.unwrap_or(0));
        assert_eq!(model.parts[0].display_flags, 0);
        assert_eq!(model.parts[0].ambient, if flags.is_some() { 0.25 } else { 1.0 });
    }
}

#[test]
fn parts_of_one_picture_share_it() {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 2, 2);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header().unwrap().write_image_data(&[7; 16]).unwrap();
    let (mut j, mut bin) = parts_of_triangle(None, Some(0));
    bin.resize(bin.len().next_multiple_of(4), 0);
    j["bufferViews"].as_array_mut().unwrap().push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":png.len()}));
    bin.extend(png);
    j["buffers"][0]["byteLength"] = json!(bin.len());
    j["images"] = json!([{"bufferView":3,"mimeType":"image/png"}]);
    j["textures"] = json!([{"source":0}]);
    j["materials"][0]["pbrMetallicRoughness"] = json!({"baseColorTexture":{"index":0}});
    let primitive = j["meshes"][0]["primitives"][0].clone();
    j["meshes"][0]["primitives"].as_array_mut().unwrap().push(primitive);
    let model = Model::from_glb(&glb(&j, bin)).unwrap();
    let [a, b] = [0, 1].map(|i| model.parts[i].texture.as_ref().unwrap());
    assert_eq!(a.rgba, [7; 16]);
    assert!(std::sync::Arc::ptr_eq(a, b));
}
