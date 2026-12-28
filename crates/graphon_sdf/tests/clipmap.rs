use glam::{DVec3, Mat4};
use graphon_sdf::{
    clipmap::*,
    terrain::{TerrainConfig, TerrainField, TerrainInput, TERRAIN_QUERY},
};
use wgpu::util::DeviceExt;
#[allow(dead_code)]
#[path = "support/oracle.rs"]
mod oracle;
const CHECK: &str = r#"
@group(0) @binding(0) var<uniform> clip_params:ClipParams;
@group(0) @binding(1) var<storage,read> clip_tags:array<vec4u>;
@group(0) @binding(2) var<storage,read> clip_expected:array<u32>;
@group(0) @binding(3) var clip_l0:texture_3d<f32>;@group(0) @binding(4) var clip_l1:texture_3d<f32>;@group(0) @binding(5) var clip_l2:texture_3d<f32>;
@group(0) @binding(6) var<storage,read> points:array<vec4f>;
@group(0) @binding(7) var<storage,read_write> result:array<vec4f>;
@compute @workgroup_size(32) fn check(@builtin(global_invocation_id) id:vec3u){
    if id.x>=arrayLength(&points){return;}let q=points[id.x];var s=clip_sample(q.xyz);
    if q.w>=0.{s=clip_level(q.xyz,u32(q.w));}let i=id.x*2u;
    result[i]=vec4f(s.distance,s.clearance,f32(s.level),f32(s.valid));
    result[i+1u]=vec4f(f32(s.signed_valid),s.coarse_weight,f32(s.reason),0.);
}
"#;
#[test]
fn dense_r16_three_cascades_are_twelve_mib() {
    assert_eq!(FIELD_BYTES, 3 * 128u64.pow(3) * 2);
    assert_eq!(FIELD_BYTES, 12 << 20);
    let cfg = ClipmapConfig::default();
    let limits = wgpu::Limits::default();
    let m = cfg.requirements(&limits, 65536, 8_449_904).unwrap();
    assert_eq!(m.staging, 131072);
    assert_eq!(m.fields, FIELD_BYTES);
    for b in [0, 65] {
        assert!(ClipmapConfig {
            pages_per_frame: b,
            ..cfg
        }
        .requirements(&limits, 4, 4)
        .is_err());
    }
    assert!(ClipmapConfig {
        total_budget_bytes: FIELD_BYTES,
        ..cfg
    }
    .requirements(&limits, 4, 4)
    .is_err());
    let mut l = limits.clone();
    l.max_texture_dimension_3d = 64;
    assert!(cfg.requirements(&l, 4, 4).is_err());
    let mut l = limits.clone();
    l.max_storage_buffers_per_shader_stage = 5;
    assert!(cfg.requirements(&l, 4, 4).is_err());
}
#[test]
fn production_shaders_parse() {
    for s in [
        format!("{CLIPMAP_BUILD}\n{TERRAIN_QUERY}"),
        format!("{CHECK}\n{CLIPMAP_QUERY}"),
    ] {
        let m =
            naga::front::wgsl::parse_str(&s).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&s)));
        let v = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&m);
        if let Err(e) = v {
            panic!("{}", e.emit_to_string(&s));
        }
    }
}
struct Rig {
    d: wgpu::Device,
    q: wgpu::Queue,
    p: wgpu::ComputePipeline,
}
impl Rig {
    fn new() -> Self {
        Self::device(false)
    }
    fn device(timed: bool) -> Self {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        desc.backends = wgpu::Backends::VULKAN;
        let i = wgpu::Instance::new(desc);
        let a = pollster::block_on(i.request_adapter(&Default::default())).unwrap();
        let info = a.get_info();
        println!(
            "clipmap hardware: {} {:?} {:?} {}",
            info.name, info.backend, info.device_type, info.driver_info
        );
        assert!(matches!(
            info.device_type,
            wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
        ));
        let f = if timed {
            wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        };
        let (d, q) = pollster::block_on(a.request_device(&wgpu::DeviceDescriptor {
            required_features: f,
            ..Default::default()
        }))
        .unwrap();
        let m = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(format!("{CHECK}\n{CLIPMAP_QUERY}").into()),
        });
        let p = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &m,
            entry_point: Some("check"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { d, q, p }
    }
    fn buf(&self, data: &[u8]) -> wgpu::Buffer {
        self.d
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                usage: wgpu::BufferUsages::STORAGE,
                contents: data,
            })
    }
    fn arena(&self, f: &TerrainField, base: u32) -> wgpu::Buffer {
        let mut p = vec![[0.; 4]; base as usize];
        p.extend_from_slice(&f.words);
        self.buf(bytemuck::cast_slice(&p))
    }
    fn update(
        &self,
        c: &mut GpuSdfClipmap,
        eye: Option<[f32; 3]>,
        suspended: bool,
    ) -> ClipmapFrame {
        let mut e = self.d.create_command_encoder(&Default::default());
        let r = if suspended {
            c.encode_suspended(&self.d, &mut e, eye.unwrap())
        } else {
            c.encode(&self.d, &mut e, eye)
        };
        self.q.submit([e.finish()]);
        r
    }
    fn fill(&self, c: &mut GpuSdfClipmap, eye: [f32; 3], max: u32) -> ClipmapFrame {
        let mut f = ClipmapFrame::default();
        for ix in 0..max {
            f = self.update(c, Some(eye), false);
            if f.pending == 0 {
                break;
            }
            if ix % 12 == 11 {
                self.d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
        }
        f
    }
    fn raw_fields(&self, c: &GpuSdfClipmap) -> Vec<u16> {
        let read = self.d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: FIELD_BYTES,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut e = self.d.create_command_encoder(&Default::default());
        for (l, t) in c.field_textures().into_iter().enumerate() {
            e.copy_texture_to_buffer(
                t.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: l as u64 * (FIELD_BYTES / 3),
                        bytes_per_row: Some(256),
                        rows_per_image: Some(128),
                    },
                },
                t.size(),
            );
        }
        self.q.submit([e.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        self.d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        bytemuck::cast_slice(&slice.get_mapped_range().unwrap()).to_vec()
    }
    fn probe(&self, c: &GpuSdfClipmap, ps: &[[f32; 4]]) -> Vec<[f32; 8]> {
        self.probe_with(&self.p, c, ps)
    }
    fn probe_with(
        &self,
        pipeline: &wgpu::ComputePipeline,
        c: &GpuSdfClipmap,
        ps: &[[f32; 4]],
    ) -> Vec<[f32; 8]> {
        let d = &self.d;
        let b = c.bindings();
        let src = self.buf(bytemuck::cast_slice(ps));
        let bytes = ps.len() as u64 * 32;
        let mk = |usage| {
            d.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        let dst = mk(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let read = mk(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let mut entries: Vec<_> = [b.params, b.tags, b.expected]
            .into_iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect();
        for (i, t) in b.fields.into_iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: 3 + i as u32,
                resource: wgpu::BindingResource::TextureView(t),
            });
        }
        for (i, b) in [&src, &dst].into_iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: 6 + i as u32,
                resource: b.as_entire_binding(),
            });
        }
        let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut e = d.create_command_encoder(&Default::default());
        {
            let mut p = e.begin_compute_pass(&Default::default());
            p.set_pipeline(pipeline);
            p.set_bind_group(0, &group, &[]);
            p.dispatch_workgroups((ps.len() as u32).div_ceil(32), 1, 1);
        }
        e.copy_buffer_to_buffer(&dst, 0, &read, 0, bytes);
        self.q.submit([e.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        bytemuck::cast_slice(&slice.get_mapped_range().unwrap()).to_vec()
    }
}
struct Part {
    owner: u32,
    name: String,
    v: Vec<[f32; 3]>,
    i: Vec<u32>,
    revision: u64,
}
impl Part {
    fn input(&self) -> TerrainInput<'_> {
        TerrainInput {
            owner: self.owner,
            identity: &self.name,
            transform: Mat4::IDENTITY,
            revision: self.revision,
            positions: &self.v,
            indices: &self.i,
        }
    }
    fn plane(owner: u32, rect: [f32; 4], h: f32, slope: f32) -> Self {
        let [x0, z0, x1, z1] = rect;
        let p = |x, z| [x, h + x * slope, z];
        Self {
            owner,
            name: format!("plane-{owner}"),
            v: vec![p(x0, z0), p(x1, z0), p(x0, z1), p(x1, z1)],
            i: vec![0, 2, 1, 1, 2, 3],
            revision: 1,
        }
    }
}
fn field(parts: &[Part]) -> TerrainField {
    TerrainField::bake(
        &parts.iter().map(Part::input).collect::<Vec<_>>(),
        TerrainConfig::testing(),
    )
    .unwrap()
}
fn tris(parts: &[Part]) -> Vec<oracle::Tri> {
    parts
        .iter()
        .flat_map(|m| {
            m.i.chunks_exact(3).map(|ids| {
                std::array::from_fn(|i| DVec3::from_array(m.v[ids[i] as usize].map(f64::from)))
            })
        })
        .collect()
}
#[test]
#[ignore = "requires physical Vulkan GPU"]
fn hardware_signed_clearance_generation_and_transitions() {
    let rig = Rig::new();
    let mut parts = vec![
        Part::plane(1, [-72., -72., -6., 72.], 0., 0.07),
        Part::plane(2, [3., 3., 5., 5.], 1.2, 0.),
        Part::plane(3, [-4., -72., 72., 72.], 0., 0.07),
        Part::plane(4, [-6., -72., -4., 6.], 0., 0.07),
        Part::plane(5, [-6., 8., -4., 72.], 0., 0.07),
    ];
    let mut dense = Part::plane(6, [-5.9, 6.1, -5.1, 7.9], 0.2, 0.);
    dense.i = dense.i.repeat(230);
    parts.push(dense);
    let f = field(&parts);
    let src = ClipmapSource::prepare(&f).unwrap();
    let arena = rig.arena(&f, 19);
    let cfg = ClipmapConfig {
        pages_per_frame: 64,
        ..Default::default()
    };
    let mut c = GpuSdfClipmap::new(&rig.d, cfg, &src, &arena, 19).unwrap();
    assert!(c.field_textures().iter().all(|t| t.size()
        == wgpu::Extent3d {
            width: 128,
            height: 128,
            depth_or_array_layers: 128
        }
        && t.format() == wgpu::TextureFormat::R16Float));
    let eye = [0.; 3];
    let warm = rig.fill(&mut c, eye, 200);
    assert_eq!(warm.resident, 12288);
    assert_eq!(warm.pending, 0);
    assert!(!c.needs_encode(Some([0.01; 3])));
    let idle = rig.update(&mut c, Some(eye), false);
    assert_eq!(idle.built, 0);
    let mut ps = Vec::new();
    for i in -28..=28 {
        for j in -5..=5 {
            for y in [-0.625, 0.125, 0.625] {
                ps.push([i as f32 * 0.5 + 0.125, y, j as f32 * 0.5 + 0.125, 0.]);
            }
        }
    }
    let mut probes = ps.clone();
    for i in -255..=255 {
        probes.push([i as f32 * 0.245 + 0.11, 0.413, -1.2, -1.]);
    }
    let truth = tris(&parts);
    let res = rig.probe(&c, &probes);
    let mut max_err = 0.0f64;
    let mut blending = 0;
    let mut signs = 0;
    for (i, (q, s)) in probes.iter().zip(&res).enumerate() {
        assert_eq!(s[3], 1., "unexpected unknown at {q:?} : {s:?}");
        let p = DVec3::new(q[0] as f64, q[1] as f64, q[2] as f64);
        let unsigned = oracle::sample(p, &truth, false).d;
        assert!(s[1] as f64 <= unsigned + 1e-6);
        if i < ps.len() {
            let d = unsigned.min(2.) * if q[1] < q[0] * 0.07 { -1. } else { 1. };
            max_err = max_err.max((d - s[0] as f64).abs());
            if d.abs() > 0.02 {
                assert_eq!(s[4], 1.);
                signs += 1;
            }
        }
        if s[5] > 0. && s[5] < 1. {
            blending += 1;
        }
    }
    assert!(max_err < 0.0011 && blending > 0);
    let coords = [
        [4., 1.4, 4., -1.],
        [-10.125, 0.625, -10.125, 0.],
        [3.625, 1.375, 4.125, 0.],
    ];
    let initial = rig.probe(&c, &coords);
    assert_eq!(initial[0][3], 0.);
    assert_eq!(initial[0][6], 3.);
    let crowded = rig.probe(&c, &[[-5.625, 0.625, 6.625, 0.]]);
    assert_eq!((crowded[0][3], crowded[0][1], crowded[0][6]), (0., 0., 4.));
    let hole = rig.probe(&c, &[[-4.875, 6.125, 6.875, 0.]]);
    assert_eq!((hole[0][3], hole[0][1], hole[0][6]), (0., 0., 3.));
    let original = rig.raw_fields(&c);
    let partial = rig.update(&mut c, Some([2., 0., 0.]), true);
    assert_eq!(partial.exposed, [256, 0, 0]);
    assert_eq!(partial.resident_by_level[0], 3840);
    assert_eq!(rig.probe(&c, &coords)[1], initial[1]); // overlap untouched, bitwise
    rig.fill(&mut c, [2., 0., 0.], 8);
    let shifted = rig.raw_fields(&c);
    let mut retained = 0;
    let mut replaced = 0;
    for (i, (a, b)) in original.iter().zip(&shifted).enumerate() {
        if i >= 128usize.pow(3) || !(64..72).contains(&(i % 128)) {
            assert_eq!(a, b, "overlap voxel {i}");
            retained += 1;
        } else if a != b {
            replaced += 1;
        }
    }
    assert!(replaced > 0);
    println!(
        "overlap bitwise {retained} retained voxels; {replaced} different newly exposed voxels"
    );
    c.invalidate_bounds(&[([3., 0., 3.], [5., 2., 5.])]);
    let hold = rig.update(&mut c, Some([2., 0., 0.]), true);
    assert!(hold.invalidated > 0 && hold.resident > 0);
    let stale = rig.probe(&c, &coords);
    assert_eq!(stale[1], initial[1]);
    assert_eq!(stale[2][3], 0.);
    parts[1] = Part::plane(2, [28., 3., 30., 5.], 1.2, 0.);
    parts[1].revision += 1;
    let next = field(&parts);
    let ns = ClipmapSource::prepare(&next).unwrap();
    let buf = rig.arena(&next, 9);
    c.set_source(&rig.d, &ns, &buf, 9).unwrap();
    rig.fill(&mut c, [2., 0., 0.], 200);
    let updated = rig.probe(&c, &coords);
    assert_eq!(updated[1], initial[1]);
    assert_eq!(updated[2][3], 1.);
    let low = rig.update(&mut c, Some([-126., 0., 0.]), true);
    assert_eq!(low.resident, 0);
    assert_eq!(low.exposed, [4096; 3]);
    let alias = rig.probe(
        &c,
        &[
            [-125.875, 0.625, -0.125, 0.],
            [-125.75, 0.25, -0.25, 1.],
            [-125.5, 0.5, -0.5, 2.],
        ],
    );
    assert!(alias.iter().all(|s| s[3] == 0. && s[1] == 0.));
    // A -> B (no field rebuild) -> edit at A while B is active -> A, still no rebuild.
    // The local edit cannot touch the B window. The old A payload/tag physically survives,
    // but no pending page may be advertised as current on returning to that absolute brick.
    let old_a = updated[2];
    assert_eq!(old_a[3], 1.);
    c.set_source(&rig.d, &src, &arena, 19).unwrap();
    let back = rig.update(&mut c, Some([2., 0., 0.]), true);
    assert_eq!(back.resident, 0);
    let stale_a = rig.probe(&c, &coords);
    assert_eq!(
        stale_a[2][3], 0.,
        "ABA resurrected source A: {:?}",
        stale_a[2]
    );
    rig.update(&mut c, None, false);
    assert_eq!(rig.probe(&c, &coords)[1][3], 0.);
    println!("full={} stationary={} negative-alias rejections={} signed={} blend={} max lattice error={max_err:.9} memory={:?}",warm.resident,idle.built,alias.len(),signs,blending,c.memory());
}

