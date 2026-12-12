use wgpu::util::DeviceExt;

const SOURCE: &str = include_str!("../../graphon_app/src/deformable_interobject.wgsl");

// Exhaustive GPU oracle, no BVH, no hash and no duplicate pairs.
// Same narrowphase arithmetic, independent candidate enumeration.
const ORACLE: &str = r#"
@compute @workgroup_size(64)
fn brute_vt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let id = gid.x;
    if (id >= min(query.vertex_count,active_counts[0]) || candidate[id].w > 0.5) { return; }
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < query.triangle_count; i++) {
        sum += vertex_force(scene_faces[i], candidate[id].xyz);
    }
    add_grad(id, sum);
}
@compute @workgroup_size(64)
fn brute_ee(@builtin(global_invocation_id) gid: vec3<u32>) {
    let id = gid.x;
    if (id >= min(edge_query.local_count,active_counts[2])) { return; }
    let e = local_edges[id];
    if (any(e >= vec2<u32>(min(arrayLength(&candidate),active_counts[0])))) { return; }
    let p = candidate[e.x].xyz;
    let q = candidate[e.y].xyz;
    var g0 = vec3<f32>(0.0);
    var g1 = vec3<f32>(0.0);
    for (var i = 0u; i < edge_query.edge_count; i++) {
        let other = scene_edges[i];
        if (other.owner.z == 0u ||
            (other.owner.x == edge_query.owner_lo && other.owner.y == edge_query.owner_hi)) { continue; }
        let st = seg_closest(p, q, other.a.xyz, other.b.xyz);
        let delta = mix(p, q, st.x) - mix(other.a.xyz, other.b.xyz, st.y);
        let d2 = dot(delta, delta);
        if (d2 <= 1.0e-14 || d2 >= edge_query.contact_radius * edge_query.contact_radius) { continue; }
        let dist = sqrt(d2);
        let pen = edge_query.contact_radius - dist;
        let force = -1.5 * edge_query.contact_stiffness * pen * pen * (delta / dist);
        g0 += (1.0 - st.x) * force;
        g1 += st.x * force;
    }
    if (candidate[e.x].w <= 0.5) { add_grad(e.x, g0); }
    if (candidate[e.y].w <= 0.5) { add_grad(e.y, g1); }
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Face {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    owner: [u32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Edge {
    a: [f32; 4],
    b: [f32; 4],
    owner: [u32; 4],
}

fn storage(device: &wgpu::Device, label: &str, data: &[u8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: data,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
    })
}
fn uniform(device: &wgpu::Device, data: [u32; 8]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(&data),
        usage: wgpu::BufferUsages::UNIFORM,
    })
}
fn pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    entry: &str,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: None,
        module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}
struct Dispatch {
    p: wgpu::ComputePipeline,
    g: wgpu::BindGroup,
    x: u32,
    y: u32,
}
impl Dispatch {
    fn new(
        device: &wgpu::Device,
        p: wgpu::ComputePipeline,
        entries: &[(u32, &wgpu::Buffer)],
        x: u32,
        y: u32,
    ) -> Self {
        let entries: Vec<_> = entries
            .iter()
            .map(|(binding, b)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: b.as_entire_binding(),
            })
            .collect();
        let g = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &p.get_bind_group_layout(0),
            entries: &entries,
        });
        Self { p, g, x, y }
    }
    fn encode(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_pipeline(&self.p);
        pass.set_bind_group(0, &self.g, &[]);
        pass.dispatch_workgroups(self.x, self.y, 1);
    }
}
fn read(device: &wgpu::Device, queue: &wgpu::Queue, source: &wgpu::Buffer) -> Vec<u8> {
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: source.size(),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(source, 0, &staging, 0, source.size());
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).unwrap();
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = staging.slice(..).get_mapped_range().unwrap();
    let result = mapped.to_vec();
    drop(mapped);
    staging.unmap();
    result
}

