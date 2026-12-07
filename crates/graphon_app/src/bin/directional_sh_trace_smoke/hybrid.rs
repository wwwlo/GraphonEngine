//! Stage-7 GPU checks of the real APV sampler and hybrid blend.
//! Coefficients are synthetic analytic fields, not CPU approximations.
use glam::Vec3;
use graphon_render::probe::{
    ProbeVolumeData, PROBE_META_FLOATS, PROBE_TABLE_BYTES, SH_FLOATS_PER_PROBE,
};
use std::sync::Arc;
use wgpu::util::DeviceExt;
use wgpu::{Device, Queue};

const TEST: &str = r#"
@group(3) @binding(2) var<storage, read_write> results: array<vec4f, 20>;
fn sample(i: u32, p: vec3f, n: vec3f) {
    let v = hybrid_probe_sample(p, n);
    results[i] = vec4f(v.irradiance, v.coverage);
}
fn blend(i: u32, d: GiShResolve, p: vec3f) {
    results[i] = vec4f(gi_sh_hybrid(d, p, vec3f(0,0,1), vec3f(1,2,3)), 1.0);
}
@compute @workgroup_size(1)
fn cs_test() {
    let n = vec3f(0,0,1);
    let p = vec3f(1,2,2);
    let edge = vec3f(0.25,2,2);
    let outside = vec3f(-1,2,2);
    let black = vec3f(12,2,2);
    let d = GiShResolve(vec3f(8,2,1), true, 0.25);
    let missing = GiShResolve(vec3f(0), false, 0.0);
    sample(0u, p, n);
    sample(1u, vec3f(5,2,2), n);
    sample(2u, vec3f(3,2,2), n);
    sample(3u, vec3f(2.5,2,2), n);
    sample(4u, edge, n);
    sample(5u, vec3f(0,2,2), n);
    sample(6u, vec3f(5,2,2), vec3f(1,0,0));
    sample(7u, black, n);
    sample(8u, vec3f(22,2,2), n);
    blend(9u, d, p);
    blend(10u, missing, p);
    blend(11u, GiShResolve(d.irradiance,true,1.0), p);
    blend(12u, GiShResolve(vec3f(0),true,1.0), p);
    blend(13u, missing, black);
    blend(14u, d, outside);
    blend(15u, missing, outside);
    blend(16u, missing, edge);
    blend(17u, d, edge);
    blend(18u, GiShResolve(vec3f(3,0,0),true,0.25), p);
    let e = gi_sh_hybrid(missing, p, n, vec3f(0));
    results[19] = vec4f(gi_sh_diffuse(e, vec3f(1),0.0,1.0),1.0);
}
"#;

pub(super) fn constant_volume(
    origin: [f32; 3],
    spacing: [f32; 3],
    dims: [u32; 3],
    e: Vec3,
) -> Arc<ProbeVolumeData> {
    let count = dims.into_iter().map(|d| d as usize).product();
    let mut sh = vec![0.0; count * SH_FLOATS_PER_PROBE];
    let l00 = e / (4.0 * std::f32::consts::PI * 0.282095);
    for band in sh.chunks_exact_mut(SH_FLOATS_PER_PROBE) {
        band[..3].copy_from_slice(&l00.to_array());
    }
    let mut pos = Vec::with_capacity(count);
    for z in 0..dims[2] {
        for y in 0..dims[1] {
            for x in 0..dims[0] {
                pos.push(std::array::from_fn(|i| {
                    origin[i] + spacing[i] * [x, y, z][i] as f32
                }));
            }
        }
    }
    Arc::new(ProbeVolumeData {
        dims,
        origin,
        spacing,
        sh,
        pos,
        valid: vec![true; count],
    })
}

fn bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

