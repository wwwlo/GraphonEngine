//! Hybrid placement and bounded thin-wall visibility against a physical 4mm sheet.
use super::*;

fn hybrid_source(root: &str, cache: bool) -> String {
    use crate::resources::{try_expand_imports, GiHybridImports};
    let mut s = String::new();
    try_expand_imports(
        root,
        &mut s,
        &mut Default::default(),
        false,
        true,
        Some(GiHybridImports {
            bvh: Default::default(),
            cache,
        }),
    )
    .unwrap();
    s
}

const CHECK: &str = r#"
@group(2) @binding(8) var<storage,read_write> checks:array<vec4f>;
@compute @workgroup_size(1)
fn check_probe() {
    let p=ac_classify(vec3i(0),0u,37);
    checks[0]=vec4f(vec4u(p.flags.x>>8u,p.flags.y,p.flags.z,bitcast<u32>(p.tag.w)));
    checks[1]=vec4f(f32(ac_blocks(0u,vec3f(.497,0,0),vec3f(.006,.001,0),vec3f(1,0,0))),
                    f32(ac_blocks(0u,vec3f(.497,0,0),vec3f(-.006,.001,0),vec3f(-1,0,0))),
                    f32(ac_blocks(0u,vec3f(.503,0,0),vec3f(-.006,.001,0),vec3f(-1,0,0))),
                    // Cross a box corner, then emerge from its adjacent face. Matching
                    // the ENTERING normal is not a license to look through that corner.
                    f32(ac_blocks(0u,vec3f(.4979,49.9991,0),vec3f(.00014,.00117,0),vec3f(-1,0,0))));
    // An OBB interior is deliberately not a certificate (different endpoint semantics).
    checks[2]=vec4f(f32(ac_receiver_in_sphere(vec3f(.5,0,0))),0,0,0);
}
"#;

#[test]
#[ignore = "requires hardware GPU"]
fn hybrid_probe_relocates_and_preserves_a_thin_wall() {
    let inst = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(inst.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let mut src = include_str!("../../../../shaders/ambient_cube_update.wgsl").to_owned();
    src.push_str(CHECK);
    let modl = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(hybrid_source(&src, false).into()),
    });
    let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &modl,
        entry_point: Some("check_probe"),
        compilation_options: Default::default(),
        cache: None,
    });
    let mut bytes = wall(2.);
    // The parent wall fixture is centered on x=0. Translate native inverse and BVH bounds to x=.5.
    let set =
        |s: &mut [u8], i: usize, x: f32| s[i * 4..(i + 1) * 4].copy_from_slice(&x.to_le_bytes());
    set(&mut bytes, 16, -125.);
    set(&mut bytes, 20, 0.498);
    set(&mut bytes, 24, 0.502);
    let proxy = make(
        &d,
        "4mm blocker beside candidate",
        &bytes,
        BufferUsages::STORAGE,
    );
    let out = make(
        &d,
        "placement/readback",
        &[0; 48],
        BufferUsages::STORAGE | BufferUsages::COPY_SRC,
    );
    let empty0 = bind(&d, &pipe, 0, &[]);
    let empty1 = bind(&d, &pipe, 1, &[]);
    let geom = bind(&d, &pipe, 2, &[(6, &proxy), (8, &out)]);
    let mut e = d.create_command_encoder(&Default::default());
    {
        let mut pass = e.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &empty0, &[]);
        pass.set_bind_group(1, &empty1, &[]);
        pass.set_bind_group(2, &geom, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    q.submit([e.finish()]);
    let rows = read(&d, &q, &out)
        .chunks_exact(4)
        .map(|w| f32::from_le_bytes(w.try_into().unwrap()))
        .collect::<Vec<_>>();
    eprintln!(
        "hardware_gpu=true adapter={:?} placement/visibility={rows:?}",
        a.get_info().name
    );
    assert_eq!(rows, [3., 1., 0., 37., 1., 0., 1., 1., 0., 0., 0., 0.]);
    check_projection(&d, &q, &modl, &proxy);
    for (threaded, near_first) in [(false, false), (false, true), (true, false)] {
        check_overflow(
            &d,
            &q,
            crate::bvh::ProxyBvhOptions {
                threaded,
                near_first,
                ..Default::default()
            },
        );
    }
    check_terrain_sign_and_witness(&d, &q);
}

