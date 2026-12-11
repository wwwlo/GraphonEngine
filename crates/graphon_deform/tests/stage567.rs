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
