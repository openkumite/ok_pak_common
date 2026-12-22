//! Each original infinite-light slot must contribute to a VF4 fighter.
#![allow(clippy::unwrap_used)]
use glam::{Mat4, Vec3};
use kumite_render::{Camera, Renderer, SkinVertex, StageLight};

// Each test owns a GPU device. Keep their lifetimes separate so software adapters
// are not compiling and tearing down nine renderer pipelines concurrently.
static GPU_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn vf4_fighters_receive_all_three_infinite_lights() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut r) = Renderer::headless(64, 64).map_err(|e| eprintln!("no GPU: {e:#}")) else { return };
    let vertices = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|[x, y]| SkinVertex {
        pos: [x, y, -2.0],
        uv: [0.0; 2],
        normal: [0.0, 0.0, 1.0],
        joints: [0; 4],
        weights: [1.0, 0.0, 0.0, 0.0],
        look: [0.0, 5.0, 1.0, 128.0 / 255.0],
    });
    let fighter = r.skinned(&vertices, &[0, 1, 2, 0, 2, 3], 6, [6, 6], r.texture(1, 1, &[255; 4]));
    r.update_bones(&fighter, &[Mat4::IDENTITY]);
    let mut camera = Camera::new(Vec3::ZERO, -Vec3::Z, 45f32.to_radians());
    camera.gamma = true;
    camera.light = Some(StageLight {
        ambient: Vec3::ZERO,
        key: Vec3::new(0.2, 0.0, 0.0),
        toward: Vec3::Z,
        material: Vec3::ONE,
        fill: Vec3::ZERO,
        pulse: None,
        more: Some([(Vec3::new(0.0, 0.3, 0.0), Vec3::Z), (Vec3::new(0.0, 0.0, 0.4), Vec3::Z)]),
    });
    r.render_with(&camera, &[], &[], &[&fighter], None, &[], None).unwrap();
    let image = r.capture().unwrap();
    let pixel = &image.rgba[(32 * 64 + 32) * 4..][..3];
    for (&actual, expected) in pixel.iter().zip([51, 77, 102]) {
        assert!((i32::from(actual) - expected).abs() <= 2, "RGB {pixel:?}");
    }
}

/// Generated mapping must follow the animated world normal, while ordinary
/// materials retain their authored UVs. Test both on the actual GPU pipeline.
#[test]
fn vf4_hemisphere_mapping_follows_skinned_normals() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut r) = Renderer::headless(64, 64).map_err(|e| eprintln!("no GPU: {e:#}")) else { return };
    let mut camera = Camera::new(Vec3::ZERO, -Vec3::Z, 45f32.to_radians());
    camera.gamma = true;
    camera.light = Some(StageLight { ambient: Vec3::ONE, key: Vec3::ZERO, toward: Vec3::Z, material: Vec3::ONE, fill: Vec3::ZERO, pulse: None, more: Some([(Vec3::ZERO, Vec3::Z); 2]) });
    for (mode, turn, expected) in [(6.0, false, [255, 0, 0]), (6.0, true, [255, 255, 0]), (5.0, false, [0, 255, 0]), (5.0, true, [0, 255, 0])] {
        let vertices = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|[x, y]| SkinVertex {
            pos: [x, y, 0.0],
            uv: [0.75, 0.25],
            normal: Vec3::new(-1.0, 0.0, -1.0).normalize().to_array(),
            joints: [0; 4],
            weights: [1.0, 0.0, 0.0, 0.0],
            look: [0.0, mode, 1.0, 128.0 / 255.0],
        });
        let tex = r.texture(2, 2, &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255]);
        let fighter = r.skinned(&vertices, &[0, 1, 2, 0, 2, 3], 6, [6, 6], tex);
        let transform = Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)) * Mat4::from_rotation_y(if turn { std::f32::consts::PI } else { 0.0 }) * Mat4::from_scale(Vec3::splat(2.0));
        r.update_bones(&fighter, &[transform]);
        r.render_with(&camera, &[], &[], &[&fighter], None, &[], None).unwrap();
        let image = r.capture().unwrap();
        let pixel = &image.rgba[(32 * 64 + 32) * 4..][..3];
        for (&actual, expected) in pixel.iter().zip(expected) {
            assert!((i32::from(actual) - expected).abs() <= 2, "mode {mode}, turn {turn}: RGB {pixel:?}");
        }
    }
}

