// Fixtures encode the public on-GPU descriptor independently of the extractor.
const COMPACT: u32 = 1 << 31;

fn shifted(x: f32) -> Mat4 {
    Mat4::from_translation(Vec3::new(x, 0.0, 0.0))
}

fn two_bone_block(logical: usize, split: usize, offset: f32) -> Vec<Mat4> {
    let mut words = vec![0.0; (logical + 2).div_ceil(16) * 16];
    words[0] = logical as f32;
    words[1] = 2.0;
    for joint in 0..logical {
        words[joint + 2] = if joint < split { 0.0 } else { 1.0 };
    }
    let mut out: Vec<_> = words
        .chunks_exact(16)
        .map(|w| Mat4::from_cols_array(w.try_into().unwrap()))
        .collect();
    out.extend([shifted(offset), shifted(offset + 1.0)]);
    out
}

#[test]
fn compact_skin_history_reorders_dense_and_reduced_actors_with_shared_sections() {
    let mut snap = skinned_snapshot_with(8);
    let mut a = snap.instances[0].clone();
    a.skin_base = COMPACT;
    let mut b = a.clone();
    b.object_id = 78;
    b.skin_base = 3;
    let mut section = a.clone();
    section.section = 1;
    let a0 = two_bone_block(8, 4, 10.0);
    let a1 = two_bone_block(8, 4, 20.0);
    let b0 = vec![shifted(100.0); 8];
    let b1 = vec![shifted(200.0); 8];
    snap.instances = vec![a.clone(), b.clone(), section.clone()].into();
    snap.skin_palette = [a0.clone(), b0.clone()].concat();
    let mut history = Default::default();
    assert_eq!(
        resolve_previous_skin_palette(&snap, false, &mut history),
        snap.skin_palette
    );
    assert_eq!(history.len(), 2);

    b.skin_base = 0;
    a.skin_base = COMPACT | 8;
    section.skin_base = a.skin_base;
    snap.instances = vec![section, b, a].into();
    snap.skin_palette = [b1.clone(), a1.clone()].concat();
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        [b0, a0].concat()
    );
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );

    // Same physical size but a different logical->active table.
    let a2 = two_bone_block(8, 3, 30.0);
    snap.skin_palette = [b1, a2].concat();
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    // Dense <-> reduced transitions reset only local deformation.
    snap.instances = vec![snap.instances[2].clone()].into();
    snap.instances[0].skin_base = 0;
    snap.skin_palette = vec![shifted(300.0); 8];
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    assert_eq!(history.len(), 1);
    snap.instances[0].skin_base = COMPACT;
    snap.skin_palette = a1;
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
}

#[test]
fn compact_skin_history_rejects_stale_mesh_source_and_partial_blocks() {
    let mut snap = skinned_snapshot_with(8);
    snap.instances[0].skin_base = COMPACT;
    snap.skin_palette = two_bone_block(8, 4, 10.0);
    let mesh = snap.instances[0].mesh;
    let mut history = Default::default();
    resolve_previous_skin_palette(&snap, false, &mut history);
    // Reimport keeps the same mesh handle and logical layout.
    let skin = snap.meshes.skin_of(mesh).unwrap().clone();
    Arc::make_mut(&mut snap.meshes).replace(mesh, crate::mesh::cube(), Some(skin.clone()));
    snap.skin_palette = two_bone_block(8, 4, 20.0);
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    // Equal-layout external skeleton replacement cannot reuse stale velocities.
    let override_a = Arc::new((*skin.skeleton).clone());
    snap.skin_skeleton_overrides.insert(77, override_a.clone());
    snap.skin_palette = two_bone_block(8, 4, 30.0);
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    snap.skin_skeleton_overrides
        .insert(77, Arc::new((*override_a).clone()));
    snap.skin_palette = two_bone_block(8, 4, 40.0);
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    snap.skin_palette = two_bone_block(8, 4, 50.0);
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        two_bone_block(8, 4, 40.0)
    );
    snap.skin_skeleton_overrides.clear();
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    // Out-of-range tag or truncated block must neither panic nor resurrect a pose.
    snap.instances[0].skin_base = u32::MAX;
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    assert!(history.is_empty());
    snap.instances[0].skin_base = COMPACT;
    snap.skin_palette.pop();
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    assert!(history.is_empty());
    snap.skin_palette = two_bone_block(8, 4, 60.0);
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
    // Removed actor, followed by reuse of its scene-local ID.
    let saved = snap.instances.clone();
    snap.instances = Vec::new().into();
    resolve_previous_skin_palette(&snap, true, &mut history);
    assert!(history.is_empty());
    snap.instances = saved;
    snap.skin_palette = two_bone_block(8, 4, 70.0);
    assert_eq!(
        resolve_previous_skin_palette(&snap, true, &mut history),
        snap.skin_palette
    );
}

