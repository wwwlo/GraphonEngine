//! Physical Vulkan queries against the same shader imported into GI. The oracle
//! exhaustively intersects f64 source triangles, never the cooked bins/field.
#[allow(dead_code)]
#[path = "support/oracle.rs"]
mod oracle;
use glam::{DVec3, Mat4, Vec3};
use graphon_sdf::terrain::{TerrainConfig, TerrainField, TerrainInput, TERRAIN_QUERY};
use wgpu::util::DeviceExt;

const KERNEL: &str = r#"
@group(0) @binding(0) var<storage,read> proxies:array<vec4f>;
@group(0) @binding(1) var<storage,read> tiles:array<u32>;
struct Q{p:vec4f,ro:vec4f,rd:vec4f};
struct A{data:vec4f,flags:vec4f,n:vec4f,extra:vec4f};
@group(0) @binding(2) var<storage,read> queries:array<Q>;
@group(0) @binding(3) var<storage,read_write> outp:array<A>;
@compute @workgroup_size(32) fn check(@builtin(global_invocation_id) id:vec3u){
    if id.x>=arrayLength(&queries){return;}
    let q=queries[id.x];var d=vec2f(0.);var closest=-1.;var count=0.;var inside=0.;var near=0.;var safe=0.;var best=0u;
    var blocked=0.;var occ=0.;var candidate=0.;var skipped=0.;var start=0u;var end=arrayLength(&tiles);if q.rd.w<0.{start=end-1u;}else{end--;}
    for(var i=start;i<end;i++){
        let t=tiles[i];let sample=terrain_distance(t,q.p.xyz);if sample.y>0.{d=sample;safe=terrain_safe_step(t,q.p.xyz);}
        if terrain_inside(t,q.p.xyz){inside+=1.;}if terrain_reuse_blocked(t,q.p.xyz){blocked=1.;}
        if terrain_occluded(t,q.ro.xyz,q.rd.xyz,0.00001,q.ro.w){occ=1.;}
        if terrain_near(t,q.p.xyz,q.p.w){near=1.;}
        if terrain_header_valid(t){
            let span=ge_terrain_span(t,q.ro.xyz,q.rd.xyz,0.00001,q.ro.w);
            if span.x<=span.y{candidate+=1.;if ge_terrain_certified_miss(t,q.ro.xyz,q.rd.xyz,span){skipped+=1.;}}
        }
        let h=terrain_trace(t,q.ro.xyz,q.rd.xyz,0.00001,q.ro.w);
        if h>=0.{if closest<0.||h<closest-0.000001{closest=h;count=1.;best=t;}else if abs(h-closest)<=0.000001{count+=1.;}}
    }
    var n=vec3f(0.);if closest>=0.{n=terrain_normal(best,q.ro.xyz+q.rd.xyz*closest);}
    outp[id.x]=A(vec4f(d,closest,safe),vec4f(inside,count,near,candidate),vec4f(n,skipped),vec4f(blocked,occ,0.,0.));
}
"#;
#[repr(C)]
#[derive(Debug, Copy, Clone, bytemuck::Zeroable, bytemuck::Pod)]
struct Q {
    p: [f32; 4],
    ro: [f32; 4],
    rd: [f32; 4],
}
#[repr(C)]
#[derive(Debug, Copy, Clone, bytemuck::Zeroable, bytemuck::Pod)]
struct A {
    data: [f32; 4],
    flags: [f32; 4],
    n: [f32; 4],
    extra: [f32; 4],
}
fn make_q(p: Vec3, o: Vec3, d: Vec3) -> Q {
    Q {
        p: p.extend(0.011).to_array(),
        ro: o.extend(100.).to_array(),
        rd: d.extend(1.).to_array(),
    }
}
fn source() -> String {
    format!("{KERNEL}\n{TERRAIN_QUERY}")
}
#[test]
fn shared_terrain_shader_validates_without_optional_features() {
    let m = naga::front::wgsl::parse_str(&source())
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source())));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&m)
    .unwrap();
}