#[path = "support/terrain_dump.rs"]
mod terrain_dump;
fn timestamp(e: &mut wgpu::CommandEncoder, qs: &wgpu::QuerySet, id: u32) {
    let _mark = e.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("acceptance timing marker"),
        timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
            query_set: qs,
            beginning_of_pass_write_index: Some(id),
            end_of_pass_write_index: None,
        }),
    });
}
/// Independent f64 projected-column sign. Multiple surfaces/undersides do not define a solid.
fn projected_height(p: DVec3, tris: &[oracle::Tri]) -> Option<f64> {
    let mut height: Option<f64> = None;
    for &[a, b, c] in tris {
        let u = b - a;
        let v = c - a;
        let d = u.x * v.z - u.z * v.x;
        if d.abs() < 1e-14 {
            continue;
        }
        let w = p - a;
        let t = (w.x * v.z - w.z * v.x) / d;
        let s = (u.x * w.z - u.z * w.x) / d;
        if t < -1e-8 || s < -1e-8 || t + s > 1. + 1e-8 {
            continue;
        }
        let h = a.y + t * u.y + s * v.y;
        if d > 0. || height.is_some_and(|other| (other - h).abs() > 1.0e-6f64) {
            return None;
        }
        height = Some(h);
    }
    height
}
fn quant(v: &[f64], q: f64) -> f64 {
    v[((v.len() - 1) as f64 * q).round() as usize]
}
#[test]
#[ignore = "real Vulkan GPU, GRAPHON_TERRAIN_ORACLE_DUMP (test_terrain resolved triangles)"]
fn hardware_actual_terrain_coverage_accuracy_and_default_budget() {
    let rig = Rig::device(true);
    let data = terrain_dump::load();
    let parts: Vec<Part> = data
        .into_iter()
        .map(|(owner, name, v, i)| Part {
            owner,
            name,
            v,
            i,
            revision: 1,
        })
        .collect();
    let truth = tris(&parts);
    let field = TerrainField::bake(
        &parts.iter().map(Part::input).collect::<Vec<_>>(),
        TerrainConfig::default(),
    )
    .unwrap();
    let start = std::time::Instant::now();
    let src = ClipmapSource::prepare(&field).unwrap();
    let prep_ms = start.elapsed().as_secs_f64() * 1000.;
    let arena = rig.arena(&field, 13);
    let cfg = ClipmapConfig::default();
    let start = std::time::Instant::now();
    let mut c = GpuSdfClipmap::new(&rig.d, cfg, &src, &arena, 13).unwrap();
    println!("CPU validated source index {:.3}ms, GPU resources/pipelines create {:.3}ms (driver cache not cleared)",prep_ms,start.elapsed().as_secs_f64()*1000.);
    let eye = [94.540215, 3.331926, -41.794415];
    let num = 12288 / cfg.pages_per_frame;
    let n = num + 8;
    let qs = rig.d.create_query_set(&wgpu::QuerySetDescriptor {
        label: None,
        ty: wgpu::QueryType::Timestamp,
        count: n * 2,
    });
    let mut last = ClipmapFrame::default();
    for frame in 0..n {
        let mut e = rig.d.create_command_encoder(&Default::default());
        timestamp(&mut e, &qs, frame * 2);
        last = c.encode(&rig.d, &mut e, Some(eye));
        timestamp(&mut e, &qs, frame * 2 + 1);
        assert!(last.built <= cfg.pages_per_frame);
        if frame >= num {
            assert_eq!(last.built, 0);
            assert!(!c.needs_encode(Some(eye)));
        }
        rig.q.submit([e.finish()]);
        if frame % 16 == 15 {
            rig.d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
    }
    assert_eq!(last.resident, 12288);
    let sz = u64::from(n) * 16;
    let mk = |usage| {
        rig.d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: sz,
            usage,
            mapped_at_creation: false,
        })
    };
    let resolve = mk(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
    let read = mk(wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);
    let mut e = rig.d.create_command_encoder(&Default::default());
    e.resolve_query_set(&qs, 0..n * 2, &resolve, 0);
    e.copy_buffer_to_buffer(&resolve, 0, &read, 0, sz);
    rig.q.submit([e.finish()]);
    let slice = read.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    rig.d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let rg = slice.get_mapped_range().unwrap();
    let ts: &[u64] = bytemuck::cast_slice(&rg);
    let ms = rig.q.get_timestamp_period() as f64 * 1e-6;
    let raw: Vec<f64> = ts
        .chunks_exact(2)
        .map(|p| p[1].saturating_sub(p[0]) as f64 * ms)
        .collect();
    if let Some(path) = std::env::var_os("GRAPHON_CLIPMAP_TIMINGS") {
        let mut s = String::from("step,built,gpu_ms\n");
        for (i, &t) in raw.iter().enumerate() {
            s += &format!(
                "{i},{},{t:.8}\n",
                if i < num as usize {
                    cfg.pages_per_frame
                } else {
                    0
                }
            );
        }
        std::fs::write(path, s).unwrap();
    }
    let mut dist = raw[8..num as usize].to_vec();
    dist.sort_by(f64::total_cmp);
    let mut nul = raw[num as usize..].to_vec();
    nul.sort_by(f64::total_cmp);
    println!("Actual: {} owners, {} triangles, {} source bytes, memory {:?}, GPU cold first {:.6}ms, 8 bricks/update p50/p95/p99 {:.6}/{:.6}/{:.6}ms over {} updates; no-command marker p50 {:.6}ms",parts.len(),truth.len(),field.bytes(),c.memory(),raw[0],quant(&dist,0.5),quant(&dist,0.95),quant(&dist,0.99),dist.len(),quant(&nul,0.5));
    let mut ps = Vec::new();
    let mut near = Vec::new();
    for l in 0..3 {
        let size = 0.25f32 * (1u32 << l) as f32;
        let scale = size as f64;
        let origin = eye.map(|x| (x / (8. * size)).floor() as i32 * 8 - 64);
        for z in 0..24 {
            for y in 0..24 {
                for x in 0..24 {
                    let v = [x, y, z];
                    let p: [f32; 3] = std::array::from_fn(|i| {
                        (origin[i] as f32 + (v[i] * 5 + 4) as f32 + 0.5) * size
                    });
                    ps.push([p[0], p[1], p[2], l as f32]);
                }
            }
        }
        let mut count = 0;
        for i in 0..truth.len() {
            let tri = truth[(i * 1543 + 121) % truth.len()];
            let mut p = tri[0] * 0.26 + tri[1] * 0.31 + tri[2] * 0.43;
            p.y += [-0.8, 0.06, 0.5, 2.1][i % 4];
            let g = p.to_array().map(|x| (x / scale).floor() as i32);
            if (0..3).any(|k| g[k] < origin[k] + 1 || g[k] >= origin[k] + 126) {
                continue;
            }
            let q = g.map(|i| (i as f32 + 0.5) * size);
            near.push([q[0], q[1], q[2], l as f32]);
            count += 1;
            if count == 96 {
                break;
            }
        }
        assert_eq!(count, 96);
    }
    let observed = rig.probe(&c, &ps);
    for l in 0..3 {
        let group = &observed[l * 13824..(l + 1) * 13824];
        let mut reason = [0u32; 6];
        for a in group {
            reason[a[6] as usize] += 1;
        }
        println!("terrain level {l} interior grid /13824 valid={} outside={} pending={} hole/multilayer={} exceeded_budget={} precision={}",reason[0],reason[1],reason[2],reason[3],reason[4],reason[5]);
        assert_eq!(reason[1] + reason[2], 0);
    }
    let samples = rig.probe(&c, &near);
    let mut known = 0;
    let mut err = Vec::new();
    let mut unsafe_count = 0;
    let mut excess: f64 = 0.;
    let mut reasons = [0u32; 6];
    let mut text = String::from("x,y,z,level,reason,reference,sampled,clearance\n");
    for (q, a) in near.iter().zip(samples) {
        let p = DVec3::new(q[0] as f64, q[1] as f64, q[2] as f64);
        let gt = oracle::sample(p, &truth, false).d;
        let h = projected_height(p, &truth);
        let signed = if h.is_some_and(|h| p.y < h) { -gt } else { gt };
        reasons[a[6] as usize] += 1;
        if a[3] != 0. {
            known += 1;
            err.push((a[0] as f64 - signed.clamp(-2., 2.)).abs());
            if a[1] as f64 > gt + 0.00001 {
                unsafe_count += 1;
                excess = excess.max(a[1] as f64 - gt);
            }
            assert!(
                h.is_some(),
                "lattice sign claimed in ambiguous column {q:?}"
            );
        } else {
            assert_eq!(a[1], 0.);
        }
        text += &format!(
            "{},{},{},{},{},{signed:.9},{},{}\n",
            q[0], q[1], q[2], q[3], a[6], a[0], a[1]
        );
    }
    if let Some(path) = std::env::var_os("GRAPHON_CLIPMAP_ORACLE_CSV") {
        std::fs::write(path, text).unwrap();
    }
    assert!(
        known >= 20,
        "all/most actual terrain samples unknown: {reasons:?}"
    );
    err.sort_by(f64::total_cmp);
    println!("near selected terrain surface: {known}/{} known, reasons={reasons:?}, signed f64 |error| p50/p95/max={:.9}/{:.9}/{:.9} m, unsafe={unsafe_count} peak={excess:.9}",near.len(),quant(&err,0.5),quant(&err,0.95),err.last().unwrap());
    assert_eq!(unsafe_count, 0);
    assert!(*err.last().unwrap() < 0.0015);
}

