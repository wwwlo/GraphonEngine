use graphon_deform::{
    collision::{CollisionParams, GpuCollider, GpuTriangle},
    solver::uniforms::*,
};
use std::mem::{align_of, offset_of, size_of};
#[test]
fn offsets() {
    assert_eq!(offset_of!(SimParams, num_verts), 0);
    assert_eq!(offset_of!(SimParams, num_faces), 4);
    assert_eq!(offset_of!(SimParams, num_hinges), 8);
    assert_eq!(offset_of!(SimParams, num_edges), 12);
    assert_eq!(offset_of!(SimParams, dt), 16);
    assert_eq!(offset_of!(SimParams, gravity), 20);
    assert_eq!(offset_of!(SimParams, damping), 24);
    assert_eq!(offset_of!(SimParams, mu), 28);
    assert_eq!(offset_of!(SimParams, bulk), 32);
    assert_eq!(offset_of!(SimParams, stretch_slope), 36);
    assert_eq!(offset_of!(SimParams, contact_r), 40);
    assert_eq!(offset_of!(SimParams, contact_k), 44);
    assert_eq!(offset_of!(SimParams, friction), 48);
    assert_eq!(offset_of!(SimParams, friction_eps), 52);
    assert_eq!(offset_of!(SimParams, query_radius), 56);
    assert_eq!(offset_of!(SimParams, curv_thresh), 60);
    assert_eq!(offset_of!(SimParams, pull_target), 64);
    assert_eq!(offset_of!(SimParams, pull_vertex), 80);
    assert_eq!(offset_of!(SimParams, max_vt_pairs), 84);
    assert_eq!(offset_of!(SimParams, rest_excl_r2), 88);
    assert_eq!(offset_of!(SimParams, hash_table_mask), 92);
    assert_eq!(offset_of!(SimParams, sphere_pos), 96);
    assert_eq!(offset_of!(SimParams, sphere_vel), 112);
    assert_eq!(offset_of!(SimParams, box_pos), 128);
    assert_eq!(offset_of!(SimParams, box_half), 144);
    assert_eq!(offset_of!(SimParams, box_rot0), 160);
    assert_eq!(offset_of!(SimParams, box_rot1), 176);
    assert_eq!(offset_of!(SimParams, box_rot2), 192);
    assert_eq!(offset_of!(SimParams, ee_params), 208);
    assert_eq!(offset_of!(SimParams, wind_vec), 224);
    assert_eq!(offset_of!(SimParams, aniso_params), 240);
    assert_eq!(size_of::<SimParams>(), 256);
    assert_eq!(align_of::<SimParams>(), 16);
    assert_eq!(offset_of!(Capsule, p0_r), 0);
    assert_eq!(offset_of!(Capsule, p1_pad), 16);
    assert_eq!(offset_of!(Capsule, vel), 32);
    assert_eq!(offset_of!(Capsule, angular), 48);
    assert_eq!(size_of::<Capsule>(), 64);
    assert_eq!(align_of::<Capsule>(), 16);
    assert_eq!(offset_of!(CapsuleSet, count), 0);
    assert_eq!(offset_of!(CapsuleSet, _p0), 4);
    assert_eq!(offset_of!(CapsuleSet, _p1), 8);
    assert_eq!(offset_of!(CapsuleSet, _p2), 12);
    assert_eq!(offset_of!(CapsuleSet, caps), 16);
    assert_eq!(size_of::<CapsuleSet>(), 2064);
    assert_eq!(align_of::<CapsuleSet>(), 16);
    assert_eq!(offset_of!(CollisionParams, count), 0);
    assert_eq!(offset_of!(CollisionParams, deform_layer), 4);
    assert_eq!(size_of::<CollisionParams>(), 16);
    assert_eq!(align_of::<CollisionParams>(), 16);
    assert_eq!(offset_of!(GpuCollider, meta), 0);
    assert_eq!(offset_of!(GpuCollider, entity), 16);
    assert_eq!(offset_of!(GpuCollider, center_radius), 32);
    assert_eq!(offset_of!(GpuCollider, rotation), 48);
    assert_eq!(offset_of!(GpuCollider, shape), 64);
    assert_eq!(offset_of!(GpuCollider, motion_origin), 80);
    assert_eq!(offset_of!(GpuCollider, linear_friction), 96);
    assert_eq!(offset_of!(GpuCollider, angular_stiffness), 112);
    assert_eq!(offset_of!(GpuCollider, material), 128);
    assert_eq!(size_of::<GpuCollider>(), 144);
    assert_eq!(align_of::<GpuCollider>(), 16);
    assert_eq!(offset_of!(GpuTriangle, a), 0);
    assert_eq!(offset_of!(GpuTriangle, b), 16);
    assert_eq!(offset_of!(GpuTriangle, c), 32);
    assert_eq!(size_of::<GpuTriangle>(), 48);
    assert_eq!(align_of::<GpuTriangle>(), 16);
    assert_eq!(offset_of!(DatParams, num_verts), 0);
    assert_eq!(offset_of!(DatParams, num_faces), 4);
    assert_eq!(offset_of!(DatParams, dt), 8);
    assert_eq!(offset_of!(DatParams, gamma), 12);
    assert_eq!(offset_of!(DatParams, safe_radius), 16);
    assert_eq!(offset_of!(DatParams, sphere_r), 20);
    assert_eq!(offset_of!(DatParams, floor_y), 24);
    assert_eq!(offset_of!(DatParams, num_capsules), 28);
    assert_eq!(offset_of!(DatParams, sphere_pos), 32);
    assert_eq!(offset_of!(DatParams, box_pos), 48);
    assert_eq!(offset_of!(DatParams, box_half), 64);
    assert_eq!(offset_of!(DatParams, box_rot0), 80);
    assert_eq!(offset_of!(DatParams, box_rot1), 96);
    assert_eq!(offset_of!(DatParams, box_rot2), 112);
    assert_eq!(size_of::<DatParams>(), 128);
    assert_eq!(align_of::<DatParams>(), 16);
    assert_eq!(offset_of!(TetParams, num_tets), 0);
    assert_eq!(offset_of!(TetParams, inversion_min_j), 4);
    assert_eq!(offset_of!(TetParams, inversion_stiffness), 8);
    assert_eq!(offset_of!(TetParams, inversion_max_stress), 12);
    assert_eq!(size_of::<TetParams>(), 16);
    assert_eq!(align_of::<TetParams>(), 16);
    assert_eq!(offset_of!(RodParams, num_segs), 0);
    assert_eq!(offset_of!(RodParams, num_bends), 4);
    assert_eq!(offset_of!(RodParams, dt), 8);
    assert_eq!(offset_of!(RodParams, angular_damping), 12);
    assert_eq!(offset_of!(RodParams, wind_drag), 16);
    assert_eq!(size_of::<RodParams>(), 32);
    assert_eq!(align_of::<RodParams>(), 16);
    assert_eq!(offset_of!(RibbonParams, num_nodes), 0);
    assert_eq!(offset_of!(RibbonParams, cam_pos_width), 16);
    assert_eq!(size_of::<RibbonParams>(), 32);
    assert_eq!(align_of::<RibbonParams>(), 16);
    assert_eq!(offset_of!(TearParams, num_faces), 0);
    assert_eq!(offset_of!(TearParams, mode), 12);
    assert_eq!(offset_of!(TearParams, enable_tear), 16);
    assert_eq!(offset_of!(TearParams, yield_thresh), 32);
    assert_eq!(offset_of!(TearParams, weakening_start), 48);
    assert_eq!(offset_of!(TearParams, dt), 60);
    assert_eq!(size_of::<TearParams>(), 64);
    assert_eq!(align_of::<TearParams>(), 16);
    assert_eq!(offset_of!(UpsampleParams, num_fine_verts), 0);
    assert_eq!(size_of::<UpsampleParams>(), 16);
    assert_eq!(align_of::<UpsampleParams>(), 16);
    assert_eq!(offset_of!(NormParams, num_verts), 0);
    assert_eq!(offset_of!(NormParams, num_faces), 4);
    assert_eq!(size_of::<NormParams>(), 16);
    assert_eq!(align_of::<NormParams>(), 16);
    assert_eq!(offset_of!(NedoUniforms, num_verts), 0);
    assert_eq!(offset_of!(NedoUniforms, num_reduce_parts), 4);
    assert_eq!(offset_of!(NedoUniforms, num_clusters), 8);
    assert_eq!(offset_of!(NedoUniforms, _pad0), 12);
    assert_eq!(size_of::<NedoUniforms>(), 16);
    assert_eq!(align_of::<NedoUniforms>(), 16);
    assert_eq!(offset_of!(SuperParams, num_clusters), 0);
    assert_eq!(offset_of!(SuperParams, num_supers), 4);
    assert_eq!(offset_of!(SuperParams, is_f16), 8);
    assert_eq!(offset_of!(SuperParams, _pad0), 12);
    assert_eq!(size_of::<SuperParams>(), 16);
    assert_eq!(align_of::<SuperParams>(), 16);
    assert_eq!(offset_of!(IndParams, max_vt), 0);
    assert_eq!(offset_of!(IndParams, max_ee), 4);
    assert_eq!(offset_of!(IndParams, _p0), 8);
    assert_eq!(offset_of!(IndParams, _p1), 12);
    assert_eq!(size_of::<IndParams>(), 16);
    assert_eq!(align_of::<IndParams>(), 16);
}

