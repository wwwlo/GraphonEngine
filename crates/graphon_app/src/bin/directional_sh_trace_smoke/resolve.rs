//! Numeric tests of the production stage-6 reconstruction and diffuse BRDF.
use super::{coefficients, half_bits, upload};
use glam::Vec3;
use wgpu::{Device, Queue};

const TEST: &str = r#"
@group(2) @binding(7) var<storage, read_write> results: array<vec4f, 15>;
fn save(i: u32, r: GiShResolve) {
    results[i] = vec4f(r.irradiance, select(0.0, 1.0, r.valid));
}
@compute @workgroup_size(1)
fn cs_test() {
    let n = vec3f(0,0,1);
    let uv = vec2f(0.5);
    save(0u, gi_sh_reconstruct(uv, 3.0, n, 17u, false));
    save(1u, gi_sh_reconstruct(uv, 3.0, vec3f(0.6,0,0.8), 17u, false));
    save(2u, gi_sh_reconstruct(vec2f(0.25), 3.0, n, 17u, true));
    save(3u, gi_sh_reconstruct(uv, 3.0, n, 42u, false));
    save(4u, gi_sh_reconstruct(uv, 8.0, vec3f(1,0,0), 42u, false));
    save(5u, gi_sh_reconstruct(uv, 3.0, n, 99u, false));
    save(6u, gi_sh_reconstruct(uv, 20.0, n, 17u, false));
    save(7u, gi_sh_reconstruct(uv, 3.0, -n, 17u, false));
    save(8u, gi_sh_reconstruct(vec2f(0.0), 3.0, n, 17u, false));
    let e = SH_PI * vec3f(2,1,0.5);
    let a = vec3f(1,0.5,0.25);
    results[9] = vec4f(gi_sh_diffuse(e, a, 1.0, 1.0), 1.0);
    results[10] = vec4f(gi_sh_diffuse(e, a, 0.0, 1.0), 1.0);
    results[11] = vec4f(gi_sh_diffuse(e, a, 0.5, 0.25), 1.0);
    results[12] = vec4f(gi_sh_diffuse(SH_PI * vec3f(-2,1,0), a, 0.0, 1.0), 1.0);
    save(13u, gi_sh_reconstruct(uv, 8.0, vec3f(-1,0,0), 42u, false));
    results[14] = vec4f(gi_sh_reconstruct(uv,3.0,n,17u,false).confidence,
        gi_sh_reconstruct(vec2f(0.25,0.75),3.0,n,17u,true).confidence,
        gi_sh_reconstruct(uv,3.0,n,99u,false).confidence,1.0);
}
"#;