#[test]
fn sparse_budget_uses_allocated_dimensions_and_descriptor_bytes() {
    let c = ClipmapConfig {
        sparse_bricks: true,
        total_budget_bytes: 4 << 20,
        ..Default::default()
    };
    let mem = c
        .requirements(&wgpu::Limits::default(), 65536, 8_449_904)
        .unwrap();
    assert_eq!(mem.fields, 3 * 64 * 64 * 128 * 2);
    assert_eq!(mem.fields, 3 << 20);
    assert_eq!(mem.metadata, 245968 + 12288 * 4);
    assert!(mem.total + mem.frame_upload_max < c.total_budget_bytes);
    let no_heap = ClipmapConfig {
        total_budget_bytes: mem.total,
        ..c
    };
    assert!(no_heap
        .requirements(&wgpu::Limits::default(), 65536, 8_449_904)
        .is_err());
}

#[test]
#[ignore = "requires physical Vulkan GPU"]
fn hardware_sparse_empty_narrow_overflow_and_world_generation() {
    let rig = Rig::new();
    // Two floors intentionally fill the vertical slab of each terrain tile. The
    // conservative bounds overlap many more bricks than actual triangles do.
    let mut parts = vec![
        Part::plane(1, [-35., -35., 35., 35.], -11., 0.),
        Part::plane(2, [-35., -35., 35., 35.], 11., 0.),
    ];
    let f = field(&parts);
    let src = ClipmapSource::prepare(&f).unwrap();
    let arena = rig.arena(&f, 3);
    let cfg = ClipmapConfig {
        sparse_bricks: true,
        pages_per_frame: 64,
        ..Default::default()
    };
    let mut c = GpuSdfClipmap::new(&rig.d, cfg, &src, &arena, 3).unwrap();
    assert_eq!(c.memory().fields, SPARSE_FIELD_BYTES);
    for t in c.field_textures() {
        assert_eq!(
            (t.width(), t.height(), t.depth_or_array_layers()),
            (64, 64, 128)
        );
    }
    let eye = [0.; 3];
    let warm = rig.fill(&mut c, eye, 200);
    let stats = warm.sparse;
    assert_eq!(
        stats.atlas_pages + stats.empty_pages + stats.empty_parents + stats.overflow_pages,
        12288
    );
    assert!(
        stats.empty_parents > 0
            && stats.empty_pages > 0
            && stats.atlas_pages > 0
            && stats.overflow_pages > 0,
        "{stats:?}"
    );
    assert!(stats.atlas_pages <= 3072);
    let mut probes = Vec::new();
    for l in 0..3 {
        let w = (2 << l) as f32;
        for x in -8..8 {
            for y in -8..8 {
                for z in -8..8 {
                    probes.push([
                        (x as f32 + 0.38) * w,
                        (y as f32 + 0.47) * w,
                        (z as f32 + 0.29) * w,
                        l as f32,
                    ]);
                }
            }
        }
    }
    let truth = tris(&parts);
    let out = rig.probe(&c, &probes);
    let mut far = 0;
    let mut over = 0;
    for (q, s) in probes.iter().zip(out.iter()) {
        if s[6] == 7. {
            over += 1;
            assert_eq!((s[1], s[3]), (0., 0.));
        }
        if s[3] == 0. {
            continue;
        }
        let p = DVec3::new(q[0] as f64, q[1] as f64, q[2] as f64);
        let exact = oracle::sample(p, &truth, false).d;
        assert!(
            f64::from(s[1]) <= exact + 1e-5,
            "unsafe sparse clearance at {q:?}: {s:?}, triangles {exact}"
        );
        if s[6] == 8. {
            far += 1;
            assert_eq!(s[4], 0., "empty never means signed free");
        }
    }
    assert!(far > 0 && over > 0);
    // Choose a point which really held a certificate before A->B->edit A->A.
    let idx = out
        .iter()
        .position(|s| s[3] == 1. && s[6] == 8. && s[1] > 2.)
        .unwrap();
    let point = probes[idx];
    let shifted = rig.update(&mut c, Some([256., 0., 0.]), true);
    assert_eq!(shifted.resident, 0);
    parts[0].revision += 1;
    let f2 = field(&parts);
    let src2 = ClipmapSource::prepare(&f2).unwrap();
    let arena2 = rig.arena(&f2, 1);
    c.set_source(&rig.d, &src2, &arena2, 1).unwrap();
    let back = rig.update(&mut c, Some(eye), true);
    assert_eq!(back.resident, 0);
    let stale = rig.probe(&c, &[point]);
    assert_eq!((stale[0][3], stale[0][1]), (0., 0.));
    println!("physical sparse fields={} metadata={} allocation={:?}, conservative points={far}, tested overflow={over}, ABA rejected",c.memory().fields,c.memory().metadata,stats);
}