#[test]
fn javascript_byte_parity() {
    let value = SimParams {
        num_verts: 1,
        num_faces: 2,
        num_hinges: 3,
        num_edges: 4,
        dt: 5.25,
        gravity: 6.25,
        damping: 7.25,
        mu: 8.25,
        bulk: 9.25,
        stretch_slope: 10.25,
        contact_r: 11.25,
        contact_k: 12.25,
        friction: 13.25,
        friction_eps: 14.25,
        query_radius: 15.25,
        curv_thresh: 16.25,
        pull_target: [17.25, 18.25, 19.25, 20.25],
        pull_vertex: 21,
        max_vt_pairs: 22,
        rest_excl_r2: 23.25,
        hash_table_mask: 24,
        sphere_pos: [25.25, 26.25, 27.25, 28.25],
        sphere_vel: [29.25, 30.25, 31.25, 32.25],
        box_pos: [33.25, 34.25, 35.25, 36.25],
        box_half: [37.25, 38.25, 39.25, 40.25],
        box_rot0: [41.25, 42.25, 43.25, 44.25],
        box_rot1: [45.25, 46.25, 47.25, 48.25],
        box_rot2: [49.25, 50.25, 51.25, 52.25],
        ee_params: [53, 54, 55, 56],
        wind_vec: [57.25, 58.25, 59.25, 60.25],
        aniso_params: [61.25, 62.25, 63.25, 64.25],
    };
    assert_eq!(
        bytemuck::bytes_of(&value),
        include_bytes!("reference/SIM_PARAMS.bin")
    );
    let value = DatParams {
        num_verts: 1,
        num_faces: 2,
        dt: 3.25,
        gamma: 4.25,
        safe_radius: 5.25,
        sphere_r: 6.25,
        floor_y: 7.25,
        num_capsules: 8,
        sphere_pos: [9.25, 10.25, 11.25, 12.25],
        box_pos: [13.25, 14.25, 15.25, 16.25],
        box_half: [17.25, 18.25, 19.25, 20.25],
        box_rot0: [21.25, 22.25, 23.25, 24.25],
        box_rot1: [25.25, 26.25, 27.25, 28.25],
        box_rot2: [29.25, 30.25, 31.25, 32.25],
    };
    assert_eq!(
        bytemuck::bytes_of(&value),
        include_bytes!("reference/DAT_PARAMS.bin")
    );
}