// Integrate the same mathematical 256-ray estimator on the CPU, intersecting the physical
// slab analytically (no proxy BVH, SDF routine or shader values in this oracle).
fn wall_oracle() -> [[f32; 3]; 6] {
    let mut faces = [[0.; 3]; 6];
    for batch in 0..4 {
        let mut sum = [[0.; 3]; 6];
        let mut weights = [0.; 6];
        for lane in 0..64 {
            let pair = (lane / 2) as f32;
            let z = (pair + 0.5) / 32.;
            let phi = std::f32::consts::TAU
                * (pair * 0.61803398875 + batch as f32 * 0.38196601125).fract();
            let r = (1. - z * z).sqrt();
            let y = r * phi.sin();
            let a = batch as f32 * 1.246;
            let mut rd = [
                r * phi.cos(),
                a.cos() * y - a.sin() * z,
                a.sin() * y + a.cos() * z,
            ];
            if lane % 2 == 1 {
                rd = rd.map(|v| -v);
            }
            let t = (0.502 - 0.875) / rd[0];
            let radiance = if rd[0] < 0. && t > 0.01 && t <= 32. {
                [2., 0., 0.]
            } else {
                let t = (rd[1] * 0.5 + 0.5).clamp(0., 1.).powf(0.65);
                [
                    0.36 + t * (0.08 - 0.36),
                    0.40 + t * (0.18 - 0.40),
                    0.45 + t * (0.36 - 0.45),
                ]
            };
            for k in 0..6 {
                let w = (rd[k / 2] * if k % 2 == 0 { 1. } else { -1. }).max(0.);
                for (j, &l) in radiance.iter().enumerate() {
                    sum[k][j] += w * l;
                }
                weights[k] += w;
            }
        }
        for k in 0..6 {
            for j in 0..3 {
                faces[k][j] += sum[k][j] / weights[k] * 0.25;
            }
        }
    }
    faces
}

