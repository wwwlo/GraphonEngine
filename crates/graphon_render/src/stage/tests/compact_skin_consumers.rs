//! Regression coverage for consumers outside the raster vertex shader.
use super::pt_scene_tests::snap_with;
use crate::{
    anim::{LocalTransform, Skeleton},
    mesh::{LoadedMesh, MeshLibrary, MorphTargets, SkinAsset},
    raytracing::{pack_query_scene, pack_query_scene_gpu},
    snapshot::RenderSnapshot,
};
use glam::{Mat4, Vec3};
use std::sync::Arc;

const LIMIT: u64 = 16 * 1024 * 1024;
const MAP: [usize; 8] = [0, 0, 1, 1, 1, 1, 0, 1];

fn fixture(compact: bool) -> RenderSnapshot {
    let cpu = crate::mesh::cube();
    let n = cpu.vertices.len();
    let mut meshes = MeshLibrary::procedural();
    let mut joints = vec![[1, 3, 7, 6]; n];
    let mut weights = vec![[0.25, 0.125, 0.375, 0.25]; n];
    // Unused influences are not required to name a valid joint. CPU bounds,
    // BLAS posing and GPU refit must all preserve the other three influences.
    joints[n - 1][2] = u32::MAX;
    weights[n - 1] = [0.25, 0.25, 0.0, 0.5];
    let skin = SkinAsset {
        joints,
        weights,
        skeleton: Arc::new(Skeleton {
            name: "test".into(),
            parents: vec![-1, 0, 0, 2, 2, 2, 0, 2],
            names: (0..8).map(|i| format!("joint{i}")).collect(),
            rest_local: vec![LocalTransform::default(); 8],
            inverse_binds: vec![Mat4::IDENTITY; 8],
        }),
        clips: Default::default(),
        modifiers: vec![],
        blend_spaces: vec![],
        sections: vec![],
        clip_tags: vec![],
    };
    let morphs = MorphTargets {
        names: vec!["lift".into()],
        deltas: vec![vec![(0, [0.0, 0.5, 0.0])]],
        normal_deltas: vec![],
        tangent_deltas: vec![],
    };
    let mesh = meshes.push_full(
        "compact rig".into(),
        LoadedMesh {
            cpu,
            skin: Some(skin),
            morphs: Some(Arc::new(morphs)),
            bvh: None,
            surfaces: vec![],
            lods: vec![],
            cols: vec![],
        },
    );
    let mut s = snap_with(Arc::new(meshes), mesh, Mat4::IDENTITY);
    let active = [
        // Exact 90-degree rotation + non-uniform scale. Both positions and
        // normal/tangent directions genuinely differ from the source mesh.
        Mat4::from_cols_array_2d(&[
            [0., 0., -1., 0.],
            [0., 1., 0., 0.],
            [1., 0., 0., 0.],
            [4., 0., 0., 1.],
        ]),
        Mat4::from_translation(Vec3::Y * 6.) * Mat4::from_scale(Vec3::new(2., 0.5, 1.)),
    ];
    s.instances[0].morph_weights = vec![0.5];
    if compact {
        let mut header = [0.; 16];
        header[..2].copy_from_slice(&[8., 2.]);
        for (i, &slot) in MAP.iter().enumerate() {
            header[2 + i] = slot as f32;
        }
        // A nonzero address with an unrelated prefix; never interpret the tag as an index.
        s.skin_palette = vec![
            Mat4::ZERO,
            Mat4::from_cols_array(&header),
            active[0],
            active[1],
        ];
        s.instances[0].skin_base = 0x8000_0001;
    } else {
        s.skin_palette = MAP.map(|slot| active[slot]).to_vec();
        s.instances[0].skin_base = 0;
    }
    s
}

fn sphere(s: &RenderSnapshot) -> Option<[f32; 4]> {
    let inst = &s.instances[0];
    crate::stage::frame_data::skinned_world_sphere(
        s.meshes.asset(inst.mesh),
        inst,
        &s.skin_palette,
        0.5,
        0.0,
    )
}

