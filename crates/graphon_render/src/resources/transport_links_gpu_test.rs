//! Hardware proof for the actual publication and confirmation shaders, not a CPU replica.
use super::*;

#[path = "adaptive_gi_gpu_test.rs"]
mod adaptive;

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn transport_hash_collision_stale_and_material_rejection_gpu() {
    let mut init = wgpu::InstanceDescriptor::new_without_display_handle();
    init.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(init);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();

    let size = (8, 8);
    let total = capacity(size, u64::MAX, true);
    let raw = device.create_buffer(&BufferDescriptor {
        label: Some("two colliding transport records"),
        size: total,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let publisher = Publisher::new(&device, &raw, size).unwrap();
    let mut rows = vec![[0.0f32; 4]; (total / 16) as usize];
    rows[64] = [0.0, 0.0, 1.0, 0.0];
    // These identities differ only in high bits and hash to bucket zero for cell zero.
    // The highest source slot wins deterministically even under dispatch contention.
    for (slot, high_word) in [(0usize, 1_412_567_058u32), (3, 1_413_419_026)] {
        let rec = 65 + slot * 7;
        let id = [305_419_896u32, high_word, 77];
        rows[rec] = [0.0, -0.01, -1.0, 1.0];
        rows[rec + 1] = [0.0, 1.0, 0.0, 0.0];
        rows[rec + 2] = [0.0, 0.0, 1.0, 0.0];
        rows[rec + 3] = [0.2, 0.3, 0.4, 1.0];
        for i in 0..3 {
            rows[rec + 4][i] = (id[i] & 65535) as f32;
            rows[rec + 5][i] = (id[i] >> 16) as f32;
        }
        rows[rec + 4][3] = 0.5;
        rows[rec + 5][3] = 1.0;
        rows[rec + 6] = [0.5, 0.5, 0.5, 0.0];
    }
    let bytes: Vec<u8> = rows
        .into_iter()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect();
    queue.write_buffer(&raw, 0, &bytes);
    let src = crate::resources::resolve_ray_source(
        include_str!("../../../../shaders/pathtrace.wgsl"),
        false,
    ) + r#"
fn collision_probe(id_high: u32, stamp:u32, color:f32, point:vec3f) -> f32 {
    var c: TransportContact;
    c.lookup=true; c.t=1.0; c.dims=vec2u(8u); c.stamp=stamp;
    c.direction=vec3f(0.0,0.0,1.0); c.normal=vec3f(0.0,1.0,0.0);
    c.albedo=vec3f(color); c.identity=vec3u(305419896u,id_high,77u);
    return select(0.0,1.0,transport_confirm(&c,point));
}
@compute @workgroup_size(1)
fn collision_check() {
    pt_sample[0] = vec4f(collision_probe(1413419026u,1u,0.5,vec3f(0.0)),
        collision_probe(1412567058u,1u,0.5,vec3f(0.0)),
        collision_probe(1413419026u,3u,0.5,vec3f(0.0)),
        collision_probe(1413419026u,1u,0.9,vec3f(0.0)));
    pt_sample[1] = vec4f(collision_probe(1413419026u,1u,0.5,vec3f(0.375,0.0,0.0)));
}
"#;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("transport collision proof"),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let empty_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[],
    });
    let arena_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let test_layout = crate::resources::frame_init::pipeline_layout(
        &device,
        &[Some(&empty_layout), Some(&arena_layout)],
    );
    let confirm = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: Some(&test_layout),
        module: &module,
        entry_point: Some("collision_check"),
        compilation_options: Default::default(),
        cache: None,
    });
    let empty = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &empty_layout,
        entries: &[],
    });
    let data = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &arena_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 6,
            resource: raw.as_entire_binding(),
        }],
    });
    let staging = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 32,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.clear_buffer(&raw, publisher.start, Some(publisher.bank_bytes));
    {
        let mut p = enc.begin_compute_pass(&Default::default());
        p.set_pipeline(&publisher.pipeline);
        p.set_bind_group(0, &publisher.group, &[]);
        p.dispatch_workgroups(1, 1, 1);
    }
    {
        let mut p = enc.begin_compute_pass(&Default::default());
        p.set_pipeline(&confirm);
        p.set_bind_group(0, &empty, &[]);
        p.set_bind_group(1, &data, &[]);
        p.dispatch_workgroups(1, 1, 1);
    }
    enc.copy_buffer_to_buffer(&raw, 0, &staging, 0, 32);
    queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let values: Vec<_> = slice
        .get_mapped_range()
        .unwrap()
        .chunks_exact(4)
        .map(|w| f32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    assert_eq!(values, [1.,0.,0.,0.,0.,0.,0.,0.],
        "winner accepted; colliding same-low-ID, stale bank, changed material & wrong cell rejected");
    staging.unmap();
}