fn check_projection(d: &Device, q: &Queue, module: &ShaderModule, proxy: &Buffer) {
    let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module,
        entry_point: Some("update_ambient_cube"),
        compilation_options: Default::default(),
        cache: None,
    });
    let fb = make(
        d,
        "probe frame",
        &frame([0., 0., 0.]),
        BufferUsages::UNIFORM,
    );
    let lights = make(
        d,
        "zero point lights",
        &vec![0; 65536],
        BufferUsages::UNIFORM,
    );
    let jobs = make(d, "one dirty slot", &[0; 128], BufferUsages::STORAGE);
    let mut init = vec![0; 176];
    init[..16].copy_from_slice(&words(&[37, 0, 0, 0]));
    let table = make(
        d,
        "one face record",
        &init,
        BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
    );
    let g0 = bind_ambient_frame(d, &pipe, &fb, &lights);
    let sky_tex = d.create_texture(&TextureDescriptor {
        label: Some("sky fixture"),
        size: Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba16Float,
        usage: TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let sky = sky_tex.create_view(&Default::default());
    let sampler = d.create_sampler(&Default::default());
    let [env, smp] = crate::resources::bgl_specs::sky_entries(&sky, &sampler);
    let g1 = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(1),
        entries: &[
            BindGroupEntry {
                binding: 14,
                resource: table.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 15,
                resource: jobs.as_entire_binding(),
            },
            env,
            smp,
        ],
    });
    let g2 = bind(d, &pipe, 2, &[(6, proxy)]);
    let dispatch = |g2: &BindGroup, count: u32| {
        let mut e = d.create_command_encoder(&Default::default());
        for _ in 0..count {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(&pipe);
            p.set_bind_group(0, &g0, &[]);
            p.set_bind_group(1, &g1, &[]);
            p.set_bind_group(2, g2, &[]);
            p.dispatch_workgroups(1, 1, 1);
        }
        q.submit([e.finish()]);
    };
    dispatch(&g2, 4);
    let raw = read(d, q, &table);
    let u = |i: usize| u32::from_le_bytes(raw[i * 4..(i + 1) * 4].try_into().unwrap());
    assert_eq!([u(7), u(8) >> 8, u(10), u(11)], [37, 3, 0, 4]);
    let oracle = wall_oracle();
    let mut worst = 0f32;
    let actual = std::array::from_fn::<[f32; 3], 6, _>(|k| {
        std::array::from_fn(|j| f32::from_bits(u(20 + k * 4 + j)))
    });
    for k in 0..6 {
        for j in 0..3 {
            worst = worst.max((actual[k][j] - oracle[k][j]).abs());
        }
    }
    eprintln!("256-ray projection GPU={actual:?} CPU={oracle:?} max_error={worst:.7}");
    assert!(
        worst < 0.00015,
        "each of the six lobe energies must match a projected hemisphere"
    );
    // Saturation is idempotent even if a stale job is submitted.
    dispatch(&g2, 1);
    assert_eq!(read(d, q, &table), raw);
    // A corrupt material table invalidates the batch, never promotes an error to sky.
    let mut corrupt = wall(2.);
    corrupt[12..16].copy_from_slice(&4096f32.to_le_bytes());
    let bad = make(
        d,
        "corrupt material offset",
        &corrupt,
        BufferUsages::STORAGE,
    );
    let invalid = bind(d, &pipe, 2, &[(6, &bad)]);
    q.write_buffer(&table, 0, &init);
    dispatch(&invalid, 1);
    let failed = read(d, q, &table);
    assert_eq!(&failed[40..48], &words(&[5, 0]));
}