struct Gpu {
    d: wgpu::Device,
    q: wgpu::Queue,
    p: wgpu::ComputePipeline,
}
impl Gpu {
    fn new() -> Self {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        let a =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .unwrap();
        let info = a.get_info();
        println!(
            "terrain device: {} {:?} {:?} {}",
            info.name, info.backend, info.device_type, info.driver_info
        );
        assert!(matches!(
            info.device_type,
            wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
        ));
        let (d, q) =
            pollster::block_on(a.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let s = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terrain oracle: production shader"),
            source: wgpu::ShaderSource::Wgsl(source().into()),
        });
        let p = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &s,
            entry_point: Some("check"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { d, q, p }
    }
    fn run(&self, f: &TerrainField, queries: &[Q]) -> Vec<A> {
        let d = &self.d;
        let buffer = |contents: &[u8]| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                usage: wgpu::BufferUsages::STORAGE,
                contents,
            })
        };
        // Nonzero base is deliberate: triangle/header/sample offsets must relocate.
        let mut arena = vec![[0.; 4]; 19];
        arena.extend_from_slice(&f.words);
        let arena = buffer(bytemuck::cast_slice(&arena));
        let mut tiles: Vec<_> = f.tiles.iter().map(|t| t.start + 19).collect();
        tiles.push(u32::MAX);
        let ix = buffer(bytemuck::cast_slice(&tiles));
        let qb = buffer(bytemuck::cast_slice(queries));
        let bytes = (queries.len() * std::mem::size_of::<A>()) as u64;
        let result = d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let entries = [&arena, &ix, &qb, &result]
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect::<Vec<_>>();
        let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.p.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut enc = d.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.p);
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups((queries.len() as u32).div_ceil(32), 1, 1);
        }
        enc.copy_buffer_to_buffer(&result, 0, &read, 0, bytes);
        self.q.submit([enc.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        bytemuck::cast_slice(&slice.get_mapped_range().unwrap()).to_vec()
    }
}
#[derive(Default)]
struct Mesh {
    v: Vec<[f32; 3]>,
    i: Vec<u32>,
}
impl Mesh {
    fn quad(&mut self, ps: [[f32; 3]; 4]) {
        let off = self.v.len() as u32;
        self.v.extend(ps);
        self.i.extend([0, 2, 1, 1, 2, 3].map(|i| i + off));
    }
    fn strip(&mut self, x0: f32, x1: f32, z0: f32, z1: f32, h: impl Fn(f32) -> f32) {
        self.quad([
            [x0, h(x0), z0],
            [x1, h(x1), z0],
            [x0, h(x0), z1],
            [x1, h(x1), z1],
        ]);
    }
    fn input<'a>(&'a self, owner: u32, identity: &'a str) -> TerrainInput<'a> {
        TerrainInput {
            owner,
            identity,
            revision: 1,
            transform: Mat4::IDENTITY,
            positions: &self.v,
            indices: &self.i,
        }
    }
    fn triangles(&self) -> Vec<oracle::Tri> {
        self.i
            .chunks_exact(3)
            .map(|id| {
                std::array::from_fn(|j| DVec3::from_array(self.v[id[j] as usize].map(f64::from)))
            })
            .collect()
    }
}
fn hit(o: DVec3, d: DVec3, [a, b, c]: oracle::Tri) -> Option<f64> {
    let e = b - a;
    let f = c - a;
    let w = d.cross(f);
    let det = e.dot(w);
    if det.abs() < 1e-14 {
        return None;
    }
    let s = o - a;
    let u = s.dot(w) / det;
    let q = s.cross(e);
    let v = d.dot(q) / det;
    let t = f.dot(q) / det;
    (u >= -1e-12 && v >= -1e-12 && u + v <= 1. + 1e-12 && t >= 0.00001).then_some(t)
}
fn v(p: [f32; 4]) -> DVec3 {
    DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)
}
#[test]
#[ignore = "real Vulkan GPU; explicit integration run"]
fn hardware_terrain_against_exhaustive_f64() {
    let gpu = Gpu::new();
    let mut left = Mesh::default();
    left.strip(0., 8., 0., 8., |x| 0.75 * x);
    let mut right = Mesh::default();
    right.strip(8., 16., 0., 8., |x| 0.75 * x);
    let mut ring = Mesh::default();
    for (x0, x1, z0, z1) in [
        (20., 22.5, 0., 8.),
        (23.25, 28., 0., 8.),
        (22.5, 23.25, 0., 2.25),
        (22.5, 23.25, 3.0, 8.),
    ] {
        ring.strip(x0, x1, z0, z1, |_| 0.);
    }
    let mut roof = Mesh::default();
    roof.strip(20.5, 21.5, 1., 7., |_| 2.);
    let mut wall = Mesh::default();
    wall.quad([[19., -1., 0.], [19., 4., 0.], [19., -1., 8.], [19., 4., 8.]]);
    for edit in [false, true] {
        if edit {
            for p in &mut right.v {
                p[1] += (p[0] - 8.) * 0.25;
            }
        }
        let inputs = [
            left.input(10, "m.blend#left"),
            right.input(12, "m.blend#right"),
            ring.input(20, "m.blend#ring"),
            roof.input(21, "m.blend#roof"),
            wall.input(19, "m.blend#wall"),
        ];
        let f = TerrainField::bake(&inputs, TerrainConfig::testing()).unwrap();
        let tris: Vec<_> = [&left, &right, &ring, &roof, &wall]
            .iter()
            .flat_map(|m| m.triangles())
            .collect();
        let mut qs = Vec::new();
        for x in [
            0.01, 2., 4., 7.999, 8., 8.001, 12., 15.99, 19.1, 20.25, 20.75, 22.55, 22.9, 23.24,
            23.26, 27.9, 31.9, 40.,
        ] {
            for z in [0.5, 2.5, 4., 7.5] {
                for dy in [-0.5f32, 0.005, 0.5] {
                    let base = if x < 16. {
                        0.75 * x
                            + if edit {
                                0.25 * (x - 8.0f32).max(0.)
                            } else {
                                0.
                            }
                    } else {
                        0.
                    };
                    let p = Vec3::new(x, base + dy, z);
                    qs.push(make_q(p, Vec3::new(x, 22., z), Vec3::NEG_Y));
                }
            }
        }
        // Side/underside rays, crossing tile boundaries; distinct true intersections.
        for h in [-0.25, 0.5, 1., 1.995, 2.005, 3.5] {
            let p = Vec3::new(21., h, 5.);
            qs.push(make_q(p, p, Vec3::Y));
            let p = Vec3::new(17.5, h, 5.);
            qs.push(make_q(p, p, Vec3::X));
        }
        let mut bad = make_q(Vec3::splat(1.), Vec3::splat(2.), Vec3::NEG_Y);
        bad.rd[3] = -1.;
        qs.push(bad);
        let rs = gpu.run(&f, &qs);
        let mut max_d = 0f64;
        let mut max_t = 0f64;
        let mut normals = 0;
        let mut positive_steps = 0;
        let mut unknown = 0;
        let mut shells = 0;
        let mut insides = 0;
        for (i, (q, r)) in qs.iter().zip(&rs).enumerate() {
            let p = v(q.p);
            let o = v(q.ro);
            let d = v(q.rd);
            if q.rd[3] < 0. {
                assert_eq!(r.data[1], 0.);
                assert_eq!(r.flags[0], 0.);
                assert!(r.data[2] < 0.);
                continue;
            }
            let gt = oracle::sample(p, &tris, false).d;
            let mut hs: Vec<_> = tris
                .iter()
                .enumerate()
                .filter_map(|(j, &tri)| {
                    hit(o, d, tri)
                        .filter(|h| *h <= q.ro[3] as f64)
                        .map(|h| (h, j))
                })
                .collect();
            hs.sort_by(|a, b| a.0.total_cmp(&b.0));
            if let Some(&(t, j)) = hs.first() {
                max_t = max_t.max((r.data[2] as f64 - t).abs());
                assert!(
                    (r.data[2] as f64 - t).abs() < 2e-5,
                    "ray {i} {q:?} got {r:?} expect {t}"
                );
                assert_eq!(r.flags[1], 1., "duplicate nearest leaf {i}: {q:?} {r:?}");
                let [a, b, c] = tris[j];
                if hs.iter().filter(|h| (h.0 - t).abs() < 2e-5).all(|(_, j)| {
                    let [x, y, z] = tris[*j];
                    (y - x)
                        .cross(z - x)
                        .normalize()
                        .dot((b - a).cross(c - a).normalize())
                        > 0.99999
                }) {
                    assert!(
                        v(r.n).dot((b - a).cross(c - a).normalize()) > 0.99999,
                        "normal {i}"
                    );
                    normals += 1;
                }
            } else {
                assert!(r.data[2] < 0., "false blocker {i}: {q:?} {r:?}");
            }
            if r.data[1] > 0. {
                let mut heights: Vec<_> = tris
                    .iter()
                    .filter_map(|&t| hit(DVec3::new(p.x, 50., p.z), -DVec3::Y, t))
                    .collect();
                heights.sort_by(f64::total_cmp);
                heights.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
                let height = heights.len() == 1;
                assert_eq!(r.data[1] == 1., height, "column {i} {p} {r:?}");
                if !height {
                    shells += 1;
                }
                let inside = height && p.y < 50. - heights[0];
                if inside {
                    insides += 1;
                }
                assert_eq!(r.flags[0], if inside { 1. } else { 0. }, "inside {i}");
                let target = gt.min(2.) * if inside { -1. } else { 1. };
                max_d = max_d.max((r.data[0] as f64 - target).abs());
                assert!(
                    (r.data[0] as f64 - target).abs() < 2e-5,
                    "distance {i} {q:?} {r:?} target {target}"
                );
                assert!(r.data[3] as f64 <= gt + 1e-5, "unsafe step {i}");
                if r.data[3] > 0. {
                    positive_steps += 1;
                }
            } else {
                unknown += 1;
            }
            assert_eq!(r.flags[2] > 0., gt <= 0.011, "proximity {i}");
        }
        println!("edit={edit} queries={} normals={normals} shell={shells} unknown={unknown} inside={insides} positive_certified_steps={positive_steps} max_euclidean_error={max_d:.9} max_ray_error={max_t:.9}",qs.len());
    }
}
#[path = "support/terrain_dump.rs"]
mod terrain_dump;
#[test]
#[ignore = "real Vulkan GPU and GRAPHON_TERRAIN_ORACLE_DUMP"]
fn hardware_resolved_scene_triangle_oracle() {
    let parts = terrain_dump::load();
    let inputs: Vec<_> = parts
        .iter()
        .map(|(owner, name, p, indices)| TerrainInput {
            owner: *owner,
            identity: name,
            positions: p,
            indices,
            revision: 1,
            transform: Mat4::IDENTITY,
        })
        .collect();
    let field = TerrainField::bake(&inputs, TerrainConfig::default()).unwrap();
    let tris: Vec<oracle::Tri> = parts
        .iter()
        .flat_map(|(_, _, p, idx)| {
            idx.chunks_exact(3).map(|ids| {
                std::array::from_fn(|j| DVec3::from_array(p[ids[j] as usize].map(f64::from)))
            })
        })
        .collect();
    let mut qs = Vec::new();
    for i in 0..96 {
        let [a, b, c] = tris[(i * 14503 + 137) % tris.len()];
        let p =
            (a * 0.23 + b * 0.41 + c * 0.36).as_vec3() + Vec3::Y * [-0.4, 0.008, 0.4, 2.1][i % 4];
        let o = p + Vec3::Y * 35.;
        let d = if i % 3 == 0 {
            Vec3::new(0.13, -1., 0.07).normalize()
        } else {
            Vec3::NEG_Y
        };
        qs.push(make_q(p, o, d));
    }
    qs.push(make_q(
        Vec3::new(94.540215, 3.331926, -41.794415),
        Vec3::new(94.540215, 50., -41.794415),
        Vec3::NEG_Y,
    ));
    let mut groups = vec!["coverage"; qs.len()];
    let eye = Vec3::new(94.540215, 3.331926, -41.794415);
    // Exact frame-271 projection, camera 1 at 2560x1440 (no TAA jitter).
    let inv = Mat4::from_cols_array(&[
        0.76569587,
        7.364204e-6,
        0.31773594,
        0.,
        0.04283021,
        0.45273653,
        -0.103203796,
        5.7532844e-8,
        -944.2556,
        -33.278854,
        417.4372,
        -9.987873,
        945.8095,
        33.08088,
        -418.8565,
        10.000373,
    ]);
    for y in 0..18 {
        for x in 0..24 {
            let nx = 2. * (x as f32 + 0.5) / 24. - 1.;
            let ny = 1. - 2. * (y as f32 + 0.5) / 18.;
            let target = inv.project_point3(Vec3::new(nx, ny, 0.5));
            let mut q = make_q(eye, eye, (target - eye).normalize());
            q.ro[3] = if x % 2 == 0 { 32. } else { 100. };
            qs.push(q);
            groups.push("camera1");
        }
    }
    let mut rng = 0x5eefd981u32;
    let mut random = || {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        ((rng >> 8) as f32) * (1. / 16777216.)
    };
    for suffix in [".009", ".012", ".014"] {
        let (_, _, pos, ind) = parts
            .iter()
            .find(|(_, id, _, _)| id.ends_with(suffix))
            .unwrap();
        for index in 0..320 {
            let j = ((random() * (ind.len() / 3) as f32) as usize).min(ind.len() / 3 - 1) * 3;
            let v = |k: usize| Vec3::from_array(pos[ind[j + k] as usize]);
            let (mut u, mut v1) = (random(), random());
            if u + v1 > 1. {
                u = 1. - u;
                v1 = 1. - v1;
            }
            let [a, b, c] = [v(0), v(1), v(2)];
            let n = (b - a).cross(c - a).normalize();
            let p = a * (1. - u - v1) + b * u + c * v1 + n * [-0.37, 0.007, 0.4, 1.1][index % 4];
            let angle = random() * std::f32::consts::TAU;
            let tangent = if n.y.abs() > 0.5 {
                n.cross(Vec3::X).normalize()
            } else {
                n.cross(Vec3::Y).normalize()
            };
            let along = tangent * angle.cos() + n.cross(tangent) * angle.sin();
            let tilt = (random() - 0.5) * 0.07;
            let (o, d, g) = if index % 2 == 0 {
                (p, (along + n * tilt).normalize(), "grazing")
            } else {
                (
                    p + Vec3::Y * (0.01 + 5. * random()),
                    (Vec3::new(angle.cos() * 0.1, -1., angle.sin() * 0.1)).normalize(),
                    suffix,
                )
            };
            let mut q = make_q(p, o, d);
            q.ro[3] = if index % 3 == 0 { 32. } else { 100. };
            qs.push(q);
            groups.push(g);
        }
    }
    let gpu = Gpu::new();
    let answers = gpu.run(&field, &qs);
    let mut stats = std::collections::BTreeMap::<&str, (usize, u64, u64, usize)>::new();
    let mut raw=String::from("index,group,px,py,pz,ox,oy,oz,dx,dy,dz,tmax,sign,signed_reference,signed_gpu,t_reference,t_gpu,nearest_count,normal_dot,safe_step_m,candidate_leaves,sdf_certified_misses\n");
    let mut cache = std::collections::HashMap::<[u64; 3], (f64, Vec<(f64, bool)>)>::new();
    let mut max_dist = 0f64;
    let mut max_ray = 0f64;
    let mut min_dot = 1f64;
    let mut ordinary = 0;
    let mut ambiguous = 0;
    let mut nohit = 0;
    let mut num_safe = 0;
    for (i, (q, r)) in qs.iter().zip(&answers).enumerate() {
        let p = v(q.p);
        let o = v(q.ro);
        let d = v(q.rd);
        let cached = cache
            .entry(p.to_array().map(f64::to_bits))
            .or_insert_with(|| {
                let gt = oracle::sample(p, &tris, false).d;
                let mut columns: Vec<_> = tris
                    .iter()
                    .filter_map(|&t| {
                        hit(DVec3::new(p.x, 500., p.z), -DVec3::Y, t)
                            .map(|v| (500. - v, (t[1] - t[0]).cross(t[2] - t[0]).y > 0.))
                    })
                    .collect();
                columns.sort_by(|a, b| a.0.total_cmp(&b.0));
                (gt, columns)
            });
        let gt = cached.0;
        let columns = &cached.1;
        let height = !columns.is_empty()
            && columns
                .iter()
                .all(|&(h, up)| up && (h - columns[0].0).abs() < 2e-6);
        if height {
            ordinary += 1;
        } else {
            ambiguous += 1;
        }
        assert_eq!(
            r.data[1],
            if height { 1. } else { 2. },
            "column {i} p={p} heights={columns:?} {r:?}"
        );
        let inside = height && p.y < columns[0].0;
        assert_eq!(r.flags[0], if inside { 1. } else { 0. }, "ownership {i}");
        let expected = gt.min(8.) * if inside { -1. } else { 1. };
        max_dist = max_dist.max((expected - r.data[0] as f64).abs());
        assert!(
            (expected - r.data[0] as f64).abs() < 0.001,
            "distance {i} p={p} got {r:?}, truth {expected}"
        );
        assert!(r.data[3] as f64 <= gt + 0.001, "unsafe bound {i}");
        if r.data[3] > 0. {
            num_safe += 1;
        }
        assert_eq!(r.flags[2] > 0., gt <= 0.011, "near {i} p={p}");
        let best = tris
            .iter()
            .enumerate()
            .filter_map(|(j, &tri)| {
                hit(o, d, tri)
                    .filter(|v| *v <= q.ro[3] as f64)
                    .map(|h| (j, h))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(r.extra[1] > 0., best.is_some(), "any-hit {i}");
        let mut dotn = 1f64;
        if let Some((j, t)) = best {
            max_ray = max_ray.max((t - r.data[2] as f64).abs());
            assert!(
                (t - r.data[2] as f64).abs() < 0.001,
                "ray {i} p={p} got {r:?} truth {t}"
            );
            assert_eq!(r.flags[1], 1., "duplicate terrain owner {i}");
            let [a, b, c] = tris[j];
            let dot = (b - a).cross(c - a).normalize().dot(v(r.n));
            min_dot = min_dot.min(dot);
            dotn = dot;
            assert!(dot > 0.999, "hit normal {i} p={p} dot {dot}");
        } else {
            nohit += 1;
            assert!(r.data[2] < 0.);
        }
        let g = stats.entry(groups[i]).or_default();
        g.0 += 1;
        g.1 += r.flags[3] as u64;
        g.2 += r.n[3] as u64;
        g.3 += usize::from(best.is_none());
        use std::fmt::Write as _;
        writeln!(
            raw,
            "{i},{},{},{},{},{},{},{},{},{},{},{},{},{expected},{},{},{},{},{dotn},{},{},{}",
            groups[i],
            p.x,
            p.y,
            p.z,
            o.x,
            o.y,
            o.z,
            d.x,
            d.y,
            d.z,
            q.ro[3],
            r.data[1],
            r.data[0],
            best.map_or(-1., |x| x.1),
            r.data[2],
            r.flags[1],
            r.data[3],
            r.flags[3],
            r.n[3]
        )
        .unwrap();
    }
    if let Some(csv) = std::env::var_os("GRAPHON_TERRAIN_ORACLE_CSV") {
        std::fs::write(csv, raw).unwrap();
    }
    for (group, (rays, candidates, skipped, miss)) in stats {
        println!("group={group} rays={rays} ray_misses={miss} candidate_leaves={candidates} sdf_certified_misses={skipped} fraction={:.5}",skipped as f64/candidates.max(1)as f64);
    }
    println!("resolved GPU oracle 14 owners / {} tris: queries={} ordinary={ordinary} shell={ambiguous} ray_misses={nohit} positive_safe_steps={num_safe}; max_distance_m={max_dist:.9}, max_t_m={max_ray:.9}, min_normal_dot={min_dot:.8}",tris.len(),qs.len());
}
#[path = "support/terrain_shelf.rs"]
mod terrain_shelf;
#[test]
#[ignore = "real Vulkan GPU; cached-donor eligibility"]
fn hardware_closed_shelf_rejects_bad_donor_not_hole() {
    let i = TerrainInput {
        owner: 1,
        identity: "cliff#shelf",
        revision: 1,
        transform: Mat4::IDENTITY,
        positions: &terrain_shelf::V,
        indices: &terrain_shelf::I,
    };
    let f = TerrainField::bake(&[i], TerrainConfig::testing()).unwrap();
    let inside = Vec3::new(1.7, 1.875, 2.1);
    let mut a = make_q(inside, inside, Vec3::Y);
    a.ro[3] = 0.125 - 0.0001;
    let above = Vec3::new(1.7, 2.125, 2.1);
    let b = make_q(above, above, Vec3::Y);
    let hole = Vec3::new(3.4, 1.875, 2.1);
    let c = make_q(hole, hole, Vec3::Y);
    let gpu = Gpu::new();
    let out = gpu.run(&f, &[a, b, c]);
    let r = out[0];
    assert_eq!(r.data[1], 2.);
    assert_eq!(r.flags[0], 0.);
    assert_eq!(r.flags[2], 0.);
    assert!(r.data[2] < 0.);
    assert_eq!(
        r.extra[0], 1.,
        "a truncated receiver segment alone can't protect this probe"
    );
    for r in &out[1..] {
        assert_eq!(r.extra[0], 0.);
        assert_eq!(r.extra[1], 0.);
        assert!(r.data[2] < 0.);
    }
    println!("closed shelf interior unknown: near=0 signedInside=0 truncatedHit=0 reuseRejected=1; above/hole eligible, no false shadows");
}
