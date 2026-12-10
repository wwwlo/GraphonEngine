use graphon_deform::sdf::{
    MESH_TO_SDF, OpenMeshPolicy, SdfAsset, SdfMesh, SdfResolution, VOXEL_SDF,
};

const V: [[f32; 3]; 4] = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
const F: [[u32; 3]; 4] = [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]];
#[test]
fn memory_sizes() {
    for (r, bytes) in [
        (SdfResolution::R32, 262144),
        (SdfResolution::R64, 2097152),
        (SdfResolution::R128, 16777216),
        (SdfResolution::R256, 134217728),
    ] {
        assert_eq!(r.bytes(), bytes);
    }
}
#[test]
fn closed_and_open_policy() {
    let a = SdfMesh::prepare(&V, &F, SdfResolution::R32, 0.1, OpenMeshPolicy::Reject).unwrap();
    assert!(a.signed);
    assert!(
        SdfMesh::prepare(&V, &F[..3], SdfResolution::R32, 0.1, OpenMeshPolicy::Reject).is_err()
    );
    let b = SdfMesh::prepare(
        &V,
        &F[..3],
        SdfResolution::R32,
        0.1,
        OpenMeshPolicy::UnsignedShell,
    )
    .unwrap();
    assert!(!b.signed);
    assert_ne!(a.key, b.key);
    assert_ne!(
        a.key,
        SdfMesh::prepare(&V, &F, SdfResolution::R64, 0.1, OpenMeshPolicy::Reject)
            .unwrap()
            .key
    );
}
#[test]
fn asset_roundtrip_and_corruption() {
    let m = SdfMesh::prepare(&V, &F, SdfResolution::R32, 0.1, OpenMeshPolicy::Reject).unwrap();
    let a = SdfAsset {
        bounds: m.bounds,
        resolution: m.resolution,
        signed: m.signed,
        key: m.key,
        texels: vec![0; m.resolution.bytes() as usize],
    };
    let mut bytes = a.encode().unwrap();
    let b = SdfAsset::decode(&bytes).unwrap();
    assert_eq!(a.key, b.key);
    assert_eq!(a.texels, b.texels);
    *bytes.last_mut().unwrap() = 1;
    assert!(SdfAsset::decode(&bytes).is_err());
}

#[test]
#[ignore = "requires a physical GPU"]
fn gpu_sparse_bvh_bake_and_dense_fallback() {
    use graphon_deform::sdf::{SdfBaker, SdfContactPipelines};
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("physical GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let baker = pollster::block_on(SdfBaker::new(&device)).expect("BVH bake pipeline");
    let sampler =
        pollster::block_on(SdfContactPipelines::new(&device)).expect("sparse sampling pipelines");
    let mesh = SdfMesh::prepare(&V, &F, SdfResolution::R128, 20.0, OpenMeshPolicy::Reject).unwrap();
    let sparse = baker.bake(&device, &queue, &mesh).expect("sparse bake");
    assert!(
        sparse.resident_bytes() < mesh.resolution.bytes(),
        "sparse atlas must save VRAM"
    );
    let exported = sparse
        .read_asset(&device, &queue)
        .expect("sparse-to-dense export");
    let i = 62 + 128 * (62 + 128 * 62);
    let offset = (i * 8 + 6) as usize;
    let dist = half::f16::from_bits(u16::from_le_bytes(
        exported.texels[offset..offset + 2].try_into().unwrap(),
    ))
    .to_f32();
    assert!(dist < 0.0, "interior SDF must be negative, got {dist}");
    let tiny = SdfMesh::prepare(&V, &F, SdfResolution::R32, 0.1, OpenMeshPolicy::Reject).unwrap();
    let dense = baker
        .bake(&device, &queue, &tiny)
        .expect("dense fallback bake");
    assert_eq!(dense.resident_bytes(), tiny.resolution.bytes());
    let dense_asset = dense.read_asset(&device, &queue).expect("dense export");
    assert_eq!(dense_asset.texels.len() as u64, tiny.resolution.bytes());

    // Verify that both page-table and legacy dense fields can bind to the
    // real simulation ABI and execute collision sampling on a physical GPU.
    use graphon_deform::{
        collision::ContactMaterial,
        gpu::{
            allocator::BufferPool,
            simulation_buffers::{BufferConfig, SimulationBuffers},
        },
        preprocess::{MeshOptions, build_cloth},
        sdf::SdfTransform,
    };
    let prepared = build_cloth(
        &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.]],
        &[[0, 1, 2], [1, 3, 2]],
        &[],
        MeshOptions::default(),
    )
    .unwrap();
    let mut pool = BufferPool::new(&device, &queue, 64 * 1024 * 1024);
    let buffers =
        SimulationBuffers::create(&mut pool, &prepared, BufferConfig::default(), false).unwrap();
    for field in [&sparse, &dense] {
        let bound = sampler.bind(&device, field, &buffers);
        bound
            .update(
                &queue,
                SdfTransform::default(),
                ContactMaterial::default(),
                1.0 / 60.0,
            )
            .unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            sampler.encode_gradient(&mut pass, &bound);
            sampler.encode_projection(&mut pass, &bound);
        }
        queue.submit([encoder.finish()]);
    }
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "unexpected GPU validation error"
    );
}

#[test]
fn shaders_validate() {
    for source in [MESH_TO_SDF, VOXEL_SDF] {
        let module = naga::front::wgsl::parse_str(source).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
}
