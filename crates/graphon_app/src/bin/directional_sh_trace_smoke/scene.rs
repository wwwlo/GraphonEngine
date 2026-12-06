//! Stage 10: real Cornell geometry, day/night, normal-mapped bricks and decal.
use super::{count_reused, read_bytes, read_half, read_history, SIZE};
use glam::{Mat4, Vec3};
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    scene::SceneData,
    world::{GiMode, World},
};
use graphon_render::{
    snapshot::{decal_blend, DecalSnapshot, RenderSnapshot},
    DebugView, Renderer,
};
use wgpu::{Device, Queue};

pub(super) fn cornell(
    device: &Device,
    queue: &Queue,
    renderer: &mut Renderer,
    registry: &AssetRegistry,
    draw: impl Fn(&mut Renderer, &RenderSnapshot),
) {
    let source =
        std::fs::read_to_string(format!("{ASSETS_ROOT}/scenes/directional_gi_cornell.ges"))
            .unwrap();
    let scene = SceneData::from_ges_str(&source, registry).unwrap();
    let mut world = World::from_scene_in(&scene, registry);
    world.set_free_camera(Vec3::new(0.0, 2.1, 6.8), Vec3::new(0.0, 1.8, -0.5));
    world.gi_mode = GiMode::DirectionalSh;
    world.taa_enabled = false;
    world.gi_accum_enabled = true;
    renderer.set_directional_sh_enabled(false);
    let extract = |world: &World| {
        let mut s = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
        s.debug_view = DebugView::GiIndirect;
        s.reset_history = false;
        s
    };
    let indirect = |r: &Renderer| {
        let (tex, _, _) = r.readback_source("gi applied").unwrap();
        let pixels = read_half(device, queue, &tex);
        assert!(pixels.iter().flatten().all(|v| v.is_finite()));
        pixels
    };
    let energy = |pixels: &[[f32; 4]]| pixels.iter().map(|p| p[0] + p[1] + p[2]).sum::<f32>();
    let changed = |a: &[[f32; 4]], b: &[[f32; 4]]| {
        a.iter()
            .zip(b)
            .filter(|(x, y)| {
                (x[0] - y[0]).abs() + (x[1] - y[1]).abs() + (x[2] - y[2]).abs() > 0.003
            })
            .count()
    };
    let gbuffer = |r: &Renderer, label| {
        let (tex, _, _) = r.readback_source(label).unwrap();
        read_bytes(device, queue, &tex, 4)
    };
    let mut snap = extract(&world);
    assert!(snap.instances.len() >= 8 && !snap.lights.is_empty());
    for _ in 0..8 {
        snap.time_s += 1.0 / 60.0;
        draw(renderer, &snap);
    }
    let lit = energy(&indirect(renderer));
    assert!(lit > 100.0 && count_reused(&read_history(device, queue, renderer)) > 500);
    // Night: remove the point light. History must not retain old lighting.
    snap.lights.clear();
    draw(renderer, &snap);
    let night = energy(&indirect(renderer));
    assert!(
        night < lit && count_reused(&read_history(device, queue, renderer)) == 0,
        "day/night reset: lit={lit} night={night}"
    );
    // Day: new sun lighting, not the previous night history.
    world.sun.intensity = 4.0;
    let mut day = extract(&world);
    day.lights.clear();
    day.time_s = snap.time_s;
    draw(renderer, &day);
    assert_eq!(
        count_reused(&read_history(device, queue, renderer)),
        0,
        "sun change resets SH"
    );
    println!("Cornell day/night: energy {lit:.2} -> {night:.2}; reset PASS");

    // A deterministic, tiled tangent-space brick bevel normal map.
    // Generate locally; no external texture asset or imported metadata needed.
    let mut brick = Vec::new();
    for y in 0..64 {
        for x in 0..64 {
            let bx = (x + (y / 16 % 2) * 16) % 32;
            let by = y % 16;
            let nx = if bx < 3 {
                -0.65
            } else if bx >= 29 {
                0.65
            } else {
                0.0
            };
            let ny = if by < 3 {
                -0.65
            } else if by >= 13 {
                0.65
            } else {
                0.0
            };
            let n = Vec3::new(nx, ny, 1.0).normalize();
            brick.extend(
                n.to_array()
                    .map(|v| ((v * 0.5 + 0.5) * 255.0).round() as u8),
            );
            brick.push(255);
        }
    }
    let mut s = extract(&world);
    s.gi_accum_enabled = false;
    s.directional_gi.spatial = false;
    s.time_s = day.time_s;
    draw(renderer, &s);
    let flat_normal = gbuffer(renderer, "gbuffer1");
    let flat = indirect(renderer);
    let layer = std::sync::Arc::make_mut(&mut s.textures_data).push(
        "smoke:brick-normal".into(),
        &brick,
        64,
        64,
    );
    for instance in &mut s.instances {
        instance.material.texture_normal = layer;
    }
    draw(renderer, &s);
    let mapped_normal = gbuffer(renderer, "gbuffer1");
    let mapped = indirect(renderer);
    let normals_changed = flat_normal
        .chunks_exact(4)
        .zip(mapped_normal.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    let gi_changed = changed(&flat, &mapped);
    assert!(
        normals_changed > 500 && gi_changed > 500,
        "normal mapped bricks: changed normal={normals_changed} GI={gi_changed}"
    );
    println!(
        "Brick normal map: {normals_changed} GBuffer normals and {gi_changed} GI pixels changed"
    );

    // Normal+albedo decal projected on the floor, into the final GBuffer.
    let model = Mat4::from_scale_rotation_translation(
        Vec3::new(2.5, 0.5, 2.5),
        glam::Quat::IDENTITY,
        Vec3::new(-1.3, 0.01, 1.8),
    );
    s.decals.push(DecalSnapshot {
        id: 0xD1A0009,
        shader: 0,
        sg_identity_hash: 0,
        sg_params_key: 0,
        model,
        inv_model: model.inverse(),
        color: Vec3::new(0.05, 0.2, 0.8),
        alpha: 1.0,
        roughness: 0.65,
        metal: 0.0,
        albedo_layer: 0,
        normal_layer: layer,
        mr_layer: 0,
        blend: decal_blend::ALBEDO | decal_blend::NORMAL | decal_blend::ROUGH,
    });
    let pre_decal = gbuffer(renderer, "gbuffer0");
    draw(renderer, &s);
    let post_decal = gbuffer(renderer, "gbuffer0");
    let decal_normal = gbuffer(renderer, "gbuffer1");
    let decal = indirect(renderer);
    let albedo_changed = pre_decal
        .chunks_exact(4)
        .zip(post_decal.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    let decal_normals = mapped_normal
        .chunks_exact(4)
        .zip(decal_normal.chunks_exact(4))
        .filter(|(a, b)| a != b)
        .count();
    let indirect_changed = changed(&mapped, &decal);
    assert!(
        albedo_changed > 50 && decal_normals > 50 && indirect_changed > 50,
        "decal integration: albedo={albedo_changed} normal={decal_normals} GI={indirect_changed}"
    );
    println!("Deferred decal: {albedo_changed} albedo, {decal_normals} normal, {indirect_changed} GI pixels changed");
    renderer.set_directional_sh_enabled(true);
}