#[test]
fn vf4_dynamic_lights_are_per_model_and_can_be_cleared() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let mut r = Renderer::headless(64, 64).expect("GPU required for dynamic lighting regression");
    let vertices = [[-0.35, -0.4], [0.35, -0.4], [0.35, 0.4], [-0.35, 0.4]].map(|[x, y]| SkinVertex {
        pos: [x, y, 0.0],
        uv: [0.0; 2],
        normal: [0.0, 0.0, 1.0],
        joints: [0; 4],
        weights: [1.0, 0.0, 0.0, 0.0],
        look: [0.0, 5.0, 1.0, 0.0],
    });
    let models = [-0.45, 0.45].map(|x| {
        let model = r.skinned(&vertices, &[0, 1, 2, 0, 2, 3], 6, [6, 6], r.texture(1, 1, &[255; 4]));
        r.update_bones(&model, &[Mat4::from_translation(Vec3::new(x, 0.0, -2.0))]);
        model
    });
    let base = StageLight { ambient: Vec3::splat(0.25), key: Vec3::ZERO, toward: Vec3::Z, material: Vec3::ONE, fill: Vec3::ZERO, pulse: None, more: Some([(Vec3::ZERO, Vec3::Z); 2]) };
    let mut camera = Camera::new(Vec3::ZERO, -Vec3::Z, 45f32.to_radians());
    camera.gamma = true;
    camera.light = Some(base);
    for (i, model) in models.iter().enumerate() {
        r.set_model_light(model, Some(StageLight { ambient: Vec3::ZERO, key: if i == 0 { Vec3::X } else { Vec3::Z }, ..base }));
    }
    for clear in [false, true] {
        if clear {
            r.set_model_light(&models[0], None);
        }
        r.render_with(&camera, &[], &[], &[&models[0], &models[1]], None, &[], None).unwrap();
        let image = r.capture().unwrap();
        for (x, expected) in [(15, if clear { [64, 64, 64] } else { [255, 0, 0] }), (49, [0, 0, 255])] {
            let pixel = &image.rgba[(32 * 64 + x) * 4..][..3];
            for (&value, expected) in pixel.iter().zip(expected) {
                assert!(i32::from(value).abs_diff(expected) <= 1, "clear {clear}, x {x}: {pixel:?}");
            }
        }
    }
}