#[test]
fn compact_skin_cpu_rt_cull_and_morph_match_dense_base_zero() {
    let dense = fixture(false);
    let compact = fixture(true);
    let dense_pack = pack_query_scene(&dense, LIMIT).expect("CPU RT pack");
    let compact_pack = pack_query_scene(&compact, LIMIT).expect("CPU RT compact pack");
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&dense_pack),
        bytemuck::cast_slice::<_, u8>(&compact_pack)
    );
    let inst = &dense.instances[0];
    let v = dense.meshes.asset(inst.mesh).cpu.vertices[0];
    let expected = [
        v[0] + 0.5 * v[2] + 2.,
        (v[1] + 0.25) * 0.75 + 3.,
        0.5 * (v[2] - v[0]),
    ];
    assert_eq!(
        dense_pack[2][..3],
        expected,
        "four influences plus pre-skin morph at dense base zero"
    );
    assert_eq!(sphere(&dense).unwrap(), sphere(&compact).unwrap());
    for s in [&dense, &compact] {
        let morph = crate::raster_morph::prepare(s, 1, false, &mut Default::default(), 4096);
        assert_eq!(
            morph.blocks[0].0 as usize,
            s.skin_palette.len(),
            "morph payload starts after physical skin slots"
        );
    }
    let (_, _, dj, _) = pack_query_scene_gpu(&dense, LIMIT).unwrap();
    let (_, _, cj, _) = pack_query_scene_gpu(&compact, LIMIT).unwrap();
    assert_eq!(
        dj.upload_slots() - cj.upload_slots(),
        (8 - 2) * 4,
        "RT uploads six fewer matrices, no expanded copy"
    );
}

#[test]
fn compact_skin_unbound_prototype_never_borrows_the_dense_first_actor() {
    let mut s = fixture(false);
    let animated = pack_query_scene(&s, LIMIT).unwrap();
    // Keep an unrelated animated palette resident at address zero.
    s.instances[0].skin_base = crate::anim::SKIN_UNBOUND;
    let bind_pose = pack_query_scene(&s, LIMIT).unwrap();
    assert_ne!(animated[2], bind_pose[2]);
    let inst = &s.instances[0];
    let v = s.meshes.asset(inst.mesh).cpu.vertices[0];
    assert_eq!(bind_pose[2][..3], [v[0], v[1] + 0.25, v[2]]);
    assert!(sphere(&s).unwrap()[3].is_finite());
    let mut prototype = inst.clone();
    prototype.object_id = inst.object_id + 1;
    s.instances[0].skin_base = 0;
    s.instances.push(prototype);
    assert!(pack_query_scene(&s, LIMIT).is_some());
    assert!(pack_query_scene_gpu(&s, LIMIT).is_some());
}

#[test]
fn compact_skin_map_only_edits_invalidate_rt_and_bad_map_is_rejected() {
    let mut s = fixture(true);
    let key = crate::raytracing::scene_key(&s, 0, true);
    let before = pack_query_scene(&s, LIMIT).unwrap()[2];
    let mut h = s.skin_palette[1].to_cols_array();
    h[2 + 1] = 1.0; // joint 1 switches to another retained matrix
    s.skin_palette[1] = Mat4::from_cols_array(&h);
    assert_ne!(key, crate::raytracing::scene_key(&s, 0, true));
    assert_ne!(before, pack_query_scene(&s, LIMIT).unwrap()[2]);
    h[2 + 7] = 2.0; // retained matrix range is [0,2)
    s.skin_palette[1] = Mat4::from_cols_array(&h);
    assert!(sphere(&s).is_none());
    assert!(pack_query_scene(&s, LIMIT).is_none());
    assert!(pack_query_scene_gpu(&s, LIMIT).is_none());
}

#[test]
#[ignore = "requires a hardware GPU"]
fn compact_skin_gpu_rt_refit_matches_dense_and_cpu_vertices() {
    use wgpu::util::DeviceExt;
    use wgpu::*;
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    let refit = crate::raytracing::GpuBlasRefit::new(&device);
    for compact in [false, true] {
        let s = fixture(compact);
        let reference = pack_query_scene(&s, LIMIT).unwrap();
        let (source, _, jobs, _) = pack_query_scene_gpu(&s, LIMIT).unwrap();
        let n = s.meshes.asset(s.instances[0].mesh).cpu.vertices.len();
        let arena = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("RT compact bone verification"),
            contents: bytemuck::cast_slice(&source),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        });
        let result = device.create_buffer(&BufferDescriptor {
            label: None,
            size: (n * 64) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        refit.encode_skin(&device, &mut encoder, &arena, &jobs);
        encoder.copy_buffer_to_buffer(&arena, 2 * 16, &result, 0, result.size());
        queue.submit([encoder.finish()]);
        let slice = result.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        assert_eq!(
            &slice.get_mapped_range().unwrap()[..],
            bytemuck::cast_slice::<_, u8>(&reference[2..2 + n * 4])
        );
        eprintln!(
            "hardware_gpu=true {} RT mode={} checked={} vertices job_bytes={}",
            adapter.get_info().name,
            if compact { "compact" } else { "dense" },
            n,
            jobs.upload_slots() * 16
        );
    }
}
