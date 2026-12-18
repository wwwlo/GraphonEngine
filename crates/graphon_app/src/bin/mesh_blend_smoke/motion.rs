//! Compare the actual Forward fill velocity and coverage of two equivalent
//! local-space translations, one from skinning and one from a morph target.
use super::{read_mask, read_pixels, HEIGHT, WIDTH};
use glam::{Mat4, Vec3};
use graphon_render::anim::Skeleton;
use graphon_render::mesh::{MorphTargets, SkinAsset};
use graphon_render::{RenderSnapshot, Renderer};
use std::sync::Arc;

pub(super) fn check(
    mut frame: RenderSnapshot,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
) {
    let cube = frame
        .instances
        .iter()
        .position(|i| i.material.forward && i.material.alpha_hashed)
        .expect("hashed Forward cube");
    let id = frame.instances[cube].mesh;
    let mesh = frame.meshes.asset(id).clone();
    let count = mesh.cpu.vertices.len();
    let skin = SkinAsset {
        joints: vec![[0; 4]; count],
        weights: vec![[1.0, 0.0, 0.0, 0.0]; count],
        skeleton: Arc::new(Skeleton {
            name: "coverage".into(),
            parents: vec![-1],
            names: vec!["root".into()],
            rest_local: vec![Default::default()],
            inverse_binds: vec![Mat4::IDENTITY],
        }),
        clips: Default::default(),
        modifiers: vec![],
        blend_spaces: vec![],
        sections: vec![],
        clip_tags: vec![],
    };
    let delta = Vec3::X * 0.125;
    let morph = MorphTargets {
        names: vec!["slide".into()],
        deltas: vec![(0..count as u32).map(|i| (i, delta.to_array())).collect()],
        ..Default::default()
    };
    assert!(Arc::make_mut(&mut frame.meshes).replace_full(
        id,
        mesh.cpu,
        Some(skin),
        Some(Arc::new(morph)),
        None,
        mesh.surfaces,
        vec![],
        vec![],
    ));
    frame.instances[cube].skin_base = 1;
    frame.skin_palette = vec![Mat4::IDENTITY; 2];
    let mut draw = |offset: Vec3, weight: f32, reset: bool| {
        frame.skin_palette[1] = Mat4::from_translation(offset);
        frame.instances[cube].morph_weights = vec![weight];
        frame.reset_history = reset;
        frame.time_s += 1.0 / 60.0;
        queue.submit([renderer.render(device, queue, &frame, view, (WIDTH, HEIGHT), false)]);
        let (velocity, format, size) = renderer.readback_source("velocity").expect("velocity");
        assert_eq!(format, wgpu::TextureFormat::Rg16Float);
        assert_eq!(size, (WIDTH, HEIGHT));
        let mask = read_mask(device, queue, renderer);
        let pixels = read_pixels(device, queue, &velocity);
        let mut visible = 0;
        let mut moving = 0;
        for (m, v) in mask.chunks_exact(4).zip(pixels.chunks_exact(4)) {
            if u32::from_le_bytes(m.try_into().unwrap()) >> 30 != 3 {
                continue;
            }
            visible += 1;
            let x = u16::from_le_bytes([v[0], v[1]]) & 0x7fff;
            let y = u16::from_le_bytes([v[2], v[3]]) & 0x7fff;
            assert!(x < 0x7c00 && y < 0x7c00, "non-finite motion");
            // Ignore subpixel numerical noise below 2^-10 in binary16.
            if x.max(y) > 0x1400 {
                moving += 1;
            }
        }
        log::info!(
            "offset={offset:?} morph={weight} reset={reset} visible={visible} moving={moving}"
        );
        assert!(visible > 1000);
        (mask, pixels, visible, moving)
    };
    let (_, _, _, initial) = draw(Vec3::ZERO, 0.0, true);
    assert_eq!(initial, 0);
    let (skin_mask, skin_velocity, visible, moving) = draw(delta, 0.0, false);
    assert_eq!(moving, visible);
    draw(Vec3::ZERO, 0.0, true);
    let (morph_mask, morph_velocity, visible, moving) = draw(Vec3::ZERO, 1.0, false);
    assert_eq!(moving, visible);
    assert!(skin_mask == morph_mask, "skin/morph coverage mismatch");
    assert!(
        skin_velocity == morph_velocity,
        "skin/morph velocity mismatch"
    );
    let (_, _, _, stopped) = draw(Vec3::ZERO, 1.0, false);
    assert_eq!(stopped, 0);
    let (_, _, _, reset) = draw(Vec3::ZERO, 0.0, true);
    assert_eq!(reset, 0);
    log::info!("Forward motion OK");
}