#[test]
fn wgsl_struct_layouts() {
    let source = include_str!("../shaders/abi.wgsl");
    let module = naga::front::wgsl::parse_str(source).unwrap();
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator.validate(&module).unwrap();
    for (_, ty) in module.types.iter() {
        let expected = match ty.name.as_deref() {
            Some("SimParams") => 256,
            Some("DatParams") => 128,
            Some("Capsule") => 64,
            Some("CapsuleSet") => 2064,
            Some(
                "NedoUniforms" | "TetParams" | "SuperParams" | "IndParams" | "UpsampleParams"
                | "NormParams",
            ) => 16,
            Some("RodParams" | "RibbonParams") => 32,
            Some("TearParams") => 64,
            _ => continue,
        };
        let naga::TypeInner::Struct { span, .. } = &ty.inner else {
            panic!("expected struct");
        };
        assert_eq!(*span, expected, "{:?}", ty.name);
    }
}

#[test]
fn storage_and_indirect() {
    use graphon_deform::gpu::{buffers::padded_size, storage::*};
    assert_eq!(size_of::<Float4>(), 16);
    assert_eq!(align_of::<Float4>(), 16);
    assert_eq!(size_of::<Uint2>(), 8);
    assert_eq!(align_of::<Uint2>(), 8);
    assert_eq!(size_of::<TetDmInv>(), 48);
    assert_eq!(size_of::<ContactDispatch>(), 32);
    assert_eq!(offset_of!(ContactDispatch, ee), 16);
    let args = ContactDispatch::from_counts(65, 1000, 100, 128, 65535).unwrap();
    assert_eq!(
        bytemuck::cast::<_, [u32; 8]>(args),
        [2, 1, 1, 0, 2, 1, 1, 0]
    );
    assert_eq!(ContactDispatch::from_counts(0, 0, 0, 0, 1).unwrap().vt.x, 0);
    assert!(ContactDispatch::from_counts(1000, 0, 1000, 0, 1).is_err());
    assert_eq!(padded_size(0, 0, 16), Ok(16));
    assert_eq!(padded_size(0, 48, 48), Ok(48));
    assert_eq!(padded_size(17, 0, 32), Ok(32));
    assert!(padded_size(u64::MAX, 0, u64::MAX).is_err());
    assert!(padded_size(17, 0, 16).is_err());
}