#[test]
fn vf4_search_light_moves_its_fighters_shadow() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    use kumite_render::{Shadow, StaticVertex};
    let mut r = Renderer::headless(128, 128).expect("GPU required for dynamic shadow regression");
    let floor = [[-3.0, -3.0], [3.0, -3.0], [3.0, 3.0], [-3.0, 3.0]].map(|[x, z]| StaticVertex { pos: [x, 0.0, z], uv: [0.0; 2], color: [1.0; 4], cell: [0.0; 4], normal: [0.0; 4] });
    let floor = r.static_mesh(&floor, &[0, 1, 2, 0, 2, 3], r.texture(1, 1, &[255; 4]));
    let vertices = [[-0.2, -0.2], [0.2, -0.2], [0.2, 0.2], [-0.2, 0.2]].map(|[x, z]| SkinVertex {
        pos: [x, 1.0, z],
        uv: [0.0; 2],
        normal: [0.0, 1.0, 0.0],
        joints: [0; 4],
        weights: [1.0, 0.0, 0.0, 0.0],
        look: [0.0, 5.0, 1.0, 0.0],
    });
    let mut model = r.skinned(&vertices, &[0, 1, 2, 0, 2, 3], 6, [6, 6], r.texture(1, 1, &[255; 4]));
    r.set_shadow(&mut model, &vertices, &[0, 1, 2, 0, 2, 3]);
    r.update_bones(&model, &[Mat4::IDENTITY]);
    let mut cam = Camera::new(Vec3::new(0.0, 4.0, 4.0), Vec3::ZERO, 0.8);
    cam.shadow = Some(Shadow { toward: Vec3::Y, floor: 0.0, colour: Vec3::ZERO, alpha: Some(0.6), around: None });
    let view = cam.projection(1.0) * cam.view();
    let pixel = |x: f32| {
        let p = view * Vec3::new(x, 0.0, 0.0).extend(1.0);
        let x = ((p.x / p.w + 1.0) * 64.0) as usize;
        let y = ((1.0 - p.y / p.w) * 64.0) as usize;
        (y * 128 + x) * 4
    };
    for sign in [-1.0, 1.0] {
        r.set_model_shadow(&model, Some(Vec3::new(sign, 1.0, 0.0)));
        r.render_with(&cam, &[], &[&floor], &[&model], None, &[], None).unwrap();
        let image = r.capture().unwrap();
        let shaded = image.rgba[pixel(-sign)];
        let lit = image.rgba[pixel(sign)];
        assert!(i32::from(lit) - i32::from(shaded) > 30, "source {sign}: lit {lit}, shadow {shaded}");
    }
    r.set_model_shadow(&model, None);
    r.render_with(&cam, &[], &[&floor], &[&model], None, &[], None).unwrap();
    let image = r.capture().unwrap();
    assert!(image.rgba[pixel(-1.0)].abs_diff(image.rgba[pixel(1.0)]) <= 1);
}

#[test]
fn planar_reflection_is_masked_and_follows_pose() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    use kumite_render::StaticVertex;
    let mut r = Renderer::headless(128, 128).unwrap();
    let mut cam = Camera::new(Vec3::new(0.0, 2.0, 5.0), Vec3::ZERO, 60f32.to_radians());
    cam.gamma = true;
    cam.reflection = Some(0.0);
    cam.light = Some(StageLight { ambient: Vec3::ONE, key: Vec3::ZERO, toward: Vec3::Y, material: Vec3::ONE, fill: Vec3::ZERO, pulse: None, more: Some([(Vec3::ZERO, Vec3::Y); 2]) });
    let vertices = [[-0.4, 0.1], [0.4, 0.1], [0.4, 1.5], [-0.4, 1.5]].map(|[x, y]| SkinVertex {
        pos: [x, y, 0.0],
        uv: [0.0; 2],
        normal: [0.0, 0.0, 1.0],
        joints: [0; 4],
        weights: [1.0, 0.0, 0.0, 0.0],
        look: [0.0, 5.0, 1.0, 128.0 / 255.0],
    });
    let actor = r.skinned(&vertices, &[0, 1, 2, 0, 2, 3], 6, [6, 6], r.texture(1, 1, &[255, 0, 0, 255]));
    let floor = [[-2.0, -2.0], [0.0, -2.0], [0.0, 2.0], [-2.0, 2.0]].map(|[x, z]| StaticVertex { pos: [x, 0.0, z], uv: [0.0; 2], color: [1.0; 4], cell: [0.0; 4], normal: [0.0; 4] });
    let mask = r.static_mesh(&floor, &[0, 1, 2, 0, 2, 3], r.texture(1, 1, &[255; 4])).blended(16);
    let mut counts = Vec::new();
    for x in [-0.7, 0.7] {
        r.update_bones(&actor, &[Mat4::from_translation(Vec3::X * x)]);
        r.render_with(&cam, &[], &[&mask], &[&actor], None, &[], None).unwrap();
        let capture = r.capture().unwrap();
        let reds = capture.rgba.as_chunks::<4>().0.iter().enumerate().filter(|(i, c)| i / 128 > 72 && c[0] > 180 && c[1] < 40 && c[2] < 40).count();
        counts.push(reds);
    }
    assert!(counts[0] > 50, "missing reflection {counts:?}");
    assert_eq!(counts[1], 0, "reflection leaked outside receiver {counts:?}");
}

