//! Physical GPU oracle: asymmetric emissive wall, 4mm wall sealing, toroidal overlap and stale tags.
use super::*;
use wgpu::util::DeviceExt;

fn floats(x: &[f32]) -> Vec<u8> {
    x.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn words(x: &[u32]) -> Vec<u8> {
    x.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn make(d: &Device, name: &str, data: &[u8], usage: BufferUsages) -> Buffer {
    d.create_buffer_init(&util::BufferInitDescriptor {
        label: Some(name),
        contents: data,
        usage,
    })
}
fn read(d: &Device, q: &Queue, src: &Buffer) -> Vec<u8> {
    let dst = d.create_buffer(&BufferDescriptor {
        label: None,
        size: src.size(),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(src, 0, &dst, 0, src.size());
    q.submit([enc.finish()]);
    let slice = dst.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let bytes = slice.get_mapped_range().unwrap().to_vec();
    dst.unmap();
    bytes
}
fn frame(camera: [f32; 3]) -> Vec<u8> {
    frame_with_sky(camera, [0.; 4])
}
fn frame_with_sky(camera: [f32; 3], sky: [f32; 4]) -> Vec<u8> {
    let source = super::super::resolve_imports("#import \"common.wgsl\"");
    let module = naga::front::wgsl::parse_str(&source).unwrap();
    let ty = &module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some("Frame"))
        .unwrap()
        .1
        .inner;
    let naga::TypeInner::Struct { members, span } = ty else {
        unreachable!()
    };
    let mut bytes = vec![0; *span as usize];
    for (name, values) in [
        ("camera_pos", [camera[0], camera[1], camera[2], 1.]),
        ("sun_dir", [0., 1., 0., 0.]),
        ("sky", sky),
        ("ssrtgi_quality", [1., 32., 1., 1.]),
    ] {
        let start = members
            .iter()
            .find(|m| m.name.as_deref() == Some(name))
            .unwrap()
            .offset as usize;
        bytes[start..start + 16].copy_from_slice(&floats(&values));
    }
    bytes
}
// A red emissive 4 mm wall spanning the whole fixture in y/z. Single Proxy BVH leaf.
fn wall(red: f32) -> Vec<u8> {
    let mut s = vec![0., 1., 2., 9.];
    s.extend(glam::Mat4::from_scale(glam::Vec3::new(250., 0.01, 0.01)).to_cols_array());
    s.extend([
        -0.002, -50., -50., -1., 0.002, 50., 50., 1., 0., 0., 0., 0., 0., 0., 0., 0.,
    ]);
    s.extend([0., 0., 0., 0., red, 0., 0., 0., 1., 1., 0., 0.]);
    floats(&s)
}

const QUERY: &str = r#"
#import "ambient_cube_lookup.wgsl"
@group(2) @binding(0) var<storage,read_write> out_data: array<vec4f>;
@compute @workgroup_size(1)
fn check() {
    var p:AcProbe;
    for(var i=0u;i<6u;i++) {p.face[i]=vec4f(0.25,0.75,2.0,0);}
    out_data[0]=vec4f(ac_eval(p,normalize(vec3f(-3,4,2))),0);
    for(var i=0u;i<6u;i++) {p.face[i]=vec4f(f32(i+1u),0,0,0);}
    out_data[1]=vec4f(ac_eval(p,normalize(vec3f(-3,4,0))),0);
    // Opposite signs of the same plane select different irradiance faces.
    let a=ac_lookup(vec3f(-0.5,0.5,0.5),vec3f(1,0,0));
    let b=ac_lookup(vec3f(-0.5,0.5,0.5),vec3f(-1,0,0));
    out_data[2]=vec4f(a.light,a.weight);out_data[3]=vec4f(b.light,b.weight);
    // Oblique, sub-texel-crossing, barely longer than the wall: the ordinary
    // Proxy shading ray minimum is longer than this entire visibility segment.
    out_data[4]=vec4f(f32(ac_blocks(0u,vec3f(-0.003,0,0),vec3f(0.006,0.001,0),vec3f(1,0,0))),
        f32(ac_blocks(0u,vec3f(-0.003,0,0),vec3f(-0.006,0.001,0),vec3f(-1,0,0))),
        f32(ac_blocks(0u,vec3f(-0.2,0,0),vec3f(0.19805,1,0),vec3f(-1,0,0))),
        f32(ac_blocks(0u,vec3f(-0.2,0,0),vec3f(0.19805,1,0),vec3f(1,0,0))));
    out_data[7]=vec4f(vec2f(ac_depth_texel(vec2u(28,92),vec2u(320,180),vec2u(1280,720))),
                        vec2f(ac_depth_texel(vec2u(3,2),vec2u(7,5),vec2u(13,9))));
    // Lookup next to the wall on both sides. Synthetic labels on probe faces below
    // expose even tiny amounts of unsolicited cross-wall bilinear interpolation.
    let left=ac_lookup(vec3f(-0.0021,0.5,0.5),vec3f(0,1,0));
    let right=ac_lookup(vec3f(0.0021,0.5,0.5),vec3f(0,1,0));
    out_data[5]=vec4f(left.light,left.weight);out_data[6]=vec4f(right.light,right.weight);
    let at_camera=ac_lookup(frame.camera_pos.xyz+vec3f(-0.5,0.5,-2.5),vec3f(1,0,0));
    out_data[8]=vec4f(at_camera.light,at_camera.weight);
}"#;

#[test]
#[ignore = "requires hardware GPU"]
fn ambient_cube_real_update_directional_energy_thin_wall_and_invalidation() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    eprintln!("hardware_gpu=true {:?}", adapter.get_info());
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let cam = [0., 0., 3.];
    let frame_buffer = make(
        &d,
        "frame",
        &frame(cam),
        BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    );
    let lights = make(&d, "lights", &vec![0; 65536], BufferUsages::UNIFORM);
    let proxy = make(
        &d,
        "thin emissive wall",
        &wall(2.),
        BufferUsages::STORAGE | BufferUsages::COPY_DST,
    );
    let mut ac = AmbientCube::new(&d);
    let sky_tex = d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba16Float,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let sky = sky_tex.create_view(&Default::default());
    let sampler = d.create_sampler(&Default::default());
    let set = |ac: &mut AmbientCube, key: Option<u64>, index: u64| {
        ac.prepare(
            &d,
            key,
            index,
            0.,
            &proxy,
            &frame_buffer,
            &lights,
            &sky,
            &sampler,
        );
        q.write_buffer(&ac.table, 0, &words(&ac.header));
    };
    let update = |ac: &AmbientCube| {
        let mut cmd = d.create_command_encoder(&Default::default());
        ac.update(&mut cmd, None);
        q.submit([cmd.finish()]);
    };
    for f in 0..192 {
        set(&mut ac, Some(8), f);
        update(&ac);
    }
    let image = read(&d, &q, &ac.table);
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let f32_at = |b: &[u8], i: usize| f32::from_bits(u32_at(b, i));
    let probe = |s: usize| HEADER as usize + s * STRIDE as usize;
    for i in 0..PROBES as usize {
        assert_eq!(
            u32_at(&image, probe(i) + 28),
            4,
            "slot {i} did not saturate"
        );
    }
    let shader = super::super::shader(&d, "test irradiance and wall", QUERY);
    let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("check"),
        compilation_options: Default::default(),
        cache: None,
    });
    let result = make(
        &d,
        "query result",
        &[0; 144],
        BufferUsages::STORAGE | BufferUsages::COPY_SRC,
    );
    let g0 = bind(&d, &pipe, 0, &[(0, &frame_buffer)]);
    let g1 = bind(&d, &pipe, 1, &[(9, &proxy), (14, &ac.table)]);
    let g2 = bind(&d, &pipe, 2, &[(0, &result)]);
    let query = || {
        let mut e = d.create_command_encoder(&Default::default());
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(&pipe);
            p.set_bind_group(0, &g0, &[]);
            p.set_bind_group(1, &g1, &[]);
            p.set_bind_group(2, &g2, &[]);
            p.dispatch_workgroups(1, 1, 1);
        }
        q.submit([e.finish()]);
        let b = read(&d, &q, &result);
        (0..9)
            .map(|i| std::array::from_fn::<f32, 4, _>(|j| f32_at(&b, i * 16 + j * 4)))
            .collect::<Vec<_>>()
    };
    let r = query();
    for (a, b) in r[0][..3].iter().zip([0.25, 0.75, 2.]) {
        assert!((a - b).abs() < 2e-6);
    }
    assert!((r[1][0] - (2. * 9. + 3. * 16.) / 25.).abs() < 1e-5);
    assert!(
        r[2][3] > 0.99 && r[3][3] > 0.99 && r[2][0] > 1.8 && r[3][0] < 0.37,
        "{r:?}"
    );
    assert_eq!(r[4], [1., 0., 0., 1.]);
    assert_eq!(r[7], [114., 370., 6., 4.]);
    let mut side = image.clone();
    for i in 0..PROBES as usize {
        let start = probe(i);
        let x = u32_at(&side, start) as i32;
        let c = if x < 0 {
            [1., 0., 0., 0.]
        } else {
            [0., 1., 0., 0.]
        };
        for k in 0..6 {
            side[start + 64 + k * 16..start + 80 + k * 16].copy_from_slice(&floats(&c));
        }
    }
    q.write_buffer(&ac.table, 0, &side);
    let leak = query();
    assert!(
        leak[5][3] > 0.99 && leak[6][3] > 0.99,
        "both sides must have donors: {leak:?}"
    );
    // FP reciprocal normalization may round 1.0 down one ULP; the forbidden
    // colour channels, unlike the normalization, must actually be zero.
    assert!((leak[5][0] - 1.0).abs() < 2e-6 && (leak[6][1] - 1.0).abs() < 2e-6);
    assert_eq!(&leak[5][1..3], &[0., 0.]);
    assert_eq!(leak[6][0], 0.);
    assert_eq!(leak[6][2], 0.);
    q.write_buffer(&ac.table, 0, &image);
    // One world-cell camera translation: all stationary overlapping slots are bit-identical.
    q.write_buffer(&frame_buffer, 0, &frame([1., 0., 3.]));
    for f in 192..240 {
        set(&mut ac, Some(8), f);
        update(&ac);
    }
    let shifted = read(&d, &q, &ac.table);
    let mut retained = 0;
    for i in 0..PROBES as usize {
        let o = probe(i);
        if image[o..o + 16] == shifted[o..o + 16] {
            assert_eq!(image[o..o + 160], shifted[o..o + 160]);
            retained += 1;
        }
    }
    assert_eq!(retained, 1536 - 64);
    // Immediately after light/geometry change the old cache must not be used, even
    // before one workgroup has refreshed. Old periodic slots are invalid after teleport.
    set(&mut ac, Some(9), 240);
    assert_eq!(query()[2][3], 0.);
    q.write_buffer(&proxy, 0, &wall(0.4));
    for f in 240..432 {
        set(&mut ac, Some(9), f);
        update(&ac);
    }
    let relit = query();
    assert!((relit[2][0] - 0.4).abs() < 0.035, "{relit:?}");
    // Remove the BVH wall altogether: a new epoch has no stale emission even
    // at exactly the same receiver. Warm +X must now see the analytic sky.
    q.write_buffer(&proxy, 0, &floats(&[0., 0., 0., 0.]));
    set(&mut ac, Some(10), 432);
    assert_eq!(query()[2][3], 0.);
    for f in 432..624 {
        set(&mut ac, Some(10), f);
        update(&ac);
    }
    let empty = query();
    assert!(empty[2][3] > 0.99 && (empty[2][0] - empty[3][0]).abs() < 0.01 && empty[2][0] < 0.35);
    // The very same update pipeline now samples an authored environment on misses.
    // Reusing its GPU table across revisions must never retain the previous colour.
    q.write_buffer(
        &frame_buffer,
        0,
        &frame_with_sky([1., 0., 0.], [1., 0.75, 0., 0.]),
    );
    for (generation, channel) in [(11, 0usize), (12, 1usize)] {
        let mut bytes = [0u8; 8];
        bytes[channel * 2 + 1] = 0x3c;
        bytes[7] = 0x3c;
        q.write_texture(
            sky_tex.as_image_copy(),
            &bytes,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: None,
                rows_per_image: None,
            },
            sky_tex.size(),
        );
        for f in 0..192 {
            set(&mut ac, Some(generation), f);
            update(&ac);
        }
        let irradiance = query();
        for direction in [2, 3] {
            let rgba = irradiance[direction];
            assert!(
                rgba[3] > 0.9
                    && (rgba[channel] - 0.75).abs() < 0.02
                    && rgba[1 - channel].abs() < 0.001
                    && rgba[2].abs() < 0.001,
                "ambient sky: {rgba:?}"
            );
        }
        eprintln!(
            "Ambient Cube generation {generation} +X={:?} -X={:?}",
            irradiance[2], irradiance[3]
        );
    }
    // A +64 m teleport aliases ALL three toroidal addresses, not just one tier.
    // Probe the new local receiver, not only the old receiver outside the grid.
    q.write_buffer(&frame_buffer, 0, &frame([64., 0., 3.]));
    let teleported = query();
    assert_eq!(teleported[2][3], 0.);
    assert_eq!(teleported[8][3], 0.);
    set(&mut ac, None, 624);
    assert!(!ac.ready());
    assert_eq!(query()[2][3], 0.);
    eprintln!("saturated=1536 retained={retained} faces(+X,-X)={:?}/{:?} relit={:?} wall-left/right={:?}/{:?}",r[2],r[3],relit[2],leak[5],leak[6]);
}

