use graphon_deform::sdf::{
    OpenMeshPolicy, SdfAsset, SdfMesh, SdfResolution, MESH_TO_SDF, VOXEL_SDF,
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
        preprocess::{build_cloth, MeshOptions},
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
    // A vertex moves all the way through the tetrahedron. Both endpoints are
    // outside: this only stops on the entrance face if binding 3 is correct.
    // The pinned vertex and a parallel miss provide exact negative controls.
    let bound = sampler.bind(&device, &dense, &buffers);
    for speed in [0.0, 1.2] {
        let transform = SdfTransform {
            linear_velocity: glam::Vec3::new(speed, 0., 0.),
            ..Default::default()
        };
        bound
            .update(&queue, transform, ContactMaterial::default(), 1.0 / 60.)
            .unwrap();
        let previous = [
            [-0.4f32, 0.2, 0.2, 1.],
            [-0.4, 0.2, 0.2, 1.],
            [-0.4, 1.5, 0.2, 1.],
            [-0.4, 0.58, 0.58, 1.],
        ];
        let candidate = previous.map(|p| [1.2f32, p[1], p[2], p[3]]);
        let out = swept_positions(
            &device, &queue, &sampler, &bound, &buffers, previous, candidate,
        );
        let x = -0.012 + speed / 60.;
        println!(
            "swept SDF: moving={speed}, x={} expected={x}, pinned/miss/grazing={}/{}/{}",
            out[0][0], out[1][0], out[2][0], out[3][0]
        );
        assert!(
            (out[0][0] - x).abs() < 0.005,
            "SDF sweep missed entry face: {:?}",
            out[0]
        );
        assert_eq!(out[1..], candidate[1..]);
    }
    bound
        .update(
            &queue,
            SdfTransform::default(),
            ContactMaterial::default(),
            1.0 / 60.,
        )
        .unwrap();
    let started = [[0.15f32, 0.2, 0.2, 1.]; 4];
    let ended = [[0.10f32, 0.2, 0.2, 1.]; 4];
    let out = swept_positions(&device, &queue, &sampler, &bound, &buffers, started, ended);
    println!(
        "initial overlap corrected x={}, pinned={}",
        out[0][0], out[1][0]
    );
    assert!((out[0][0] + 0.012).abs() < 0.005);
    assert_eq!(out[1], ended[1]);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    if let Some(error) = pollster::block_on(scope.pop()) {
        panic!("GPU validation: {error}");
    }
}

fn swept_positions(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    sampler: &graphon_deform::sdf::SdfContactPipelines,
    bound: &graphon_deform::sdf::BoundSdfContact,
    buffers: &graphon_deform::gpu::simulation_buffers::SimulationBuffers,
    previous: [[f32; 4]; 4],
    candidate: [[f32; 4]; 4],
) -> [[f32; 4]; 4] {
    let velocity = [[0f32; 4], [0., 0., 0., 1.], [0.; 4], [0.; 4]];
    for (name, data) in [
        ("pos_curr", &previous),
        ("candidate", &candidate),
        ("vel_curr", &velocity),
    ] {
        queue.write_buffer(buffers.get(name), 0, bytemuck::cast_slice(data));
    }
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("swept SDF contact result"),
        size: 64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        sampler.encode_projection(&mut pass, bound);
    }
    enc.copy_buffer_to_buffer(buffers.get("candidate"), 0, &staging, 0, 64);
    queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let result = slice.get_mapped_range().unwrap();
    let out: &[[f32; 4]] = bytemuck::cast_slice(&result);
    let out = out.try_into().unwrap();
    drop(result);
    staging.unmap();
    out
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