#[test]
fn vertical_mirror_clips_the_far_side_and_tracks_objects() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    use kumite_render::StaticVertex;
    let mut r = Renderer::headless(128, 128).unwrap();
    let mut cam = Camera::new(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, 60f32.to_radians());
    cam.gamma = true;
    let quad = |z, color| [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|[x, y]| StaticVertex { pos: [x, y, z], uv: [0.0; 2], color, cell: [0.0; 4], normal: [0.0; 4] });
    let mirror = r.static_mesh(&quad(0.0, [1.0; 4]), &[0, 1, 2, 0, 2, 3], r.texture(1, 1, &[255; 4])).reflecting(Vec3::Z.extend(0.0));
    // Behind the eye: visible only in the mirror. Behind the mirror: clipped.
    let near = r.static_mesh(&quad(4.0, [1.0, 0.0, 0.0, 1.0]), &[0, 1, 2, 0, 2, 3], r.texture(1, 1, &[255; 4]));
    let far = r.static_mesh(&quad(-2.0, [0.0, 0.0, 1.0, 1.0]), &[0, 1, 2, 0, 2, 3], r.texture(1, 1, &[255; 4]));
    r.render_with(&cam, &[], &[&far, &near, &mirror], &[], None, &[], None).unwrap();
    let image = r.capture().unwrap();
    assert_eq!(&image.rgba[(64 * 128 + 64) * 4..][..3], &[255, 0, 0]);
    r.render_with(&cam, &[], &[&far, &mirror], &[], None, &[], None).unwrap();
    let image = r.capture().unwrap();
    assert_eq!(&image.rgba[(64 * 128 + 64) * 4..][..3], &[0, 0, 255]);
}

#[test]
fn water_refraction_moves_submerged_detail_but_keeps_foreground_depth() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    use kumite_render::StaticVertex;
    let mut r = Renderer::headless(128, 128).unwrap();
    let mut cam = Camera::new(Vec3::new(0.0, 3.0, 4.0), Vec3::ZERO, 60f32.to_radians());
    cam.gamma = true;
    cam.reflection = Some(0.0);
    cam.refraction = true;
    let quad = |y, normal: Vec3, color| {
        [[-3.0, -3.0], [3.0, -3.0], [3.0, 3.0], [-3.0, 3.0]].map(|[x, z]| StaticVertex {
            pos: [x, y, z],
            uv: [(x + 3.0) / 6.0, (z + 3.0) / 6.0],
            color,
            cell: [0.0, -1.0, 0.8, 1.0],
            normal: normal.extend(0.0).to_array(),
        })
    };
    let floor = r.static_mesh(&quad(-1.0, Vec3::Y, [1.0; 4]), &[0, 1, 2, 0, 2, 3], r.texture(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]));
    let mut pictures = Vec::new();
    for n in [Vec3::Y, Vec3::new(0.6, 1.0, 0.0).normalize()] {
        let water = r.static_mesh(&quad(0.0, n, [1.0; 4]), &[0, 1, 2, 0, 2, 3], r.texture(1, 1, &[255; 4])).blended(17);
        r.render_with(&cam, &[], &[&floor, &water], &[], None, &[], None).unwrap();
        pictures.push(r.capture().unwrap().rgba);
    }
    let changes = pictures[0].as_chunks::<4>().0.iter().zip(pictures[1].as_chunks::<4>().0).filter(|(a, b)| a[0].abs_diff(b[0]) > 32).count();
    assert!(changes > 100, "wave normal did not refract detail: {changes}");
    let foreground = [[-0.3, 0.4], [0.3, 0.4], [0.3, 1.2], [-0.3, 1.2]].map(|[x, y]| StaticVertex { pos: [x, y, 0.0], uv: [0.0; 2], color: [0.0, 1.0, 0.0, 1.0], cell: [0.0; 4], normal: [0.0; 4] });
    let foreground = r.static_mesh(&foreground, &[0, 1, 2, 0, 2, 3], r.texture(1, 1, &[255; 4]));
    let water = r.static_mesh(&quad(0.0, Vec3::Y, [1.0; 4]), &[0, 1, 2, 0, 2, 3], r.texture(1, 1, &[255; 4])).blended(17);
    r.render_with(&cam, &[], &[&floor, &water, &foreground], &[], None, &[], None).unwrap();
    let image = r.capture().unwrap();
    assert!(image.rgba.as_chunks::<4>().0.iter().filter(|c| c[1] > 200 && c[0] < 10 && c[2] < 10).count() > 50);
}

