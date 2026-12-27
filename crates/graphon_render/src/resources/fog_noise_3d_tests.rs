use wgpu::*;

// Each lane is a different position; each write is from the actual scatter shader's
// noise library, not a Rust mirror. Follow a 3-axis polyline spanning negative cells.
const SAMPLES: usize = 96;
const KERNEL: &str = r#"
@group(0) @binding(0) var<storage,read_write> out_data: array<vec4f>;
@compute @workgroup_size(32)
fn cs_noise_probe(@builtin(global_invocation_id) id: vec3u) {
    let axis = id.x / 32u;
    let t = f32(id.x % 32u) * 0.25 - 4.0;
    var p = vec3f(2.5,-1.25,3.75);
    p[axis] += t;
    let wind = vec2f(2.,-3.);
    out_data[id.x] = vec4f(
        fog_volume_noise(p, wind, 0., 0.5, 0.),
        fog_volume_noise(p+vec3f(4.,0.,-6.), wind, 2., 0.5, 0.),
        fog_volume_noise(p+vec3f(8192.,0.,0.), wind, 0., 0.5, 0.),
        fog_volume_noise(p, wind, 0., 0.5, 4.)
    );
}
"#;

#[test]
#[ignore = "requires an actual Vulkan GPU"]
fn fog_noise_3d_is_coherent_periodic_and_advects_in_metres_gpu() {
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let instance = Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("Vulkan adapter");
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    let source = super::resolve_imports(&format!("#import \"fog_noise_3d.wgsl\"\n{KERNEL}"));
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("fog density 3D noise acceptance"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("cs_noise_probe"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bytes = SAMPLES as u64 * 16;
    let buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size: bytes,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let readback = buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[BindGroupEntry {
            binding: 0,
            resource: output.as_entire_binding(),
        }],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(3, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, bytes);
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |v| tx.send(v).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = slice.get_mapped_range().unwrap();
    let samples: &[[f32; 4]] = bytemuck::cast_slice(&data);
    for (axis, line) in samples.chunks_exact(32).enumerate() {
        let (mut min, mut max) = (1.0_f32, 0.0_f32);
        for &[base, advected, periodic, filtered] in line {
            assert!((0.0..=1.0).contains(&base));
            assert!((base - advected).abs() < 2e-6 && (base - periodic).abs() < 2e-6);
            assert_eq!(filtered, 0.5);
            min = min.min(base);
            max = max.max(base);
        }
        let largest_step = line
            .windows(2)
            .map(|w| (w[1][0] - w[0][0]).abs())
            .fold(0., f32::max);
        assert!(
            max - min > 0.08 && largest_step < 0.24,
            "axis {axis}: {min}..{max}, step {largest_step}"
        );
        println!(
            "fog noise axis {axis}: {min:.4}..{max:.4}, max quarter-metre step {largest_step:.4}"
        );
    }
}