#[test]
#[ignore = "requires hardware GPU"]
fn compact_skin_palette_physical_upload_and_residency_gpu() {
    use crate::stage::{FrameUploads, Renderer};
    use wgpu::*;
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("hardware GPU");
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("device");
    let mut renderer = Renderer::new(&device, TextureFormat::Bgra8UnormSrgb, (32, 32), 1.0);
    let mut snap = skinned_snapshot_with(64);
    let upload =
        |renderer: &mut Renderer, snap: &crate::snapshot::RenderSnapshot, morph: &[f32]| {
            let mut uploads = FrameUploads::new(&device, &queue, None, false);
            renderer.upload_skin_palettes(&device, &mut uploads, snap, morph);
            let (cmd, stats) = uploads.finish();
            queue.submit(cmd);
            let prep = renderer.prep_breakdown();
            assert_eq!(
                prep.skin_palette_upload_bytes + prep.skin_morph_upload_bytes,
                stats.direct_bytes
            );
            assert_eq!(
                prep.skin_palette_reserved_bytes,
                renderer.resources.skin_palette_buffer.size()
                    + renderer.resources.prev_skin_palette_buffer.size()
            );
            (stats.direct_bytes, prep.skin_palette_reserved_bytes)
        };
    assert_eq!(upload(&mut renderer, &snap, &[]), (0, 128));
    let before = renderer.resources.shadow_sg_geom_group.clone();
    snap.skin_palette = vec![Mat4::IDENTITY; 64];
    let dense = upload(&mut renderer, &snap, &[]);
    assert_eq!(dense, (8192, 8192));
    assert_ne!(
        before, renderer.resources.shadow_sg_geom_group,
        "rebind SG shadow after grow"
    );
    snap.instances[0].skin_base = COMPACT;
    snap.skin_palette = two_bone_block(64, 32, 5.0);
    let recent = upload(&mut renderer, &snap, &[]);
    assert_eq!(recent, (896, 8192));
    for _ in 0..118 {
        assert_eq!(upload(&mut renderer, &snap, &[]), recent);
    }
    let before = renderer.resources.shadow_sg_geom_group.clone();
    let compact = upload(&mut renderer, &snap, &[]);
    assert_eq!(compact, (896, 1024));
    assert_ne!(
        before, renderer.resources.shadow_sg_geom_group,
        "rebind SG shadow after shrink"
    );
    let with_morph = upload(&mut renderer, &snap, &[0.0; 16 * 64]);
    assert_eq!(with_morph.0, 896 + 64 * 64);
    assert_eq!(renderer.resources.prev_skin_palette_buffer.size(), 512);
    assert_eq!(renderer.resources.skin_palette_buffer.size(), 128 * 64);
    // Inject a one-slot device ceiling to exercise the exact production guard
    // without exhausting hardware memory. No partial payload or stale history.
    let read_slot_zero = |renderer: &Renderer, expected: Mat4| {
        let read = device.create_buffer(&BufferDescriptor {
            label: Some("skin budget fallback verification"),
            size: 128,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&renderer.resources.skin_palette_buffer, 0, &read, 0, 64);
        encoder.copy_buffer_to_buffer(
            &renderer.resources.prev_skin_palette_buffer,
            0,
            &read,
            64,
            64,
        );
        queue.submit([encoder.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        for bytes in data.chunks_exact(64) {
            assert_eq!(
                bytemuck::cast_slice::<u8, f32>(bytes),
                &expected.to_cols_array()
            );
        }
    };
    read_slot_zero(&renderer, snap.skin_palette[0]);
    let hardware_limit = renderer.resources.skin_slot_limit;
    renderer.resources.skin_slot_limit = 1;
    let mesh = snap.instances[0].mesh;
    renderer.prev_morph_weights.insert(
        (snap.instances[0].object_id, mesh, snap.meshes.asset(mesh).generation),
        vec![0.9],
    );
    let over_budget = upload(&mut renderer, &snap, &[]);
    assert_eq!(over_budget, (128, 128));
    assert!(renderer.prep_breakdown().skin_palette_budget_fallback);
    assert_eq!(renderer.prep_breakdown().skin_palette_current_bytes, 0);
    assert!(renderer.prev_skin_blocks.is_empty());
    assert!(renderer.prev_morph_weights.is_empty());
    read_slot_zero(&renderer, Mat4::IDENTITY);
    assert_eq!(upload(&mut renderer, &snap, &[]), over_budget);
    renderer.resources.skin_slot_limit = hardware_limit;
    assert_eq!(upload(&mut renderer, &snap, &[]), compact);
    assert!(!renderer.prep_breakdown().skin_palette_budget_fallback);
    device.poll(PollType::wait_indefinitely()).unwrap();
    eprintln!("hardware_gpu=true adapter={info:?} byte_pairs=(actual_upload,bound_sizes) dense={dense:?} first_compact={recent:?} sustained_compact={compact:?} with_morph={with_morph:?}");
}
