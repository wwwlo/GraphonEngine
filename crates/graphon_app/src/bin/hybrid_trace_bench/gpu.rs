use wgpu::{BufferUsages as B, *};
pub fn mapped(device: &Device, buffer: &Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    data
}

// Explicit QA capture only; never use alongside timing measurements.
pub fn read_prefix(d: &Device, q: &Queue, src: &Buffer, size: u64) -> Vec<u8> {
    let dst = d.create_buffer(&BufferDescriptor {
        label: Some("GI telemetry staging"),
        size,
        usage: B::MAP_READ | B::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(src, 0, &dst, 0, size);
    q.submit([enc.finish()]);
    mapped(d, &dst)
}

pub fn marker(device: &Device, set: &QuerySet, slot: u32, input: bool) -> CommandBuffer {
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let _pass = enc.begin_compute_pass(&ComputePassDescriptor {
            label: Some("benchmark outside full frame"),
            timestamp_writes: Some(ComputePassTimestampWrites {
                query_set: set,
                beginning_of_pass_write_index: (!input).then_some(slot),
                end_of_pass_write_index: input.then_some(slot),
            }),
        });
    }
    enc.finish()
}

pub fn gpu() -> (Device, Queue, AdapterInfo) {
    // Match the desktop window's validation policy, including user diagnostics.
    let mut desc = InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = Backends::VULKAN;
    desc.flags.set(
        InstanceFlags::VALIDATION_INDIRECT_CALL,
        graphon_runtime_config::Key::ValidateIndirect.enabled(),
    );
    println!("instance_flags={:?}", desc.flags);
    let instance = Instance::new(desc);
    let a = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(
        a.get_info().device_type,
        DeviceType::Cpu,
        "hardware adapter required"
    );
    let f = a.features();
    assert!(f.contains(Features::TIMESTAMP_QUERY));
    let mut required = Features::TIMESTAMP_QUERY
        | graphon_gfx::hybrid_refraction_features(&a)
        | (f & (Features::TIMESTAMP_QUERY_INSIDE_PASSES
            | Features::SHADER_F16
            | Features::SUBGROUP
            | Features::RG11B10UFLOAT_RENDERABLE
            | Features::TEXTURE_COMPRESSION_BC
            | Features::TEXTURE_FORMAT_16BIT_NORM));
    let native = Features::TEXTURE_BINDING_ARRAY
        | Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
    if f.contains(native)
        && a.limits().max_binding_array_elements_per_shader_stage >= 8
        && a.limits().max_sampled_textures_per_shader_stage >= 48
    {
        required |= native;
    }
    graphon_render::passes::gbuffer::init_light_buffer_format(
        graphon_gfx::pick_light_buffer_format(&a),
    );
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        label: Some("SSRTGI Cornell A/B"),
        required_features: required,
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    (d, q, a.get_info())
}
