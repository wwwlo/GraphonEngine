//! Mixed sphere/OBB BVH fixture: exact range, nearest hit, material and normal.
use wgpu::{util::DeviceExt, Device, Queue};

const TEST: &str = r#"
@group(1) @binding(10) var<storage, read_write> results: array<vec4f, 8>;
@compute @workgroup_size(1)
fn test_proxy() {
    let ro = vec3f(0.0, 0.0, 0.0);
    let forward = vec3f(1.0, 0.0, 0.0);
    let box_hit = hit_proxies_bounded(ro, forward, 2.5);
    results[0] = vec4f(box_hit.t, box_hit.n);
    results[1] = vec4f(box_hit.albedo, f32(box_hit.id));
    let sphere = hit_proxies_bounded(ro, -forward, 2.0);
    results[2] = vec4f(sphere.t, sphere.n);
    results[3] = vec4f(sphere.albedo, f32(sphere.id));
    let miss_box = hit_proxies_bounded(ro, forward, 2.49);
    let miss_sphere = hit_proxies_bounded(ro, -forward, 1.99);
    let miss_node = hit_proxies_bounded(vec3f(10.0,0.0,0.0), -forward, 1.0);
    let legacy = hit_proxies(ro, forward);
    results[4] = vec4f(miss_box.t, miss_sphere.t, miss_node.t, legacy.t);
    // Start left of both shapes: nearest is the sphere, not the box.
    let nearest = hit_proxies_bounded(vec3f(-5.0,0.0,0.0), forward, 20.0);
    results[5] = vec4f(nearest.t, f32(nearest.id), nearest.emissive.rg);
    let receiver = vec3f(-1.0,3.0,0.0);
    let thin = hit_proxies_bounded(receiver, forward, 2.0);
    results[6] = vec4f(thin.t, thin.n);
    results[7] = vec4f(f32(thin.id), select(0.0,1.0,proxy_visible(receiver,forward,2.0)),
        select(0.0,1.0,proxy_visible(receiver,forward,0.9)),
        hit_proxies_bounded(receiver,forward,0.9).t);
}
"#;

pub(super) fn fixture(device: &Device, queue: &Queue) {
    // Leaf with sphere, unit box and 6 cm thin divider; global IDs 0,1,2.
    // The box inverse transform translates x by -3, unit dimensions.
    let data: [[f32; 4]; 23] = [
        [1.0, 2.0, 1.0, 14.0],
        [-3.0, 0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [-3.0, 0.0, 0.0, 1.0],
        [1.0 / 0.06, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, -3.0, 0.0, 1.0],
        [-4.0, -1.0, -1.0, -1.0],
        [3.5, 3.5, 1.0, 3.0],
        [0.0, 1.0, 2.0, 0.0],
        [0.0; 4],
        [0.2, 0.3, 0.4, 0.0],
        [0.6, 0.7, 0.0, 0.0],
        [0.0; 4],
        [0.8, 0.1, 0.2, 0.0],
        [0.0; 4],
        [0.0; 4],
        [0.75, 0.75, 0.75, 0.0],
        [0.0; 4],
        [0.0; 4],
    ];
    let bytes: Vec<u8> = data
        .into_iter()
        .flatten()
        .flat_map(f32::to_ne_bytes)
        .collect();
    let proxies = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("mixed proxy fixture"),
        contents: &bytes,
        usage: wgpu::BufferUsages::STORAGE,
    });
    let source = [
        // The fixture manually strips #import lines; common requires
        // these pure functions for its packed blue-noise helpers.
        include_str!("../../../../../shaders/alpha_hash.wgsl"),
        include_str!("../../../../../shaders/common.wgsl"),
        include_str!("../../../../../shaders/proxies.wgsl"),
        include_str!("../../../../../shaders/proxy_shading.wgsl"),
        TEST,
    ]
    .join("\n")
    .lines()
    .filter(|l| !l.trim_start().starts_with("#import"))
    .collect::<Vec<_>>()
    .join("\n");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("bounded proxy fixture"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("bounded proxy tests"),
        layout: None,
        module: &module,
        entry_point: Some("test_proxy"),
        compilation_options: Default::default(),
        cache: None,
    });
    const SIZE: u64 = 8 * 16;
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("proxy results"),
        size: SIZE,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("proxy readback"),
        size: SIZE,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let empty = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("empty frame group"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("proxy fixture group"),
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 9,
                resource: proxies.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &empty, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, SIZE);
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = readback.slice(..).get_mapped_range().unwrap();
    let expected = [
        [2.5, -1.0, 0.0, 0.0],
        [0.8, 0.1, 0.2, 1.0],
        [2.0, 1.0, 0.0, 0.0],
        [0.2, 0.3, 0.4, 0.0],
        [-1.0, -1.0, -1.0, 2.5],
        [1.0, 0.0, 0.6, 0.7],
        [0.97, -1.0, 0.0, 0.0],
        [2.0, 1.0, 0.0, -1.0],
    ];
    for (i, (lane, want)) in mapped.chunks_exact(16).zip(expected).enumerate() {
        let actual: Vec<f32> = lane
            .chunks_exact(4)
            .map(|b| f32::from_ne_bytes(b.try_into().unwrap()))
            .collect();
        assert!(
            actual
                .iter()
                .zip(want)
                .all(|(a, b)| a.is_finite() && (*a - b).abs() < 1e-5),
            "proxy case {i}: {actual:?} != {want:?}"
        );
    }
    drop(mapped);
    readback.unmap();
    println!("Bounded proxy range / mixed primitive normal / thin wall / legacy parity: 8/8 PASS");
}