pub(super) fn fixture(device: &Device, queue: &Queue) {
    use graphon_render::resources::directional_sh::{
        DirectionalShResources, DirectionalShSet as Set,
    };
    // The test executes the exact production WGSL functions. No frame
    // resources are needed: the caller passes linear depth and world normal.
    let source = [
        include_str!("../../../../../shaders/common.wgsl"),
        // common.wgsl imports these helpers; this fixture strips #import lines,
        // so include the dependency explicitly to match the production module.
        include_str!("../../../../../shaders/alpha_hash.wgsl"),
        include_str!("../../../../../shaders/spherical_harmonics.wgsl"),
        include_str!("../../../../../shaders/gi_sh_mrt.wgsl"),
        include_str!("../../../../../shaders/gi_sh_gather.wgsl"),
        include_str!("../../../../../shaders/gi_sh_resolve.wgsl"),
        TEST,
    ]
    .join("\n")
    .lines()
    .filter(|line| !line.trim_start().starts_with("#import"))
    .collect::<Vec<_>>()
    .join("\n");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("directional SH resolve math"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("directional SH resolve tests"),
        layout: None,
        module: &module,
        entry_point: Some("cs_test"),
        compilation_options: Default::default(),
        cache: None,
    });
    let sh = DirectionalShResources::new(device, (8, 8)).unwrap();
    let geometry = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("directional SH resolve geometry"),
        size: wgpu::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut planes: [Vec<u8>; 4] = std::array::from_fn(|_| Vec::new());
    let mut geometry_bytes = Vec::new();
    for (index, (v, depth, normal, mask)) in [
        (2.0, 3.0_f32, 0x80008000_u32, 17_u32),
        (32.0, 3.0, 0x80008000, 42),
        (8.0, 3.0, 0x80008000, 17),
        (64.0, 8.0, 0x8000ffff, 42),
    ]
    .into_iter()
    .enumerate()
    {
        for (i, band) in coefficients(v).into_iter().enumerate() {
            let alpha = if i == 0 {
                if index == 2 {
                    2.0
                } else {
                    8.0
                }
            } else if i == 1 {
                if index == 2 {
                    0.25
                } else {
                    1.0
                }
            } else {
                0.0
            };
            for v in band.into_iter().chain([alpha]) {
                planes[i].extend_from_slice(&half_bits(v).to_ne_bytes());
            }
        }
        for v in [depth.to_bits(), normal, mask, 1] {
            geometry_bytes.extend_from_slice(&v.to_ne_bytes());
        }
    }
    upload(queue, &geometry, 16, &geometry_bytes);
    for (tex, data) in sh.set(Set::Filtered).textures().iter().zip(&planes) {
        upload(queue, tex, 8, data);
    }
    const BYTES: u64 = 15 * 16;
    let output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("SH resolve results"),
        size: BYTES,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("SH resolve readback"),
        size: BYTES,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let view = geometry.create_view(&Default::default());
    let mut entries: Vec<_> = sh
        .set(Set::Filtered)
        .views()
        .iter()
        .chain([&view])
        .enumerate()
        .map(|(i, v)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: wgpu::BindingResource::TextureView(v),
        })
        .collect();
    entries.push(wgpu::BindGroupEntry {
        binding: 7,
        resource: output.as_entire_binding(),
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("SH resolve fixture group"),
        layout: &pipeline.get_bind_group_layout(2),
        entries: &entries,
    });
    let empty = [0, 1].map(|i| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SH resolve empty group"),
            layout: &pipeline.get_bind_group_layout(i),
            entries: &[],
        })
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &empty[0], &[]);
        pass.set_bind_group(1, &empty[1], &[]);
        pass.set_bind_group(2, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, BYTES);
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = readback.slice(..).get_mapped_range().unwrap();
    let eval = |v, n: Vec3| {
        let c = coefficients(v).map(Vec3::from_array);
        c[0] * 0.282095 + (c[1] * n.y + c[2] * n.z + c[3] * n.x) * 0.488603
    };
    let expected = [
        (
            "four-tap reconstruction / ID boundary",
            eval(7.0 / 1.625, Vec3::Z),
            true,
        ),
        (
            "rotated final material normal",
            eval(7.0 / 1.625, Vec3::new(0.6, 0.0, 0.8)),
            true,
        ),
        ("nearest validated raw texel", eval(2.0, Vec3::Z), true),
        ("depth rejection", eval(32.0, Vec3::Z), true),
        ("separate surface at depth 8", eval(64.0, Vec3::X), true),
        ("missing coverage", Vec3::ZERO, false),
        ("incompatible depth", Vec3::ZERO, false),
        ("opposite normal", Vec3::ZERO, false),
        ("screen edge", eval(2.0, Vec3::Z), true),
        ("metallic diffuse zero", Vec3::ZERO, true),
        (
            "HDR dielectric / E over pi",
            Vec3::new(1.92, 0.48, 0.12),
            true,
        ),
        ("metallic mix and AO", Vec3::new(0.672, 0.168, 0.042), true),
        ("negative irradiance clamp", Vec3::new(0.0, 0.48, 0.0), true),
        ("normal discontinuity", Vec3::ZERO, false),
        (
            "reconstructed confidence",
            Vec3::new(1.15625 / 1.625, 0.25, 0.0),
            true,
        ),
    ];
    for (i, (name, want, valid)) in expected.into_iter().enumerate() {
        let lane = &data[i * 16..i * 16 + 16];
        let f = |i| f32::from_ne_bytes(lane[i..i + 4].try_into().unwrap());
        let actual = Vec3::new(f(0), f(4), f(8));
        assert!(
            actual.is_finite() && (actual - want).abs().max_element() < 0.0001,
            "{name}: actual={actual:?}, expected={want:?}"
        );
        assert_eq!(f(12), if valid { 1.0 } else { 0.0 }, "{name}");
        println!("SH resolve {name}: PASS");
    }
    drop(data);
    readback.unmap();
    println!("Directional SH resolve GPU: 15/15 passed");
}