fn check_overflow(d: &Device, q: &Queue, options: crate::bvh::ProxyBvhOptions) {
    let src = r#"
#import "ambient_cube_lookup.wgsl"
@group(2) @binding(8) var<storage,read_write> decisions:array<u32>;
@compute @workgroup_size(1)
fn check() {
    var p:AcProbe;p.flags=vec4u(255,9,0,4);
    for(var k=0u;k<8u;k++){p.ids[k]=k;}
    decisions[0]=u32(ac_visible(p,vec3f(0),vec3f(1,0,0),vec3f(-1,0,0)));
    decisions[1]=u32(ac_visible(p,vec3f(0),vec3f(1,0,1),vec3f(0,0,-1)));
    decisions[2]=u32(ac_visible(p,vec3f(0),vec3f(.5,0,0),vec3f(-1,0,0)));
    decisions[3]=u32(ac_receiver_in_sphere(vec3f(.5,0,0)));       // definite interior
    decisions[4]=u32(ac_receiver_in_sphere(vec3f(.5,.025,0)));    // outside
    decisions[5]=u32(ac_receiver_in_sphere(vec3f(.5,.020,0)));    // tangent: not a certificate
    decisions[6]=u32(ac_receiver_in_sphere(vec3f(.5,.0195,0)));   // inside precision guard
    decisions[7]=u32(ac_receiver_in_sphere(vec3f(.5,.018,0)));    // 2 mm inside
    decisions[8]=u32(ac_receiver_in_sphere(vec3f(.5,0,.03)));     // empty AABB interior
}
"#;
    let m = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(
            crate::resources::resolve_hybrid_gi_program(src, false, options).into(),
        ),
    });
    let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &m,
        entry_point: Some("check"),
        compilation_options: Default::default(),
        cache: None,
    });
    // 8 certified candidates miss these rays; the omitted ninth opaque sphere blocks
    // both a crossing and a receiver inside it. The oblique ray must remain clear.
    let mut rows = vec![[9., 0., 8., 26.]];
    for i in 0..8 {
        rows.push([0.3 + i as f32 * 0.05, 0.3, 0., 0.03]);
    }
    rows.push([0.5, 0., 0., 0.02]);
    let lo = [0.1, -0.1, -0.1];
    let hi = [0.9, 0.4, 0.1];
    let row = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
    // Interior left links may be plain, carry a fractional near-order axis or be
    // threaded subtree escape links. Right links and physical leaf layout stay fixed.
    let near = if options.near_first { 0.25 } else { 0. };
    let (a, b) = if options.threaded {
        (8., 6.)
    } else {
        (1. + near, 2. + near)
    };
    rows.extend([row(lo, a), row(hi, 6.), row(lo, b), row(hi, 4.)]);
    for i in [0, 3, 6] {
        rows.extend([
            row(lo, -1.),
            row(hi, 3.),
            [i as f32, (i + 1) as f32, (i + 2) as f32, 0.],
            [0.; 4],
        ]);
    }
    rows.resize(26 + 9 * 3, [0.; 4]);
    let proxy = make(
        d,
        "9 overflow blockers",
        bytemuck::cast_slice(&rows),
        BufferUsages::STORAGE,
    );
    let out = make(
        d,
        "3 decisions",
        &[0; 36],
        BufferUsages::STORAGE | BufferUsages::COPY_SRC,
    );
    let g0 = bind(d, &pipe, 0, &[]);
    let g1 = bind(d, &pipe, 1, &[]);
    let g2 = bind(d, &pipe, 2, &[(6, &proxy), (8, &out)]);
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
    assert_eq!(read(d, q, &out), words(&[0, 1, 0, 1, 0, 0, 0, 1, 0]));
}