fn timings(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    build: &[&Dispatch],
    query: &[&Dispatch],
    gradient: &wgpu::Buffer,
) -> f64 {
    let samples = 64u32;
    let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: None,
        ty: wgpu::QueryType::Timestamp,
        count: samples * 2,
    });
    let resolve = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(samples) * 16,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.clear_buffer(gradient, 0, None);
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        for i in 0..samples + 8 {
            if i >= 8 {
                pass.write_timestamp(&queries, (i - 8) * 2);
            }
            for d in build {
                d.encode(&mut pass);
            }
            for _ in 0..5 {
                for d in query {
                    d.encode(&mut pass);
                }
            }
            if i >= 8 {
                pass.write_timestamp(&queries, (i - 8) * 2 + 1);
            }
        }
    }
    enc.resolve_query_set(&queries, 0..samples * 2, &resolve, 0);
    queue.submit([enc.finish()]);
    let bytes = read(device, queue, &resolve);
    let mut values: Vec<_> = bytes
        .chunks_exact(16)
        .map(|p| {
            let a = u64::from_le_bytes(p[..8].try_into().unwrap());
            let b = u64::from_le_bytes(p[8..].try_into().unwrap());
            (b - a) as f64 * f64::from(queue.get_timestamp_period()) / 1000.0
        })
        .collect();
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

