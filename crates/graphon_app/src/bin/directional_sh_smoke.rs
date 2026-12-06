//! Numeric GPU smoke for the Directional SH GI math (stage 1).
//! Run: cargo run -p graphon_app --bin directional_sh_smoke

use std::f32::consts::PI;

use glam::Vec3;

const SHADER: &str = concat!(
    include_str!("../../../../shaders/spherical_harmonics.wgsl"),
    "\n",
    include_str!("../../../../shaders/gi_sh_sampling.wgsl"),
    "\n",
    include_str!("../../../graphon_render/tests/directional_sh_test.wgsl"),
);
const RESULT_COUNT: usize = 14;
const BUFFER_SIZE: u64 = (RESULT_COUNT * 16) as u64;

fn main() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("GPU adapter required for directional SH smoke");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("directional SH smoke"),
        ..Default::default()
    }))
    .expect("request GPU device");

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("directional SH test WGSL"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("directional SH test pipeline"),
        layout: None,
        module: &module,
        entry_point: Some("cs_test"),
        compilation_options: Default::default(),
        cache: None,
    });
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("SH results"),
        size: BUFFER_SIZE,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("SH readback"),
        size: BUFFER_SIZE,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("SH test group"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: output.as_entire_binding(),
        }],
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("SH smoke encoder"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, BUFFER_SIZE);
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("GPU poll");
    rx.recv().expect("map callback").expect("map readback");
    let data = readback.slice(..).get_mapped_range().expect("mapped range");

    let color = Vec3::new(1.0, 0.5, 2.0);
    let n = Vec3::new(1.0, 2.0, 3.0).normalize();
    // Independent reference: exact Lambertian result for constant/linear
    // incident radiance, and the legacy probe_sh2_eval basis and scale.
    let basis = [
        0.282095,
        0.488603 * n.y,
        0.488603 * n.z,
        0.488603 * n.x,
        1.092548 * n.x * n.y,
        1.092548 * n.y * n.z,
        0.315392 * (3.0 * n.z * n.z - 1.0),
        1.092548 * n.x * n.z,
        0.546274 * (n.x * n.x - n.y * n.y),
    ];
    let legacy_eval = |count: usize| {
        basis[..count]
            .iter()
            .enumerate()
            .fold(Vec3::ZERO, |acc, (i, y)| {
                acc + color * ((i as f32 - 3.0) * 0.03 * y)
            })
            * (4.0 * PI)
    };
    let apv_l1 = legacy_eval(4);
    let expected = [
        ("constant radiance", color * PI),
        ("linear +X", color * (PI + 2.0 * PI / 3.0 * 0.2)),
        ("linear -Y", color * (PI - 2.0 * PI / 3.0 * 0.3)),
        ("linear +Z", color * (PI + 2.0 * PI / 3.0 * 0.4)),
        ("signed hemisphere PDF", color * (-0.488603 * 2.0 * PI)),
        ("zero PDF", Vec3::ZERO),
        ("APV L2 compatibility", legacy_eval(9)),
        ("APV L2 to L1", apv_l1),
        ("linear SH blend", (color * PI).lerp(apv_l1, 0.25)),
        ("unclamped evaluation", color * -0.282095),
        ("mixture PDF moments", Vec3::new(2.0, 1.0, 2.0 / 3.0)),
        ("mixture basis and PDF", Vec3::ZERO),
        ("hemisphere Lambert", color),
        ("opposite hemisphere Lambert", Vec3::ZERO),
    ];
    for (i, (name, expected)) in expected.into_iter().enumerate() {
        let lane = &data[i * 16..(i + 1) * 16];
        let f = |offset: usize| f32::from_ne_bytes(lane[offset..offset + 4].try_into().unwrap());
        let actual = Vec3::new(f(0), f(4), f(8));
        let error = (actual - expected).abs().max_element();
        assert!(
            actual.is_finite() && error < 1e-4,
            "{name}: actual {actual:?}, expected {expected:?}, error {error}"
        );
        println!("{name}: PASS (error {error:.6})");
    }
    drop(data);
    readback.unmap();
    println!("Directional SH GPU smoke: {RESULT_COUNT}/{RESULT_COUNT} passed");
}
