//! Independent double-precision check of each directly sampled GPU clearance.
use super::*;
use glam::DVec3;
#[allow(dead_code)]
#[path = "../../../../../../graphon_sdf/tests/support/oracle.rs"]
mod oracle;

pub(super) fn check_witness(fx: &Gpu) {
    let snap = scene();
    let mut triangles = Vec::new();
    for inst in snap.instances.iter() {
        let asset = snap.meshes.asset(inst.mesh);
        if !asset.name.contains("#Terrain.") {
            continue;
        }
        for face in asset.cpu.indices.chunks_exact(3) {
            let at = |i: u32| {
                let v = asset.cpu.vertices[i as usize];
                DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64)
            };
            triangles.push([at(face[0]), at(face[1]), at(face[2])]);
        }
    }
    let mut seed = 0x94a9e3fbu32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ((seed >> 8) as f32) / (1u32 << 24) as f32
    };
    let mut points = Vec::<[f32; 4]>::new();
    for i in 0..12288 {
        let x = (rnd() - 0.5) * 64.;
        let z = (rnd() - 0.5) * 64.;
        let y = x * 0.1 + (rnd() - 0.5) * 8.;
        points.push([x, y, z, 1.]);
        if i % 16 == 0 {
            points.push([x.round(), y, z, 1.]);
        } // incl brick planes / neighbours
    }
    // Include far-window transitions and deliberately absent terrain columns;
    // random off-grid points and the two connected samples around a brick face are
    // tested against the same full triangle oracle, independent of which level wins.
    for i in 0..4096 {
        let side = if i % 2 == 0 { -1. } else { 1. };
        let x = side * (32. + rnd() * 29.);
        let y = (rnd() - 0.5) * 7.;
        let z = (rnd() - 0.5) * 105.;
        points.push([x, y, z, 1.]);
        if i % 32 == 0 {
            let face = (x / 8.).round() * 8.;
            for neighbor in [face - 0.0001, face, face + 0.0001] {
                points.push([neighbor, y, z, 1.]);
            }
        }
    }
    for i in 0..256 {
        let x = 3.0 + 2. * i as f32 / 255.;
        for off in [-0.002, 0., 0.002, 0.004, 0.006] {
            points.push([x, x * 0.1 + off, 0.001, 1.]);
        }
    }
    let shader = format!(
        r#"
{}
{}
struct HybridControl {{source_key:vec2u,max_steps:u32,ray_count:u32}}
@group(0) @binding(2) var<uniform> hybrid_control:HybridControl;
@group(0) @binding(0) var<storage,read> witness_points:array<vec4f>;
@group(0) @binding(1) var<storage,read_write> witness_result:array<vec4f>;
@compute @workgroup_size(64) fn check(@builtin(global_invocation_id) id:vec3u) {{
    if id.x>=arrayLength(&witness_points) {{return;}}
    let s=hybrid_query(witness_points[id.x].xyz);
    witness_result[id.x]=vec4f(s.clearance,f32(s.valid),f32(s.level),f32(s.reason));
}}
"#,
        graphon_sdf::clipmap::CLIPMAP_QUERY,
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../shaders/hybrid_trace_cache.wgsl"
        ))
    );
    let d = &fx.d;
    let m = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(shader.into()),
    });
    let p = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &m,
        entry_point: Some("check"),
        compilation_options: Default::default(),
        cache: None,
    });
    let input = d.create_buffer_init(&util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&points),
        usage: BufferUsages::STORAGE,
    });
    let n = points.len() as u64 * 16;
    let buf = |usage| {
        d.create_buffer(&BufferDescriptor {
            label: None,
            size: n,
            usage,
            mapped_at_creation: false,
        })
    };
    let out = buf(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let read = buf(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    fn bv(i: u32, b: &Buffer) -> BindGroupEntry<'_> {
        BindGroupEntry {
            binding: i,
            resource: b.as_entire_binding(),
        }
    }
    fn tv(i: u32, t: &TextureView) -> BindGroupEntry<'_> {
        BindGroupEntry {
            binding: i,
            resource: BindingResource::TextureView(t),
        }
    }
    let group = |i, entries: &[BindGroupEntry<'_>]| {
        d.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &p.get_bind_group_layout(i),
            entries,
        })
    };
    let io = group(0, &[bv(0, &input), bv(1, &out)]);
    let empty = group(1, &[]);
    let c = fx.c.bindings();
    let cache = group(
        2,
        &[
            bv(0, c.params),
            bv(1, c.tags),
            bv(2, c.expected),
            tv(3, c.fields[0]),
            tv(4, c.fields[1]),
            tv(5, c.fields[2]),
        ],
    );
    let mut e = d.create_command_encoder(&Default::default());
    {
        let mut pass = e.begin_compute_pass(&Default::default());
        pass.set_pipeline(&p);
        pass.set_bind_group(0, &io, &[]);
        pass.set_bind_group(1, &empty, &[]);
        pass.set_bind_group(2, &cache, &[]);
        pass.dispatch_workgroups((points.len() as u32).div_ceil(64), 1, 1);
    }
    e.copy_buffer_to_buffer(&out, 0, &read, 0, n);
    fx.q.submit([e.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let m = read.slice(..).get_mapped_range().unwrap();
    let values: &[[f32; 4]] = bytemuck::cast_slice(&m);
    let mut valid = [0; 3];
    let mut positive = 0;
    let mut invalid = 0;
    let mut max_excess = 0.0f64;
    for (&point, &s) in points.iter().zip(values) {
        if s[1] == 0. {
            invalid += 1;
            assert_eq!(s[0], 0.);
            continue;
        }
        valid[s[2] as usize] += 1;
        if s[0] > 0. {
            positive += 1;
        }
        let p = DVec3::new(point[0] as f64, point[1] as f64, point[2] as f64);
        let truth = oracle::sample(p, &triangles, false).d;
        max_excess = max_excess.max(s[0] as f64 - truth);
        assert!(
            s[0] as f64 <= truth + 1e-8,
            "unsafe nearest-lattice clearance at {point:?}: {s:?}, oracle {truth}"
        );
    }
    println!("physical clearance oracle: n={} valid/level={valid:?} positive={positive} unknown={invalid} max_unsafe_excess={max_excess:.9} m",points.len());
    assert!(valid.iter().all(|n| *n > 300) && positive > 1000 && invalid > 300);
}
