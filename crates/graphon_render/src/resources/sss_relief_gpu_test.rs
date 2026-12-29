use wgpu::*;

// Exercise the real material packing and deferred decoder, including clear
// and legacy profiles. Compare to an independent CPU input ramp/readback.
#[test]
#[ignore = "hardware Vulkan GPU readback"]
fn spom_relief_profile_gpu_roundtrip() {
    const COUNT: usize = 1025;
    let src = crate::resources::resolve_imports(
        r#"#import "common.wgsl"
@group(0) @binding(1) var<storage, read_write> readout: array<vec4u>;
@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&readout) { return; }
    let v = f32(id.x) / 1024.0;
    let old = pack_sss_profile(.5, vec3f(.25,.5,.75), .125, 1.75, vec3f(2,7,128));
    let packed = with_relief_visibility(old, v);
    let s = unpack_sss_profile(packed, 0.0);
    let preserved = all(packed.xyz == old.xyz) && (packed.w & 0xffffu) == (old.w & 0xffffu)
        && s.custom_diffuse.b == 128.0 && s.thickness == 1.75;
    let legacy = sss_profile_relief_visibility(old) == 1.0
        && sss_profile_relief_visibility(vec4u(0u)) == 1.0;
    readout[id.x] = vec4u(bitcast<u32>(sss_profile_relief_visibility(packed)),
        u32(preserved), u32(legacy), u32(all(packed == old)));
}
"#,
    );
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("hardware Vulkan adapter");
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("directional relief profile test"),
        source: ShaderSource::Wgsl(src.into()),
    });
    let pipe = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("cs_main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let size = (COUNT * 16) as u64;
    let create_buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = create_buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let readback = create_buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &[BindGroupEntry {
            binding: 1,
            resource: output.as_entire_binding(),
        }],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups((COUNT as u32).div_ceil(64), 1, 1);
    }
    enc.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    let slice = readback.slice(..);
    slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = slice.get_mapped_range().unwrap();
    for (i, &[bits, preserved, legacy, unchanged]) in bytemuck::cast_slice::<u8, [u32; 4]>(&bytes)
        .iter()
        .enumerate()
    {
        let expected = i as f32 / 1024.0;
        // Half-precision in [2,3] has a 1/512 quantum.
        assert!((f32::from_bits(bits) - expected).abs() <= 1.0 / 1024.0);
        assert_eq!(
            (preserved, legacy, unchanged),
            (1, 1, u32::from(i + 1 == COUNT))
        );
    }
}
