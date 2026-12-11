use graphon_deform::{
    gpu::{allocator::*, compute::*, pipelines::*, simulation_buffers::*},
    preprocess::*,
};
use serde_json::Value;
fn mesh() -> PreparedMesh {
    build_cloth(
        &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.]],
        &[[0, 1, 2], [1, 3, 2]],
        &[],
        MeshOptions::default(),
    )
    .unwrap()
}
fn flatten(v: &Value, out: &mut Vec<f64>) {
    match v {
        Value::Array(a) => {
            for x in a {
                flatten(x, out)
            }
        }
        Value::Number(n) => out.push(n.as_f64().unwrap()),
        _ => panic!("not numeric"),
    }
}
fn compare<T: serde::Serialize>(name: &str, actual: &T, expected: &Value, exact: bool) {
    let mut a = vec![];
    let mut b = vec![];
    flatten(&serde_json::to_value(actual).unwrap(), &mut a);
    flatten(expected, &mut b);
    assert_eq!(a.len(), b.len(), "{name} length");
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        assert!(
            (x - y).abs() <= if exact { 0. } else { 1e-6 * y.abs().max(1e-3) },
            "{name}[{i}]: {x} != {y}"
        );
    }
}
#[test]
fn mesh_js_parity() {
    let cases: Vec<Value> = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/reference/mesh_cases.json"),
        )
        .unwrap(),
    )
    .unwrap();
    for v in cases {
        let p: Vec<[f32; 3]> = serde_json::from_value(v["p"].clone()).unwrap();
        let pins: Vec<u32> = serde_json::from_value(v["pins"].clone()).unwrap();
        let pins: Vec<_> = pins.iter().map(|&x| x != 0).collect();
        let tet = v["tet"].as_bool().unwrap();
        let mut opts = if tet {
            MeshOptions::tet_default()
        } else {
            MeshOptions::default()
        };
        opts.cluster_size = v["opts"]["clusterSize"].as_u64().unwrap() as usize;
        let m = if tet {
            build_tets(
                &p,
                &serde_json::from_value::<Vec<[u32; 4]>>(v["e"].clone()).unwrap(),
                &pins,
                opts,
            )
        } else {
            build_cloth(
                &p,
                &serde_json::from_value::<Vec<[u32; 3]>>(v["e"].clone()).unwrap(),
                &pins,
                opts,
            )
        }
        .unwrap();
        let e = &v["expected"];
        macro_rules! cmp {($($field:expr=>$key:literal,$exact:expr);* $(;)?)=>{$(compare($key,&$field,&e[$key],$exact);)*}}
        cmp!(m.positions=>"positions",false;m.rest_pos=>"restPos",false;m.pinned=>"pinned",true;m.faces=>"faces",true;m.edges=>"edges",true;m.hinges=>"hinges",true;m.hinge_weight=>"hingeWeight",false;m.face_dm_inv=>"faceDmInv",false;m.face_area=>"faceArea",false;m.fine.row_ptr=>"csrRowPtr",true;m.fine.neighbors=>"csrNeighbors",true;m.coarse.id=>"clusterId",true;m.coarse.inv_size=>"clusterInvSize",false;m.coarse.adjacency.row_ptr=>"coarseRowPtr",true;m.coarse.adjacency.neighbors=>"coarseNeighbors",true;m.super_graph.id=>"superId",true;m.super_graph.inv_size=>"superInvSize",false;m.super_graph.adjacency.row_ptr=>"superRowPtr",true;m.super_graph.adjacency.neighbors=>"superNeighbors",true;m.rest_excl_r2=>"restExclR2",false);
        if tet {
            cmp!(m.tets=>"tets",true;m.tet_dm_inv=>"tetDmInv",false;m.tet_mat=>"tetMat",false);
        } else {
            compare("avgEdge", &m.avg_edge.unwrap(), &e["avgEdge"], false);
        }
        println!("mesh parity {}", v["name"]);
    }
}
#[test]
fn invalid_mesh_and_welding() {
    let p = [
        [0., 0., 0.],
        [1., 0., 0.],
        [0., 1., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
    ];
    let m = build_cloth(
        &p,
        &[[0, 1, 2], [3, 4, 2], [0, 0, 2]],
        &[],
        MeshOptions {
            weld_exact: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(m.positions.len(), 4);
    assert_eq!(m.hinges.len(), 1);
    assert_eq!(m.dropped_elements, 1);
    assert!(build_cloth(&p, &[[0, 1, 99]], &[], MeshOptions::default()).is_err());
}
#[test]
fn validate_all_wgsl() {
    for (name, src) in [
        ("physics", PHYSICS),
        ("tet", TET),
        ("rod", ROD),
        ("tear", TEAR),
        ("upsample", UPSAMPLE),
        ("normals", NORMALS),
        ("fp32", NEDO_FP32),
        ("fp16", NEDO_FP16),
        ("subgroup", NEDO_SUBGROUP),
        ("super", SUPER),
        ("dat", DAT),
        ("indirect", INDIRECT),
    ] {
        let m = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&m)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        println!("{name}: {} entry points", m.entry_points.len());
    }
}
fn device() -> (wgpu::Device, wgpu::Queue) {
    let i = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let a = pollster::block_on(i.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    println!("{:?}", a.get_info());
    pollster::block_on(a.request_device(&wgpu::DeviceDescriptor {
        required_features: a.features() & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP),
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap()
}
#[test]
#[ignore = "GPU"]
fn all_compute_pipelines() {
    let (d, _) = device();
    let mut failures = vec![];
    for tier in [ShaderTier::Fp32, ShaderTier::Fp16, ShaderTier::Fp16Subgroup] {
        if tier.supported(&d) {
            match pollster::block_on(ComputePipelines::create(&d, tier)) {
                Ok(p) => {
                    assert_eq!(p.stages.len(), 44);
                    println!("{tier:?}: 44 pipelines");
                }
                Err(e) => failures.push(format!("{tier:?}: {e}")),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
#[test]
#[ignore = "GPU"]
fn pool_steady_state() {
    let (d, q) = device();
    let mut pool = BufferPool::new(&d, &q, 64 * 1024 * 1024);
    let m = mesh();
    let b = SimulationBuffers::create(&mut pool, &m, BufferConfig::default(), false).unwrap();
    let initial = pool.stats();
    assert_eq!(initial.live_bytes, b.bytes());
    for _ in 0..120 {
        let mut enc = d.create_command_encoder(&Default::default());
        b.snapshot_previous(&mut enc);
        q.submit([enc.finish()]);
    }
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert_eq!(pool.stats(), initial);
    b.retire(&mut pool);
    assert_eq!(pool.stats().pending_bytes, initial.live_bytes);
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    pool.collect();
    assert_eq!(pool.stats().free_bytes, initial.live_bytes);
    let b = SimulationBuffers::create(&mut pool, &m, BufferConfig::default(), false).unwrap();
    assert_eq!(pool.stats().allocations, initial.allocations);
    assert_eq!(pool.stats().reuses, initial.allocations);
    println!(
        "120 frames, {} initial allocations, {} reused, {} bytes",
        initial.allocations,
        pool.stats().reuses,
        initial.live_bytes
    );
    b.retire(&mut pool);
    q.submit([]);
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    pool.trim();
    assert_eq!(pool.stats().reserved_bytes(), 0);
}

#[test]
#[ignore = "physical GPU collider upload verification"]
fn persistent_collision_dirty_uploads_gpu() {
    use graphon_deform::collision::{
        CollisionParams, GpuCollider, GpuTriangle, PackedCollisionScene,
    };
    let (d, q) = device();
    let mut pool = BufferPool::new(&d, &q, 64 * 1024 * 1024);
    let mut b = SimulationBuffers::create(
        &mut pool,
        &mesh(),
        BufferConfig {
            max_colliders: 4,
            max_collision_triangles: 4,
            ..BufferConfig::default()
        },
        false,
    )
    .unwrap();
    let mut scene = PackedCollisionScene {
        params: CollisionParams {
            count: 4,
            ..Default::default()
        },
        colliders: (0..4)
            .map(|i| GpuCollider {
                center_radius: [i as f32, 0.0, 0.0, 1.0],
                ..Default::default()
            })
            .collect(),
        triangles: (0..4)
            .map(|i| GpuTriangle {
                a: [i as f32, 0.0, 0.0, 0.0],
                b: [i as f32, 1.0, 0.0, 0.0],
                c: [i as f32, 0.0, 1.0, 0.0],
            })
            .collect(),
    };
    let assert_gpu = |b: &SimulationBuffers, scene: &PackedCollisionScene| {
        let streams = [
            ("collision_params", bytemuck::bytes_of(&scene.params)),
            ("scene_colliders", bytemuck::cast_slice(&scene.colliders)),
            ("collision_tris", bytemuck::cast_slice(&scene.triangles)),
        ];
        let bytes: u64 = streams.iter().map(|(_, v)| v.len() as u64).sum();
        let staging = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("collider dirty tracking verification"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = d.create_command_encoder(&Default::default());
        let mut offset = 0;
        for (name, value) in streams {
            if !value.is_empty() {
                enc.copy_buffer_to_buffer(b.get(name), 0, &staging, offset, value.len() as u64);
                offset += value.len() as u64;
            }
        }
        q.submit([enc.finish()]);
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            tx.send(r).unwrap();
        });
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range().unwrap();
        let mut offset = 0;
        for (_, expected) in streams {
            assert_eq!(&mapped[offset..offset + expected.len()], expected);
            offset += expected.len();
        }
        drop(mapped);
        staging.unmap();
    };
    let upload = |b: &SimulationBuffers, scene: &PackedCollisionScene, writes, bytes| {
        b.update_collision_scene(&q, scene).unwrap();
        let stats = b.collision_upload_stats();
        assert_eq!(stats.writes, writes);
        assert_eq!(stats.bytes, bytes);
        assert_eq!(
            stats.bytes + stats.skipped_bytes,
            (16 + 144 * scene.colliders.len() + 48 * scene.triangles.len()) as u64
        );
        assert_gpu(b, scene);
    };
    // First upload, static reuse, sparse and contiguous changed records.
    upload(&b, &scene, 3, 784);
    for _ in 0..4 {
        upload(&b, &scene, 0, 0);
    }
    scene.colliders[1].center_radius[0] += 0.5;
    upload(&b, &scene, 1, 144);
    scene.colliders[0].center_radius[1] = -0.0;
    scene.colliders[2].linear_friction[0] = 2.0;
    upload(&b, &scene, 2, 288);
    scene.colliders[1].rotation[2] = 0.1;
    scene.colliders[2].material[0] = 0.5;
    scene.triangles[2].b[1] += 1.0;
    upload(&b, &scene, 2, 336);
    scene.params.deform_layer = 3;
    upload(&b, &scene, 1, 16);
    scene.colliders.swap(0, 3);
    upload(&b, &scene, 2, 288);
    // Rejected snapshots must not contaminate the shadow.
    let mut invalid = scene.clone();
    invalid.params.count = 0;
    assert!(b.update_collision_scene(&q, &invalid).is_err());
    upload(&b, &scene, 0, 0);
    // Remove and re-add: stale inactive tail is never assumed valid.
    let full = scene.clone();
    scene.colliders.truncate(2);
    scene.triangles.truncate(2);
    scene.params.count = 2;
    upload(&b, &scene, 1, 16);
    scene = full.clone();
    upload(&b, &scene, 3, 400);
    // Grow only one stream: unchanged header and collider data are not reuploaded.
    scene.triangles.push(scene.triangles[0]);
    assert!(b.ensure_collision_capacity(&d, &scene).unwrap());
    upload(&b, &scene, 1, 240);
    upload(&b, &scene, 0, 0);
    scene.colliders.push(scene.colliders[0]);
    scene.params.count = 5;
    assert!(b.ensure_collision_capacity(&d, &scene).unwrap());
    upload(&b, &scene, 2, 736);
    // Clear and restore. Queue ordering preserved even with no intervening waits.
    let empty = PackedCollisionScene::default();
    upload(&b, &empty, 1, 16);
    upload(&b, &empty, 0, 0);
    upload(&b, &scene, 3, 976);
    let mut next = scene.clone();
    next.colliders[0].center_radius[0] += 10.0;
    b.update_collision_scene(&q, &next).unwrap();
    q.submit([]);
    b.update_collision_scene(&q, &scene).unwrap();
    assert_gpu(&b, &scene);
    b.invalidate_collision_upload_cache();
    upload(&b, &scene, 3, 976);
    println!(
        "persistent collision uploads: exact GPU bytes, static/sparse/merged/reorder/shrink/grow/clear/invalidation PASS"
    );
    b.retire(&mut pool);
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    pool.collect();
    let b = SimulationBuffers::create(&mut pool, &mesh(), BufferConfig::default(), false).unwrap();
    upload(&b, &scene, 3, 976);
}

#[test]
#[ignore = "physical GPU synthetic collider upload benchmark"]
fn persistent_collision_upload_benchmark_gpu() {
    use graphon_deform::collision::{
        CollisionParams, GpuCollider, GpuTriangle, PackedCollisionScene,
    };
    let (d, q) = device();
    let mut pool = BufferPool::new(&d, &q, 64 * 1024 * 1024);
    let b = SimulationBuffers::create(&mut pool, &mesh(), BufferConfig::default(), false).unwrap();
    let mut scene = PackedCollisionScene {
        params: CollisionParams {
            count: 32,
            ..Default::default()
        },
        colliders: vec![GpuCollider::default(); 32],
        triangles: vec![GpuTriangle::default(); 4096],
    };
    let full_bytes = (16 + 144 * 32 + 48 * 4096) as u64;
    let mut all = [[0.0f64; 2]; 2];
    let mut totals = [[0u64; 2]; 2];
    const N: usize = 120;
    for moving in [false, true] {
        let index = usize::from(moving);
        for round in 0..4 {
            for dirty in if round % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let mode = usize::from(dirty);
                b.invalidate_collision_upload_cache();
                b.update_collision_scene(&q, &scene).unwrap();
                q.submit([]);
                d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                let mut writes = 0;
                let mut bytes = 0;
                let mut elapsed = 0.0;
                for i in 0..N {
                    if moving {
                        scene.colliders[1].center_radius[0] = (i + 1) as f32;
                    }
                    let start = std::time::Instant::now();
                    if dirty {
                        b.update_collision_scene(&q, &scene).unwrap();
                        let stats = b.collision_upload_stats();
                        writes += stats.writes;
                        bytes += stats.bytes;
                    } else {
                        // Exact previous full-upload path, without shadow bookkeeping.
                        q.write_buffer(
                            b.get("collision_params"),
                            0,
                            bytemuck::bytes_of(&scene.params),
                        );
                        q.write_buffer(
                            b.get("scene_colliders"),
                            0,
                            bytemuck::cast_slice(&scene.colliders),
                        );
                        q.write_buffer(
                            b.get("collision_tris"),
                            0,
                            bytemuck::cast_slice(&scene.triangles),
                        );
                        writes += 3;
                        bytes += full_bytes;
                    }
                    elapsed += start.elapsed().as_secs_f64() * 1e6;
                    q.submit([]);
                }
                d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                all[index][mode] += elapsed / N as f64 / 4.0;
                if round == 0 {
                    totals[index][mode] = bytes;
                    println!(
                        "moving={moving} dirty={dirty} {N} uploads: writes={writes} bytes={bytes}"
                    );
                }
                assert_eq!(
                    writes,
                    if dirty {
                        if moving {
                            N as u64
                        } else {
                            0
                        }
                    } else {
                        3 * N as u64
                    }
                );
                assert_eq!(
                    bytes,
                    if dirty {
                        if moving {
                            144 * N as u64
                        } else {
                            0
                        }
                    } else {
                        full_bytes * N as u64
                    }
                );
            }
        }
        println!(
            "moving={moving} CPU upload mean: old={:.3}us new={:.3}us speedup={:.3}x, bytes {} -> {}",
            all[index][0],
            all[index][1],
            all[index][0] / all[index][1],
            totals[index][0],
            totals[index][1]
        );
    }
}
