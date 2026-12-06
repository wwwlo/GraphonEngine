//! Actual GPU queries over the production triangle scene packer.
use glam::{Mat4, Vec3};
use graphon_render::{
    mesh::{self, LoadedMesh, MeshId, MeshSurface},
    raytracing::pack_query_scene,
    snapshot::{MaterialSnapshot, RenderSnapshot},
};
use wgpu::{util::DeviceExt, Device, Queue};

const TEST: &str = r#"
@group(1) @binding(10) var<storage, read_write> results: array<vec4f, 10>;
@compute @workgroup_size(1)
fn test_triangles() {
    let up = vec3f(0.0,1.0,0.0);
    let ro = vec3f(0.0);
    let h = trace_surface(rt_ray(ro,up,10.0,RT_GEOMETRY_MASK));
    results[0] = vec4f(h.t,h.normal);
    results[1] = vec4f(h.albedo,f32(h.object_id.y));
    results[2] = vec4f(h.emissive,f32(h.object_id.x));
    let inside = trace_closest(rt_ray(vec3f(5.0,0.0,0.0),vec3f(1.0,0.0,0.0),10.0,RT_GEOMETRY_MASK));
    results[3] = vec4f(inside.t,inside.normal);
    let clipped = trace_closest(rt_ray(ro,up,1.99,RT_GEOMETRY_MASK));
    let miss = trace_closest(rt_ray(vec3f(2.0,0.0,0.0),up,10.0,RT_GEOMETRY_MASK));
    let farther = trace_closest(Ray(ro,up,2.1,10.0,RT_GEOMETRY_MASK));
    results[4] = vec4f(clipped.t,miss.t,farther.t,f32(farther.object_id.x));
    results[5] = vec4f(select(0.0,1.0,trace_any(rt_ray(ro,up,4.0,RT_SHADOW_MASK))),
        select(0.0,1.0,trace_any(rt_ray(ro,up,6.0,RT_SHADOW_MASK))),
        select(0.0,1.0,trace_any(rt_ray(ro,up,4.0,RT_GEOMETRY_MASK))),
        select(0.0,1.0,rt_enabled()));
    let alpha = trace_surface(rt_ray(vec3f(10.0,0.0,0.0),up,10.0,RT_GEOMETRY_MASK));
    results[6] = vec4f(alpha.t,f32(alpha.object_id.x),alpha.uv);
    let section0 = trace_surface(rt_ray(vec3f(15.25,0.0,-0.25),up,10.0,RT_GEOMETRY_MASK));
    let section1 = trace_surface(rt_ray(vec3f(14.75,0.0,0.25),up,10.0,RT_GEOMETRY_MASK));
    results[7] = vec4f(section0.albedo,f32(section0.primitive));
    results[8] = vec4f(section1.albedo,f32(section1.primitive));
    results[9] = vec4f(h.bary.x+h.bary.y+h.bary.z,h.uv,select(0.0,1.0,trace_any(rt_ray(vec3f(10.0,0.0,0.0),up,4.0,RT_SHADOW_MASK))));
}
"#;