#[test]
fn authored_texture_axes_repeat_and_clamp_independently() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    use kumite_render::StaticVertex;
    let mut r = Renderer::headless(32, 32).unwrap();
    let mut cam = Camera::new(Vec3::ZERO, Vec3::NEG_Z, 60f32.to_radians());
    cam.gamma = true;
    for (repeat, expected) in [([false, false], [255, 255, 255]), ([false, true], [0, 255, 0]), ([true, false], [0, 0, 255]), ([true, true], [255, 0, 0])] {
        let vertices = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|[x, y]| StaticVertex { pos: [x, y, -2.0], uv: [1.25, 1.25], color: [1.0; 4], cell: [0.0; 4], normal: [0.0; 4] });
        let tex = r.texture_addressed(2, 2, &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255], repeat);
        let mesh = r.static_mesh(&vertices, &[0, 1, 2, 0, 2, 3], tex);
        r.render_with(&cam, &[], &[&mesh], &[], None, &[], None).unwrap();
        let image = r.capture().unwrap();
        assert_eq!(&image.rgba[(16 * 32 + 16) * 4..][..3], &expected, "wrap {repeat:?}");
    }
}

#[test]
fn two_material_cloth_draws_only_the_facing_side() {
    let _gpu = GPU_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let mut r = Renderer::headless(64, 64).expect("GPU required for cloth regression");
    let mut camera = Camera::new(Vec3::ZERO, -Vec3::Z, 45f32.to_radians());
    camera.gamma = true;
    camera.light = Some(StageLight { ambient: Vec3::ONE, key: Vec3::ZERO, toward: Vec3::Z, material: Vec3::ONE, fill: Vec3::ZERO, pulse: None, more: Some([(Vec3::ZERO, Vec3::Z); 2]) });
    let vertices = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|[x, y]| SkinVertex {
        pos: [x, y, 0.0],
        uv: [0.0; 2],
        normal: [0.0, 0.0, 1.0],
        joints: [0; 4],
        weights: [1.0, 0.0, 0.0, 0.0],
        look: [-1.0, 5.0, 1.0, 128.0 / 255.0],
    });
    let front = r.skinned(&vertices, &[0, 1, 2, 0, 2, 3], 6, [6, 6], r.texture(1, 1, &[255, 0, 0, 255]));
    let back = r.skinned(&vertices, &[2, 1, 0, 3, 2, 0], 6, [6, 6], r.texture(1, 1, &[0, 255, 0, 255]));
    for (turn, expected) in [(0.0, [255, 0, 0]), (std::f32::consts::PI, [0, 255, 0])] {
        let pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)) * Mat4::from_rotation_y(turn);
        r.update_bones(&front, &[pose]);
        r.update_bones(&back, &[pose]);
        for reverse in [false, true] {
            let models = if reverse { [&back, &front] } else { [&front, &back] };
            r.render_with(&camera, &[], &[], &models, None, &[], None).unwrap();
            let image = r.capture().unwrap();
            let pixel = &image.rgba[(32 * 64 + 32) * 4..][..3];
            for (&value, want) in pixel.iter().zip(expected) {
                assert!(i32::from(value).abs_diff(want) <= 1, "turn {turn}, reverse {reverse}: {pixel:?}");
            }
        }
    }
}