#[test]
#[ignore = "physical GPU, exact peer broadphase and timing benchmark"]
fn peer_bvh_gpu_oracle_and_benchmark() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let info = adapter.get_info();
    assert!(matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    let timing = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES;
    assert!(adapter.features().contains(timing));
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: timing,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production peer BVH and exhaustive oracle"),
        source: wgpu::ShaderSource::Wgsl(format!("{SOURCE}\n{ORACLE}").into()),
    });
    let old_output = std::process::Command::new("git")
        .args([
            "show",
            "1b34300e:crates/graphon_app/src/deformable_interobject.wgsl",
        ])
        .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .unwrap();
    assert!(old_output.status.success());
    let old = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("immutable baseline"),
        source: wgpu::ShaderSource::Wgsl(String::from_utf8(old_output.stdout).unwrap().into()),
    });
    for separated in [true, false] {
        let mut positions = Vec::new();
        let mut local_edges = Vec::new();
        for y in 0..10u32 {
            for x in 0..10u32 {
                positions.push([
                    x as f32 * 0.055,
                    y as f32 * 0.055,
                    0.0,
                    if (x + y) % 11 == 0 { 1.0 } else { 0.0 },
                ]);
                let i = y * 10 + x;
                if x < 9 {
                    local_edges.push([i, i + 1]);
                }
                if y < 9 {
                    local_edges.push([i, i + 10]);
                }
            }
        }
        local_edges.push([u32::MAX, u32::MAX]);
        let mut faces = Vec::new();
        let mut edges = Vec::new();
        for owner in 1..=3u32 {
            let z = if owner == 1 {
                0.0
            } else if separated {
                owner as f32 * 3.0
            } else {
                0.009 * (owner - 1) as f32
            };
            let p = |i: usize| {
                let a = positions[i];
                [a[0], a[1], z, 0.0]
            };
            for y in 0..9usize {
                for x in 0..9usize {
                    let i = y * 10 + x;
                    faces.push(Face {
                        a: p(i),
                        b: p(i + 1),
                        c: p(i + 10),
                        owner: [owner, 0x12345678, 1, 0],
                    });
                    faces.push(Face {
                        a: p(i + 1),
                        b: p(i + 11),
                        c: p(i + 10),
                        owner: [owner, 0x12345678, u32::from(i % 17 != 0), 0],
                    });
                }
            }
            for e in local_edges.iter().filter(|e| e[0] != u32::MAX) {
                edges.push(Edge {
                    a: p(e[0] as usize),
                    b: p(e[1] as usize),
                    owner: [owner, 0x12345678, 1, 0],
                });
            }
        }
        // Large primitive extends far beyond its centroid cell; also a mixed
        // owner leaf, deleted primitives, non-power-of-two counts.
        if !separated {
            faces.push(Face {
                a: [-5.0, -5.0, 0.013, 0.0],
                b: [7.0, -5.0, 0.013, 0.0],
                c: [0.0, 7.0, 0.013, 0.0],
                owner: [3, 0x12345678, 1, 0],
            });
            edges.push(Edge {
                a: [-5.0, 0.11, 0.012, 0.0],
                b: [7.0, 0.11, 0.012, 0.0],
                owner: [3, 0x12345678, 1, 0],
            });
        }
        let fc = faces.len() as u32;
        let ec = edges.len() as u32;
        let fl = fc.div_ceil(8).next_power_of_two();
        let el = ec.div_ceil(8).next_power_of_two();
        let f = storage(&device, "faces", bytemuck::cast_slice(&faces));
        let e = storage(&device, "edges", bytemuck::cast_slice(&edges));
        let cand = storage(&device, "candidate", bytemuck::cast_slice(&positions));
        let local = storage(&device, "local edges", bytemuck::cast_slice(&local_edges));
        let grad = storage(&device, "gradient", &vec![0u8; positions.len() * 16]);
        let fb = storage(&device, "face BVH", &vec![0u8; fl as usize * 64]);
        let eb = storage(&device, "edge BVH", &vec![0u8; el as usize * 64]);
        let fu = uniform(
            &device,
            [
                fc,
                fl,
                positions.len() as u32,
                1,
                0x12345678,
                0.024f32.to_bits(),
                0.020f32.to_bits(),
                50.0f32.to_bits(),
            ],
        );
        let eu = uniform(
            &device,
            [
                ec,
                el,
                local_edges.len() as u32,
                1,
                0x12345678,
                0.04f32.to_bits(),
                0.027f32.to_bits(),
                50.0f32.to_bits(),
            ],
        );
        let full_counts = [positions.len() as u32, 0, local_edges.len() as u32, 0];
        let counts = storage(
            &device,
            "live GPU topology counts",
            bytemuck::bytes_of(&full_counts),
        );
        let gx = (positions.len() as u32).div_ceil(64);
        let gy = (local_edges.len() as u32).div_ceil(64);
        let rf = Dispatch::new(
            &device,
            pipeline(&device, &module, "refit_faces"),
            &[(3, &f), (4, &fb), (6, &fu)],
            (fl * 2 - 1).div_ceil(64),
            1,
        );
        let re = Dispatch::new(
            &device,
            pipeline(&device, &module, "refit_edges"),
            &[(10, &e), (11, &eb), (14, &eu)],
            (el * 2 - 1).div_ceil(64),
            1,
        );
        let combined = Dispatch::new(
            &device,
            pipeline(&device, &module, "query_peer_contacts"),
            &[
                (3, &f),
                (4, &fb),
                (6, &fu),
                (7, &cand),
                (8, &grad),
                (10, &e),
                (11, &eb),
                (13, &local),
                (14, &eu),
                (15, &counts),
            ],
            gx.max(gy),
            2,
        );
        let bf = Dispatch::new(
            &device,
            pipeline(&device, &module, "brute_vt"),
            &[(3, &f), (6, &fu), (7, &cand), (8, &grad), (15, &counts)],
            gx,
            1,
        );
        let be = Dispatch::new(
            &device,
            pipeline(&device, &module, "brute_ee"),
            &[
                (10, &e),
                (14, &eu),
                (7, &cand),
                (8, &grad),
                (13, &local),
                (15, &counts),
            ],
            gy,
            1,
        );
        let run = |dispatches: &[&Dispatch]| {
            let mut enc = device.create_command_encoder(&Default::default());
            enc.clear_buffer(&grad, 0, None);
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                for d in dispatches {
                    d.encode(&mut pass);
                }
            }
            queue.submit([enc.finish()]);
            let data = read(&device, &queue, &grad);
            data.chunks_exact(4)
                .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
                .collect::<Vec<_>>()
        };
        let actual = run(&[&rf, &re, &combined]);
        let expected = run(&[&bf, &be]);
        let max_error = actual
            .iter()
            .zip(&expected)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(actual.iter().all(|v| v.is_finite()));
        assert!(max_error < 1e-4, "max error {max_error}");
        assert_eq!(expected.iter().any(|v| v.abs() > 1e-6), !separated);
        // Keep reserved dispatch counts and bind groups unchanged while
        // changing only the live GPU header. Stale valid vertices/edges in
        // the reserved tail must never receive gradients.
        let reduced = [73u32, 0, 127, 0];
        queue.write_buffer(&counts, 0, bytemuck::bytes_of(&reduced));
        let actual_reduced = run(&[&rf, &re, &combined]);
        let expected_reduced = run(&[&bf, &be]);
        let reduced_error = actual_reduced
            .iter()
            .zip(&expected_reduced)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            reduced_error < 1e-4,
            "resident count oracle error {reduced_error}"
        );
        assert!(actual_reduced[reduced[0] as usize * 4..]
            .iter()
            .all(|&x| x == 0.));
        assert_eq!(expected_reduced.iter().any(|v| v.abs() > 1e-6), !separated);
        queue.write_buffer(&counts, 0, bytemuck::bytes_of(&full_counts));
        println!(
            "resident peer count oracle: {} -> {} live vertices, max error {reduced_error}",
            full_counts[0], reduced[0]
        );
        // Benchmark old production hash (same old build/query uniforms, as in
        // Play), including all clear/insert/query dispatches but not expansion.
        let fh = (fc * 2).next_power_of_two();
        let eh = (ec * 2).next_power_of_two();
        let heads = storage(&device, "old heads", &vec![0; fh as usize * 4]);
        let next = storage(&device, "old next", &vec![0; fc as usize * 4]);
        let eheads = storage(&device, "old edge heads", &vec![0; eh as usize * 4]);
        let enext = storage(&device, "old edge next", &vec![0; ec as usize * 4]);
        let fbuild = uniform(&device, [fc, fh - 1, 0, 0, 0, 0, 0, 0]);
        let ebuild = uniform(&device, [ec, eh - 1, 0, 0, 0, 0, 0, 0]);
        let fq = uniform(
            &device,
            [
                fc,
                fh - 1,
                positions.len() as u32,
                1,
                0x12345678,
                0.024f32.to_bits(),
                0.020f32.to_bits(),
                50.0f32.to_bits(),
            ],
        );
        let eq = uniform(
            &device,
            [
                ec,
                eh - 1,
                local_edges.len() as u32,
                1,
                0x12345678,
                0.04f32.to_bits(),
                0.027f32.to_bits(),
                50.0f32.to_bits(),
            ],
        );
        let cf = Dispatch::new(
            &device,
            pipeline(&device, &old, "clear_hash"),
            &[(4, &heads), (6, &fbuild)],
            fh.div_ceil(64),
            1,
        );
        let inf = Dispatch::new(
            &device,
            pipeline(&device, &old, "insert_faces"),
            &[(3, &f), (4, &heads), (5, &next), (6, &fbuild)],
            fc.div_ceil(64),
            1,
        );
        let ce = Dispatch::new(
            &device,
            pipeline(&device, &old, "clear_edge_hash"),
            &[(11, &eheads), (14, &ebuild)],
            eh.div_ceil(64),
            1,
        );
        let ine = Dispatch::new(
            &device,
            pipeline(&device, &old, "insert_edges"),
            &[(10, &e), (11, &eheads), (12, &enext), (14, &ebuild)],
            ec.div_ceil(64),
            1,
        );
        let qf = Dispatch::new(
            &device,
            pipeline(&device, &old, "query_vertices"),
            &[
                (3, &f),
                (4, &heads),
                (5, &next),
                (6, &fq),
                (7, &cand),
                (8, &grad),
            ],
            gx,
            1,
        );
        let qe = Dispatch::new(
            &device,
            pipeline(&device, &old, "query_local_edges"),
            &[
                (7, &cand),
                (8, &grad),
                (10, &e),
                (11, &eheads),
                (12, &enext),
                (13, &local),
                (14, &eq),
            ],
            gy,
            1,
        );
        let mut before = Vec::new();
        let mut after = Vec::new();
        for round in 0..4 {
            let a = || timings(&device, &queue, &[&cf, &inf, &ce, &ine], &[&qf, &qe], &grad);
            let b = || timings(&device, &queue, &[&rf, &re], &[&combined], &grad);
            if round % 2 == 0 {
                before.push(a());
                after.push(b());
            } else {
                after.push(b());
                before.push(a());
            }
        }
        let a = before.iter().sum::<f64>() / 4.0;
        let b = after.iter().sum::<f64>() / 4.0;
        println!("peer BVH separated={separated} faces={fc} edges={ec} max_gradient_error={max_error:.8} old={a:.3}us new={b:.3}us speedup={:.3}x (build + 5 queries)",a/b);
    }
    assert!(pollster::block_on(scope.pop()).is_none());
    println!("physical GPU: {}", info.name);
}