#[test]
#[ignore = "requires physical Vulkan GPU"]
fn hardware_sparse_directional_skip_never_crosses_triangle_or_thin_sheet() {
    let rig = Rig::new();
    for shift in [[0., 0., 0.], [65536., 0., -131072.]] {
        check_sparse_rays(&rig, shift);
    }
}
fn check_sparse_rays(rig: &Rig, shift: [f32; 3]) {
    let mut parts = vec![
        Part::plane(1, [-32., -32., 32., 32.], 0., 0.0625),
        Part::plane(2, [-2., -3., 2., 3.], 5., 0.),
        Part::plane(3, [-2., -3., 2., 3.], 5.00005, 0.),
    ];
    for mesh in &mut parts {
        for v in &mut mesh.v {
            for a in 0..3 {
                v[a] += shift[a];
            }
        }
    }
    let f = field(&parts);
    let src = ClipmapSource::prepare(&f).unwrap();
    let arena = rig.arena(&f, 5);
    let mut c = GpuSdfClipmap::new(
        &rig.d,
        ClipmapConfig {
            sparse_bricks: true,
            pages_per_frame: 64,
            ..Default::default()
        },
        &src,
        &arena,
        5,
    )
    .unwrap();
    rig.fill(&mut c, shift, 200);
    let dirs = [
        [0., -1., 0.],
        [0., 1., 0.],
        [1e-7, -1., 0.],
        [1., 0., 0.],
        [-1., 1e-6, 0.],
        [1., -0.8, 0.1],
        [-1., 0.45, 0.6],
        [0.2, 0.8, -1.],
    ];
    let mut src = String::from(
        "struct WitnessControl { source_key:vec2u }; var<private> hybrid_control:WitnessControl;\n",
    );
    src += CLIPMAP_QUERY;
    src += "\n";
    src +=
        &include_str!("../../../shaders/hybrid_trace_cache.wgsl").replace("@group(2)", "@group(0)");
    src+="\n @group(0) @binding(6) var<storage, read> points:array<vec4f>;\n
             @group(0) @binding(7) var<storage, read_write> result:array<vec4f>;\n
             @compute @workgroup_size(32) fn verify(@builtin(global_invocation_id) id:vec3u) {
             if id.x>=arrayLength(&points){return;} let q=points[id.x]; var d=vec3f(0.); switch (u32(q.w)) {\n";
    for (i, d) in dirs.iter().enumerate() {
        src += &format!(
            "case {i}u:{{d=vec3f({:.9},{:.9},{:.9});}}\n",
            d[0], d[1], d[2]
        );
    }
    src+="default:{}} d=normalize(d); let pt=hybrid_query(q.xyz);let fw=hybrid_ray_query(q.xyz,d,false,0.125);let bi=hybrid_ray_query(q.xyz,d,true,0.125);
        result[2u*id.x]=vec4f(pt.clearance,fw.clearance,bi.clearance,f32(fw.reason));
        result[2u*id.x+1u]=vec4f(f32(fw.valid),f32(fw.level),0.,0.); }";
    let module = rig.d.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let pipeline = rig
        .d
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("verify"),
            compilation_options: Default::default(),
            cache: None,
        });
    let mut points = Vec::new();
    for x in [
        -20., -16., -8., -2., -0.01, 0., 0.001, 2., 4., 8., 12., 16., 20.,
    ] {
        for y in [
            -16., -12., -8., -4.01, -2., 0.1, 4.99995, 5.0001, 6., 8.001, 12., 16., 23.,
        ] {
            for z in [-12., -3., 0., 1.9999, 7.99, 16.] {
                for i in 0..dirs.len() {
                    points.push([x + shift[0], y + shift[1], z + shift[2], i as f32]);
                }
            }
        }
    }
    let out = rig.probe_with(&pipeline, &c, &points);
    let triangles = tris(&parts);
    let nearest = |p: DVec3, d: DVec3| -> f64 {
        let mut nearest = f64::INFINITY;
        for &[a, b, c] in &triangles {
            let ab = b - a;
            let ac = c - a;
            let h = d.cross(ac);
            let det = ab.dot(h);
            if det.abs() < 1e-14 {
                continue;
            }
            let delta = p - a;
            let u = delta.dot(h) / det;
            let q = delta.cross(ab);
            let v = d.dot(q) / det;
            let t = ac.dot(q) / det;
            if u >= -1e-10 && v >= -1e-10 && u + v <= 1. + 1e-10 && t >= 0. {
                nearest = nearest.min(t);
            }
        }
        nearest
    };
    let (mut certified, mut larger, mut hits, mut local, mut parent) = (0, 0, 0, 0, 0);
    for (q, v) in points.iter().zip(out.iter()) {
        if v[4] == 0. {
            assert_eq!(v[1], 0.);
            continue;
        }
        let p = DVec3::new(q[0] as f64, q[1] as f64, q[2] as f64);
        let d = DVec3::from_array(dirs[q[3] as usize]).normalize();
        let mut ahead = nearest(p, d);
        let mut behind = nearest(p, -d);
        if v[3] >= 8. {
            // Simulate cancellation, with point error bounded in each axis by the
            // guard passed to the production shader; check every uncertainty corner.
            for x in [-0.125, 0.125] {
                for y in [-0.125, 0.125] {
                    for z in [-0.125, 0.125] {
                        let t = p + DVec3::new(x, y, z);
                        ahead = ahead.min(nearest(t, d));
                        behind = behind.min(nearest(t, -d));
                    }
                }
            }
        }
        assert!(v[1] as f64 <= ahead+1e-5 && v[2] as f64<=ahead.min(behind)+1e-5,
            "sparse step crossed actual triangle: p={q:?} values={v:?} forward={ahead} backward={behind}");
        if v[3] >= 8. {
            certified += 1;
            larger += usize::from(v[1] > v[0] + 0.25);
            hits += usize::from(ahead.is_finite());
            local += usize::from(v[3] == 8.);
            parent += usize::from(v[3] == 9.);
        }
    }
    assert!(certified > 100 && larger > 100 && hits > 100 && local > 0 && parent > 0);
    println!("physical sparse shift={shift:?} {} directed rays, {} empty certificates (local {local}/parent {parent}), {} directionally longer than sphere, {} pointed at a real triangle, 0 unsafe steps",points.len(),certified,larger,hits);
}