#[test]
fn capsule_and_binding_contract() {
    use graphon_deform::gpu::pipelines::*;
    let capsules = vec![
        Capsule {
            p0_r: [1., 2., 3., 4.],
            ..Default::default()
        };
        40
    ];
    assert_eq!(CapsuleSet::from_capsules(&capsules).count, 32);
    assert_eq!(CapsuleSet::from_capsules(&[]), CapsuleSet::default());
    assert_eq!(NedoUniforms::new(65, 3).num_reduce_parts, 2);
    assert_eq!(size_of::<graphon_deform::CageBinding>(), 48);
    assert_eq!(align_of::<graphon_deform::CageBinding>(), 16);
    assert_eq!(Stage::ALL.len(), 44);
    for stage in Stage::ALL {
        let groups = stage_groups(*stage, false);
        for group in groups {
            let mut seen = std::collections::BTreeSet::new();
            for entry in group {
                assert!(seen.insert(entry.binding));
                assert!(entry.min_size > 0);
            }
        }
    }
    assert!(stage_groups(Stage::Prepare, false)[2].is_empty());
    // FP16 weights are packed in u32 words; the buffer layout requires an
    // 8-byte minimum binding, rather than a standalone 2-byte f16 scalar.
    assert_eq!(stage_groups(Stage::NedoEncode, true)[0][1].min_size, 8);
    assert_eq!(stage_groups(Stage::NedoEncode, false)[0][1].min_size, 16);
}

#[test]
fn original_step_defaults_and_overrides() {
    use graphon_deform::solver::step_params::*;
    let n = StepMeshCounts {
        verts: 65,
        faces: 12,
        hinges: 4,
        edges: 18,
    };
    let defaults = StepOptions::default();
    let (sim, dat) = defaults.pack(n).unwrap();
    assert_eq!(
        bytemuck::bytes_of(&sim),
        include_bytes!("reference/default_sim.bin")
    );
    assert_eq!(
        bytemuck::bytes_of(&dat),
        include_bytes!("reference/default_dat.bin")
    );
    let custom = StepOptions {
        dt: 0.023,
        substeps: 3,
        mu: 12.3,
        ka: 45.6,
        query_radius: 0.027,
        box_vel: [1., 2., 3.],
        sphere_pos: [2., 3., 4., 0.5],
        wind: [2., 4., 6.],
        wind_drag: 0.3,
        use_pin_targets: true,
        enable_ee: false,
        ..defaults
    };
    let (sim, dat) = custom.pack(n).unwrap();
    assert_eq!(
        bytemuck::bytes_of(&sim),
        include_bytes!("reference/custom_sim.bin")
    );
    assert_eq!(
        bytemuck::bytes_of(&dat),
        include_bytes!("reference/custom_dat.bin")
    );
}

#[test]
#[ignore = "requires a physical GPU"]
fn gpu_layout_smoke() {
    use graphon_deform::{
        gpu::{buffers::*, pipelines::*, storage::*},
        DeformableGpuState,
    };
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let gpu = DeformableGpuState::new(&device, &queue);
    for stage in Stage::ALL {
        create_stage_layouts(&device, *stage, false).unwrap();
    }
    assert_eq!(
        upload_uniform(&gpu, "sim", &SimParams::default())
            .unwrap()
            .size(),
        256
    );
    assert_eq!(
        upload_storage::<TetDmInv>(&gpu, "empty tet", &[], false)
            .unwrap()
            .size(),
        48
    );
    assert_eq!(
        upload_storage(&gpu, "position", &[Float4([1., 2., 3., 4.])], true)
            .unwrap()
            .size(),
        16
    );
    assert_eq!(
        create_indirect_buffer(
            &gpu,
            &ContactDispatch::from_counts(1, 0, 65536, 65536, 65535).unwrap()
        )
        .unwrap()
        .size(),
        32
    );
}