pub(super) fn fixture(device: &Device, queue: &Queue, mut snapshot: RenderSnapshot) {
    let mut prototype = snapshot.instances[0].clone();
    prototype.material = MaterialSnapshot::default();
    prototype.sectioned = false;
    prototype.section = 0;
    prototype.skin_base = 0;
    prototype.lod_override = None;
    prototype.morph_weights.clear();
    let make = |mesh: MeshId, id: u64, pos: Vec3, scale: Vec3, color: Vec3, shadows: bool| {
        let mut inst = prototype.clone();
        inst.mesh = mesh;
        inst.object_id = id;
        inst.model = Mat4::from_scale_rotation_translation(scale, glam::Quat::IDENTITY, pos);
        inst.prev_model = inst.model;
        inst.material.albedo = color;
        inst.cast_shadows = shadows;
        inst
    };
    let mut near = make(
        MeshId::PLANE,
        0x1_0000_0001,
        Vec3::new(0.0, 2.0, 0.0),
        Vec3::new(-2.0, 1.0, 3.0),
        Vec3::new(0.2, 0.3, 0.4),
        false,
    );
    near.material.emissive_intensity = 2.0;
    let far = make(
        MeshId::PLANE,
        2,
        Vec3::new(0.0, 5.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    let cube = make(
        MeshId::CUBE,
        3,
        Vec3::new(5.0, 0.0, 0.0),
        Vec3::new(-2.0, 2.0, 2.0),
        Vec3::ONE,
        true,
    );
    let mut masked = make(
        MeshId::PLANE,
        4,
        Vec3::new(10.0, 2.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    masked.material.texture = 1;
    masked.material.alpha_cutoff = 0.5;
    let behind_mask = make(
        MeshId::PLANE,
        5,
        Vec3::new(10.0, 5.0, 0.0),
        Vec3::ONE,
        Vec3::ONE,
        true,
    );
    let two_sections = std::sync::Arc::make_mut(&mut snapshot.meshes).push_full(
        "ray sections".into(),
        LoadedMesh {
            cpu: mesh::plane(),
            skin: None,
            morphs: None,
            bvh: None,
            surfaces: vec![
                MeshSurface {
                    name: "a".into(),
                    first_index: 0,
                    index_count: 3,
                },
                MeshSurface {
                    name: "b".into(),
                    first_index: 3,
                    index_count: 3,
                },
            ],
            lods: vec![],
            cols: vec![],
        },
    );
    let mut a = make(
        two_sections,
        6,
        Vec3::new(15.0, 2.0, 0.0),
        Vec3::ONE,
        Vec3::X,
        true,
    );
    a.sectioned = true;
    let mut b = a.clone();
    b.section = 1;
    b.material.albedo = Vec3::Y;
    snapshot.instances = vec![near, far, cube, masked, behind_mask, a, b];
    let packed = pack_query_scene(
        &snapshot,
        device.limits().max_storage_buffer_binding_size as u64,
    )
    .expect("triangle fixture fits");
    let bytes: Vec<u8> = packed
        .into_iter()
        .flatten()
        .flat_map(f32::to_ne_bytes)
        .collect();
    let scene = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("triangle fixture scene"),
        contents: &bytes,
        usage: wgpu::BufferUsages::STORAGE,
    });
    let source = [
        include_str!("../../../../../shaders/common.wgsl"),
        include_str!("../../../../../shaders/proxies.wgsl"),
        include_str!("../../../../../shaders/proxy_shading.wgsl"),
        include_str!("../../../../../shaders/alpha_hash.wgsl"),
        include_str!("../../../../../shaders/triangle_query.wgsl"),
        TEST,
    ]
    .join("\n")
    .lines()
    .filter(|l| !l.trim_start().starts_with("#import"))
    .collect::<Vec<_>>()
    .join("\n");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("triangle query fixture"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("triangle query fixture"),
        layout: None,
        module: &module,
        entry_point: Some("test_triangles"),
        compilation_options: Default::default(),
        cache: None,
    });
    const SIZE: u64 = 10 * 16;
    let out = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("triangle query results"),
        size: SIZE,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("triangle query readback"),
        size: SIZE,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let extent = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 2,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("triangle alpha mask layers"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        &[255, 255, 255, 255, 255, 255, 255, 0],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        extent,
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let frame = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("triangle fixture material group"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::TextureView(&view),
            },
        ],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("triangle fixture query group"),
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 9,
                resource: scene.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: out.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &frame, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &read, 0, SIZE);
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = read.slice(..).get_mapped_range().unwrap();
    let expected = [
        [2.0, 0.0, -1.0, 0.0],
        [0.2, 0.3, 0.4, 1.0],
        [0.4, 0.6, 0.8, 1.0],
        [1.0, -1.0, 0.0, 0.0],
        [-1.0, -1.0, 5.0, 2.0],
        [0.0, 1.0, 1.0, 1.0],
        [5.0, 5.0, 0.5, 0.5],
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 1.0],
        [1.0, 0.5, 0.5, 0.0],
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
                .all(|(a, b)| a.is_finite() && (*a - b).abs() < 1e-4),
            "triangle case {i}: {actual:?} != {want:?}"
        );
    }
    drop(mapped);
    read.unmap();
    println!("Triangle BLAS/TLAS GPU: 10/10 PASS (range, affine transform, mask, alpha, sections, barycentric data)");
}