#[path = "ambient_cube_hybrid_gpu_test.rs"]
mod hybrid_probes;

#[test]
#[ignore = "requires hardware GPU; validates compact+indirect arguments without renderer timing"]
fn ambient_hybrid_compaction_filters_real_tags_rejected_and_complete() {
    let i = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(i.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let module = super::super::shader(
        &d,
        "Ambient Cube physical scheduler",
        include_str!("../../../../shaders/ambient_cube_schedule.wgsl"),
    );
    let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("compact_ambient_cube"),
        compilation_options: Default::default(),
        cache: None,
    });
    let fb = make(
        &d,
        "frame",
        &frame([0.; 3]),
        BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    );
    let tab = table(&d, PROBES);
    let slots = make(
        &d,
        "dirty candidates",
        &[0; 128],
        BufferUsages::COPY_SRC | BufferUsages::STORAGE,
    );
    let args = make(
        &d,
        "physical indirect",
        &[0; 12],
        BufferUsages::COPY_SRC | BufferUsages::INDIRECT | BufferUsages::STORAGE,
    );
    let g0 = bind(&d, &pipe, 0, &[(0, &fb)]);
    let g1 = bind(&d, &pipe, 1, &[(14, &tab), (15, &slots), (16, &args)]);
    let scan = |src: &[u32]| {
        q.write_buffer(&tab, 0, bytemuck::cast_slice(src));
        let mut e = d.create_command_encoder(&Default::default());
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(&pipe);
            p.set_bind_group(0, &g0, &[]);
            p.set_bind_group(1, &g1, &[]);
            p.dispatch_workgroups(1, 1, 1);
        }
        q.submit([e.finish()]);
        let decoded = |b: Vec<u8>| {
            b.chunks_exact(4)
                .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        let count = decoded(read(&d, &q, &args));
        assert_eq!(&count[1..], &[1, 1]);
        decoded(read(&d, &q, &slots))[..count[0] as usize].to_vec()
    };
    let mut image = vec![0u32; (HEADER + STRIDE * PROBES) as usize / 4];
    image[0] = 27;
    let cold = scan(&image);
    let expected = (0..32)
        .map(|seq| (seq % 3) * 512 + ((seq / 3) * 313) % 512)
        .collect::<Vec<_>>();
    assert_eq!(cold, expected);
    for slot in 0..PROBES as usize {
        let i = 4 + slot * 40;
        let q = slot % 512;
        for (axis, xyz) in [q & 7, (q >> 3) & 7, q >> 6].into_iter().enumerate() {
            image[i + axis] = (-4 + (xyz as i32 + 4).rem_euclid(8)) as u32;
        }
        image[i + 3] = 27;
        // Rejected placements are terminal decisions at this source generation.
        if slot % 2 != 0 {
            image[i + 6] = 1;
        } else {
            image[i + 7] = 4;
        }
    }
    assert!(scan(&image).is_empty());
    let dirty = [2u32, 77, 229, 511, 829, 1104, 1503];
    for &slot in &dirty {
        let i = 4 + slot as usize * 40;
        if slot % 2 == 0 {
            image[i + 7] = 2;
        } else {
            image[i + 3] = 26;
        }
    }
    let mut partial = scan(&image);
    partial.sort_unstable();
    assert_eq!(partial, dirty);
    // Keep exact completed tags; moving +1 metre only invalidates a fine slab.
    for &slot in &dirty {
        let i = 4 + slot as usize * 40;
        image[i + 3] = 27;
        image[i + 7] = 4;
    }
    q.write_buffer(&fb, 0, &frame([1., 0., 0.]));
    let moved = scan(&image);
    assert_eq!(moved.len(), 32);
    assert!(moved.iter().all(|s| *s < 512 && s % 8 == 4));
    eprintln!(
        "hardware_gpu=true scheduler cold={} saturated=0 explicit_dirty={} +1m_slice={} GPU-only",
        cold.len(),
        dirty.len(),
        moved.len()
    );
}