pub(super) fn fixture(device: &Device, queue: &Queue) {
    let mut a = constant_volume([0.; 3], [4.; 3], [2; 3], Vec3::new(2., 0., 0.));
    let a_data = Arc::get_mut(&mut a).unwrap();
    // L00 red is linear across the x axis: E=2+x.
    for (i, band) in a_data.sh.chunks_exact_mut(SH_FLOATS_PER_PROBE).enumerate() {
        if i % 2 == 1 {
            band[0] *= 3.0;
        }
    }
    let mut b = constant_volume([2., 0., 0.], [4.; 3], [2; 3], Vec3::new(0., 4., 0.));
    // Blue L20: E(z)=1, E(x)=-0.5. Retain the APV L2 band.
    for band in Arc::get_mut(&mut b)
        .unwrap()
        .sh
        .chunks_exact_mut(SH_FLOATS_PER_PROBE)
    {
        band[20] = 1.0 / (4.0 * std::f32::consts::PI * 0.315392 * 2.0);
    }
    let c = constant_volume([10., 0., 0.], [4.; 3], [2; 3], Vec3::ZERO);
    let d = constant_volume([20., 0., 0.], [4.; 3], [2; 3], Vec3::splat(f32::NAN));
    let mut meta = vec![0.0; PROBE_TABLE_BYTES / 4];
    let mut atlas = Vec::new();
    meta[0] = 4.0;
    for (i, volume) in [a, b, c, d].iter().enumerate() {
        let base = 4 + i * PROBE_META_FLOATS;
        meta[base..base + 3].copy_from_slice(&volume.dims.map(|v| v as f32));
        meta[base + 3] = 1.0;
        meta[base + 4..base + 7].copy_from_slice(&volume.origin);
        meta[base + 8..base + 11].copy_from_slice(&volume.spacing);
        meta[base + 12] = (atlas.len() / SH_FLOATS_PER_PROBE) as f32;
        atlas.extend_from_slice(&volume.sh);
    }
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("hybrid fixture APV table"),
        contents: &bytes(&meta),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let storage = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("hybrid fixture SH atlas"),
        contents: &bytes(&atlas),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let source = [
        // The fixture manually strips #import lines, so include common's
        // pure alpha-dither helpers explicitly before dependent definitions.
        include_str!("../../../../../shaders/alpha_hash.wgsl"),
        include_str!("../../../../../shaders/common.wgsl"),
        include_str!("../../../../../shaders/spherical_harmonics.wgsl"),
        include_str!("../../../../../shaders/gi_sh_mrt.wgsl"),
        include_str!("../../../../../shaders/gi_sh_gather.wgsl"),
        include_str!("../../../../../shaders/gi_sh_resolve.wgsl"),
        include_str!("../../../../../shaders/probe_sampling.wgsl"),
        include_str!("../../../../../shaders/gi_sh_hybrid.wgsl"),
        TEST,
    ]
    .join("\n")
    .lines()
    .filter(|l| !l.trim_start().starts_with("#import"))
    .collect::<Vec<_>>()
    .join("\n");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("hybrid fixture WGSL"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("hybrid fixture pipeline"),
        layout: None,
        module: &module,
        entry_point: Some("cs_test"),
        compilation_options: Default::default(),
        cache: None,
    });
    const SIZE: u64 = 20 * 16;
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hybrid results"),
        size: SIZE,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hybrid readback"),
        size: SIZE,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("hybrid fixture group"),
        layout: &pipeline.get_bind_group_layout(3),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: storage.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let empty = [0, 1, 2].map(|i| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("hybrid fixture empty group"),
            layout: &pipeline.get_bind_group_layout(i),
            entries: &[],
        })
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        for (i, g) in empty.iter().enumerate() {
            pass.set_bind_group(i as u32, g, &[]);
        }
        pass.set_bind_group(3, &group, &[]);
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
    let data = readback.slice(..).get_mapped_range().unwrap();
    let want = [
        ("trilinear APV E", [3., 0., 0., 1.]),
        ("unique second volume / L2", [0., 4., 1., 1.]),
        ("equal overlap", [2.5, 2., 0.5, 1.]),
        ("weighted overlap", [3., 4. / 3., 1. / 3., 1.]),
        ("outer edge coverage", [2.25, 0., 0., 0.25]),
        ("zero coverage at boundary", [0.; 4]),
        ("APV final normal / signed L2", [0., 4., -0.5, 1.]),
        ("valid black APV", [0., 0., 0., 1.]),
        ("nonfinite APV rejected", [0.; 4]),
        ("confidence-weighted hybrid", [4.25, 0.5, 0.25, 1.]),
        ("APV-only fallback", [3., 0., 0., 1.]),
        ("converged dynamic", [8., 2., 1., 1.]),
        ("valid black dynamic", [0., 0., 0., 1.]),
        ("black APV fallback", [0., 0., 0., 1.]),
        ("outside dynamic unchanged", [8., 2., 1., 1.]),
        ("outside no dynamic / hemi", [1., 2., 3., 1.]),
        ("hemi-to-APV edge fade", [1.3125, 1.5, 2.25, 1.]),
        ("dynamic-to-APV edge fade", [6.921875, 1.625, 0.8125, 1.]),
        ("equal fields / no double count", [3., 0., 0., 1.]),
        (
            "APV E divided by pi once",
            [2.88 / std::f32::consts::PI, 0., 0., 1.],
        ),
    ];
    for (i, (name, expected)) in want.iter().enumerate() {
        let actual: [f32; 4] = std::array::from_fn(|j| {
            f32::from_ne_bytes(data[i * 16 + j * 4..i * 16 + j * 4 + 4].try_into().unwrap())
        });
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, b)| a.is_finite() && (a - b).abs() < 0.0001),
            "{name}: actual={actual:?}, expected={expected:?}"
        );
        println!("hybrid {name}: PASS");
    }
    drop(data);
    readback.unmap();
    println!("Directional SH hybrid numeric GPU: 20/20 passed");
}
