//! Run the production phase on a physical GPU; compare angular integrals with
//! normalization and first-moment identities, not another implementation of HG.
use wgpu::*;

#[test]
#[ignore = "requires hardware Vulkan"]
fn fog_hg_phase_normalization_and_moment_gpu() {
    const N: usize = 32768;
    const G: [f64; 7] = [-0.95, -0.75, -0.2, 0., 0.2, 0.75, 0.95];
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    let source = format!(
        r#"{}
@group(0) @binding(0) var<storage, read_write> probe: array<vec2f>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {{
    let g = array<f32,7>(-0.95,-0.75,-0.2,0.,0.2,0.75,0.95)[id.y];
    let mu = -1.0 + 2.0 * (f32(id.x) + 0.5) / {N}.0;
    probe[id.y * {N}u + id.x] = vec2f(hg_phase(mu, g), fog_phase_history_confidence(mu+1.,g));
}}"#,
        include_str!("../../../../../shaders/fog_phase.wgsl")
    );
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("fog phase conformance"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let size = (N * G.len() * 8) as u64;
    let buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let out = buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let read = buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST);
    let bg = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[BindGroupEntry {
            binding: 0,
            resource: out.as_entire_binding(),
        }],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups((N / 64) as u32, G.len() as u32, 1);
    }
    enc.copy_buffer_to_buffer(&out, 0, &read, 0, Some(size));
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = read.slice(..).get_mapped_range().unwrap();
    for (row, g) in bytes.chunks_exact(N * 8).zip(G) {
        let mut integral = 0.;
        let mut moment = 0.;
        for (i, b) in row.chunks_exact(8).enumerate() {
            let p = f32::from_le_bytes(b[0..4].try_into().unwrap()) as f64;
            let history = f32::from_le_bytes(b[4..8].try_into().unwrap());
            let mu = -1. + 2. * (i as f64 + 0.5) / N as f64;
            assert!(p.is_finite() && p > 0.);
            assert!((0. ..=1.).contains(&history));
            if g == 0. {
                assert!((p - 0.25 / std::f64::consts::PI).abs() < 1e-8);
                assert_eq!(history, 1.);
            } else if i == 0 {
                assert_eq!(history, 1.);
            } else if i == N - 1 {
                assert_eq!(history, 0.);
            }
            integral += p;
            moment += p * mu;
        }
        let solid_angle = 4. * std::f64::consts::PI / N as f64;
        integral *= solid_angle;
        moment *= solid_angle;
        println!("g={g:+.2} GPU integral={integral:.8} mean_cos={moment:.8}");
        assert!((1. - integral).abs() < 1.1e-4);
        assert!((g - moment).abs() < 1.1e-4);
    }
}