fn check_terrain_sign_and_witness(d: &Device, q: &Queue) {
    use graphon_sdf::{
        clipmap::{ClipmapConfig, ClipmapSource, GpuSdfClipmap},
        terrain::{TerrainConfig, TerrainField, TerrainInput},
    };
    // One finite, upward-wound triangle. (3.5,3.5) is a real hole in its tile.
    let points = [[0.1, 0.65, 0.1], [0.1, 0.65, 3.8], [3.8, 0.65, 0.1]];
    let input = TerrainInput {
        owner: 5,
        identity: "one finite terrain triangle",
        revision: 1,
        transform: glam::Mat4::IDENTITY,
        positions: &points,
        indices: &[0, 1, 2],
    };
    let f = TerrainField::bake(&[input], TerrainConfig::testing()).unwrap();
    assert_eq!(f.tiles.len(), 1);
    let tile = &f.tiles[0];
    let base = 10u32;
    let row = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
    let mut arena = vec![
        [1., 1., 2., (base as usize + f.words.len()) as f32],
        [3.5, 1.5, 0.5, 0.15],
        row(tile.min, -1.),
        row(tile.max, (base + tile.start) as f32),
        [0.; 4],
        [0.; 4],
        row(tile.min, -1.),
        row([tile.max[0], tile.max[1].max(1.65), tile.max[2]], 2.),
        [0., 1., 0., 0.],
        [0.; 4],
    ];
    arena.extend_from_slice(&f.words);
    arena.extend([
        [0.; 4],
        [0.; 4],
        [0.; 4],
        [0.; 4],
        [2., 0., 0., 0.],
        [0.; 4],
    ]);
    let geo = make(
        d,
        "validated terrain triangle",
        bytemuck::cast_slice(&arena),
        BufferUsages::STORAGE,
    );
    let src = ClipmapSource::prepare(&f).unwrap();
    let mut clip = GpuSdfClipmap::new(
        d,
        ClipmapConfig {
            pages_per_frame: 32,
            ..Default::default()
        },
        &src,
        &geo,
        base,
    )
    .unwrap();

    let mut root = include_str!("../../../../shaders/ambient_cube_update.wgsl").to_owned();
    root.push_str(
        r#"
@group(2) @binding(8) var<storage,read_write> decisions:array<vec4u>;
@compute @workgroup_size(1)
fn check_ground() {
    let a=ac_classify(vec3i(0,-1,0),0u,37);
    let b=ac_classify(vec3i(0,0,0),0u,37);
    let h=ac_classify(vec3i(3,-1,3),0u,37);
    let above=ac_classify(vec3i(0,1,0),0u,37);
    decisions[0]=vec4u(a.flags.z,b.flags.x>>8u,h.flags.z,above.flags.z);
    decisions[1]=vec4u(u32(ac_placement_witness(vec3f(.5,-.5,.5))),
                        u32(ac_blocks(1u,vec3f(.7,.7,.7),vec3f(0,-.05005,0),vec3f(0,1,0))),
                        u32(ac_blocks(1u,vec3f(.7,.7,.7),vec3f(0,-.04995,0),vec3f(0,1,0))),
                        u32(ac_placement_witness(vec3f(.5,1.5,.5))));
    // Terrain-free is not scene-free: a retained sphere overlaps the original probe.
    let grass=ac_classify(vec3i(3,1,0),0u,37);
    decisions[2]=vec4u(grass.flags.x>>8u,grass.flags.z,
                        u32(ac_blocks(0u,vec3f(3.5,1.5,0),vec3f(0,0,.5),vec3f(0,1,0))),
                        u32(ac_placement_witness(vec3f(3.5,1.5,.5))));
}
"#,
    );
    let module = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(hybrid_source(&root, true).into()),
    });
    let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("check_ground"),
        compilation_options: Default::default(),
        cache: None,
    });
    let out = make(
        d,
        "ground evidence",
        &[0; 48],
        BufferUsages::STORAGE | BufferUsages::COPY_SRC,
    );
    let cb = clip.bindings();
    let control = make(
        d,
        "matching clip source",
        &words(&[cb.source_key as u32, (cb.source_key >> 32) as u32, 1, 0]),
        BufferUsages::UNIFORM,
    );
    let g0 = bind(d, &pipe, 0, &[]);
    let g1 = bind(d, &pipe, 1, &[]);
    let mk = |binding, resource| BindGroupEntry { binding, resource };
    let g2 = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(2),
        entries: &[
            mk(0, cb.params.as_entire_binding()),
            mk(1, cb.tags.as_entire_binding()),
            mk(2, cb.expected.as_entire_binding()),
            mk(3, BindingResource::TextureView(cb.fields[0])),
            mk(4, BindingResource::TextureView(cb.fields[1])),
            mk(5, BindingResource::TextureView(cb.fields[2])),
            mk(6, geo.as_entire_binding()),
            mk(7, control.as_entire_binding()),
            mk(8, out.as_entire_binding()),
        ],
    });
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
        read(d, q, &out)
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect::<Vec<_>>()
    };
    let cold = query();
    // Real production brick baker, source key and generation tables. "Warm" is proven
    // by the measured valid witness above AND below, not inferred from a frame count.
    let eye = [0.5, -0.5, 0.5];
    for _ in 0..24 {
        let mut e = d.create_command_encoder(&Default::default());
        clip.encode(d, &mut e, Some(eye));
        q.submit([e.finish()]);
    }
    let warm = query();
    eprintln!("terrain underground/relocated/hole/above; below witness, ±50um receiver blockers, above witness: cold={cold:?} warm={warm:?}");
    assert_eq!(cold, [4, 1, 0, 0, 0, 1, 0, 0, 1, 0, 1, 0]);
    assert_eq!(warm, [4, 1, 0, 0, 1, 1, 0, 1, 1, 0, 1, 1]);
}
