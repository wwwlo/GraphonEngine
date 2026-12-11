//! Conformance runner for the production wgpu solver.
//! Based on tinyNeDO conformance/run_webgpu.mjs and lib/tnpk.mjs,
//! Copyright 2026 wrong-nebula, Apache-2.0.
//! Modified: Rust TNPK IO, actual GraphonEngine GPU bindings and fixed-step scheduler.
use super::*;
use crate::{
    gpu::{compute::ShaderTier, simulation_buffers::BufferConfig},
    preprocess::{ClusterGraph, Csr, PreparedMesh},
    solver::uniforms::Capsule,
    solver::weights::WeightPrecision,
    DeformableGpuState,
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const SCENES: [&str; 6] = [
    "cloth_capsule",
    "cloth_hang",
    "cloth_pin_drag",
    "cloth_sphere",
    "cloth_two_layer",
    "jelly_tet",
];

#[derive(Debug, PartialEq)]
enum Record {
    F32(Vec<f32>),
    U32(Vec<u32>),
    Bytes(Vec<u8>),
}

type Records = BTreeMap<String, Record>;

fn take<'a>(input: &mut &'a [u8], size: usize) -> Result<&'a [u8], &'static str> {
    if input.len() < size {
        return Err("truncated TNPK record");
    }
    let (value, rest) = input.split_at(size);
    *input = rest;
    Ok(value)
}

fn word(input: &mut &[u8]) -> Result<u32, &'static str> {
    Ok(u32::from_le_bytes(take(input, 4)?.try_into().unwrap()))
}

fn padded<'a>(input: &mut &'a [u8], size: usize) -> Result<&'a [u8], &'static str> {
    let aligned = size.checked_add(3).ok_or("TNPK size overflow")? & !3;
    Ok(&take(input, aligned)?[..size])
}

fn decode(mut input: &[u8]) -> Result<Records, &'static str> {
    if take(&mut input, 4)? != b"TNPK" || word(&mut input)? != 1 {
        return Err("invalid TNPK header");
    }
    let count = word(&mut input)?;
    let mut records = Records::new();
    for _ in 0..count {
        let name_size = word(&mut input)? as usize;
        let name =
            std::str::from_utf8(padded(&mut input, name_size)?).map_err(|_| "invalid TNPK name")?;
        let dtype = word(&mut input)?;
        let count = word(&mut input)? as usize;
        let element_size = match dtype {
            0 | 1 => 4,
            2 => 1,
            _ => return Err("invalid TNPK dtype"),
        };
        let data = padded(
            &mut input,
            count
                .checked_mul(element_size)
                .ok_or("TNPK size overflow")?,
        )?;
        let value = match dtype {
            0 => Record::F32(
                data.chunks_exact(4)
                    .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
                    .collect(),
            ),
            1 => Record::U32(
                data.chunks_exact(4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                    .collect(),
            ),
            2 => Record::Bytes(data.to_vec()),
            _ => unreachable!(),
        };
        if records.insert(name.to_owned(), value).is_some() {
            return Err("duplicate TNPK record");
        }
    }
    if !input.is_empty() {
        return Err("trailing TNPK data");
    }
    Ok(records)
}

fn push_word(out: &mut Vec<u8>, value: u32) {
    out.extend(value.to_le_bytes());
}

fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn encode(records: &Records) -> Vec<u8> {
    let mut out = b"TNPK".to_vec();
    push_word(&mut out, 1);
    push_word(&mut out, records.len().try_into().unwrap());
    for (name, value) in records {
        push_word(&mut out, name.len().try_into().unwrap());
        out.extend(name.as_bytes());
        pad(&mut out);
        match value {
            Record::F32(values) => {
                push_word(&mut out, 0);
                push_word(&mut out, values.len().try_into().unwrap());
                for value in values {
                    out.extend(value.to_le_bytes());
                }
            }
            Record::U32(values) => {
                push_word(&mut out, 1);
                push_word(&mut out, values.len().try_into().unwrap());
                for value in values {
                    push_word(&mut out, *value);
                }
            }
            Record::Bytes(bytes) => {
                push_word(&mut out, 2);
                push_word(&mut out, bytes.len().try_into().unwrap());
                out.extend(bytes);
            }
        }
        pad(&mut out);
    }
    out
}

fn hash_words(bytes: &[u8]) -> Vec<u32> {
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    });
    vec![hash as u32, (hash >> 32) as u32]
}

struct Pack {
    records: Records,
    hash: Vec<u32>,
}

impl Pack {
    fn load(path: &Path) -> Self {
        let bytes = fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        Self {
            records: decode(&bytes).unwrap(),
            hash: hash_words(&bytes),
        }
    }

    fn f(&self, name: &str) -> &[f32] {
        match self.records.get(name) {
            Some(Record::F32(values)) => values,
            _ => panic!("missing f32 record {name}"),
        }
    }

    fn u(&self, name: &str) -> &[u32] {
        match self.records.get(name) {
            Some(Record::U32(values)) => values,
            _ => panic!("missing u32 record {name}"),
        }
    }

    fn has(&self, name: &str) -> bool {
        self.records.contains_key(name)
    }

    fn scalar(&self, name: &str) -> f64 {
        f64::from(self.f(name)[0])
    }

    fn vec_f64<const N: usize>(&self, name: &str) -> [f64; N] {
        let values: [f32; N] = self.f(name).try_into().unwrap();
        values.map(f64::from)
    }

    fn mesh(&self) -> PreparedMesh {
        let csr = |row: &str, neighbors: &str| Csr {
            row_ptr: self.u(row).to_vec(),
            neighbors: self.u(neighbors).to_vec(),
        };
        let graph = |id: &str, inv: &str, row: &str, neighbors: &str| ClusterGraph {
            id: self.u(id).to_vec(),
            inv_size: self.f(inv).to_vec(),
            adjacency: csr(row, neighbors),
        };
        let mut mesh = PreparedMesh {
            positions: records_as_arrays(self.f("m.positions")),
            rest_pos: records_as_arrays(self.f("m.rest_pos")),
            pinned: self.f("m.pinned").to_vec(),
            faces: records_as_arrays(self.u("m.faces")),
            face_dm_inv: records_as_arrays(self.f("m.face_dm_inv")),
            face_area: self.f("m.face_area").to_vec(),
            hinges: records_as_arrays(self.u("m.hinges")),
            hinge_weight: self.f("m.hinge_weight").to_vec(),
            edges: records_as_arrays(self.u("m.edges")),
            fine: csr("m.csr_row_ptr", "m.csr_neighbors"),
            coarse: graph(
                "m.cluster_id",
                "m.cluster_inv_size",
                "m.coarse_row_ptr",
                "m.coarse_neighbors",
            ),
            super_graph: graph(
                "m.super_id",
                "m.super_inv_size",
                "m.super_row_ptr",
                "m.super_neighbors",
            ),
            rest_excl_r2: self.scalar("m.rest_excl_r2"),
            ..Default::default()
        };
        if self.has("m.tets") {
            mesh.tets = records_as_arrays(self.u("m.tets"));
            mesh.tet_dm_inv = records_as_arrays::<f32, 12>(self.f("m.tet_dm_inv"))
                .into_iter()
                .map(|m| {
                    [
                        m[0..4].try_into().unwrap(),
                        m[4..8].try_into().unwrap(),
                        m[8..12].try_into().unwrap(),
                    ]
                })
                .collect();
            mesh.tet_mat = records_as_arrays(self.f("m.tet_mat"));
        }
        mesh.render_to_physics = (0..mesh.positions.len() as u32).collect();
        // Stage 11 extends the common GPU ABI with a face fiber basis.
        // Pinned conformance packs predate this record; the geometric basis
        // reproduces the previous isotropic/legacy anisotropy behavior.
        mesh.face_fiber = vec![[1.0, 0.0, 0.0, 1.0]; mesh.faces.len()];
        mesh
    }

    fn config(&self) -> DeformableSolverConfig {
        DeformableSolverConfig {
            fixed_dt: self.f("p.dt")[0],
            substeps: self.u("p.substeps")[0],
            iterations: self.u("p.iterations")[0],
            backend: DeformableBackend::Gpu,
        }
    }

    fn options(&self) -> StepOptions {
        let sphere_vel: [f64; 3] = self.vec_f64("p.sphere_vel");
        StepOptions {
            dt: self.scalar("p.dt"),
            substeps: self.u("p.substeps")[0],
            gravity: self.scalar("p.gravity"),
            damping: self.scalar("p.damping"),
            mu: self.scalar("p.mu"),
            ka: self.scalar("p.ka"),
            query_radius: self.scalar("p.query_radius"),
            contact_radius: self.scalar("p.contact_r"),
            contact_stiffness: self.scalar("p.contact_k"),
            friction: self.scalar("p.friction"),
            rest_excl_r2: self.scalar("m.rest_excl_r2"),
            sphere_pos: self.vec_f64("p.sphere"),
            sphere_vel: [
                sphere_vel[0],
                sphere_vel[1],
                sphere_vel[2],
                self.scalar("p.sdf_k"),
            ],
            pull_vertex: u32::MAX,
            pinch_radius: 0.12,
            enable_ee: self.u("p.ee_enabled")[0] != 0,
            use_pin_targets: self.has("t.pin_vel"),
            wind: self.vec_f64("p.wind"),
            wind_drag: self.scalar("p.wind_drag"),
            wind_lift: self.scalar("p.wind_lift"),
            warp_scale: self.scalar("p.warp_scale"),
            weft_scale: self.scalar("p.weft_scale"),
            floor_y: self.scalar("p.floor_y"),
            ..Default::default()
        }
    }

    fn script(&self, frame: u32, queue: &wgpu::Queue, buffers: &SimulationBuffers) -> CapsuleSet {
        let dt = self.scalar("p.dt");
        if self.has("t.pin_vel") {
            let time = f64::from(frame) * dt;
            let targets: Vec<[f32; 4]> = self
                .f("m.rest_pos")
                .chunks_exact(4)
                .zip(self.f("m.pinned"))
                .map(|(rest, pin)| {
                    if *pin <= 0.5 {
                        return [0.0; 4];
                    }
                    let mut target = [0.0, 0.0, 0.0, 1.0];
                    for i in 0..3 {
                        target[i] =
                            (f64::from(rest[i]) + f64::from(self.f("t.pin_vel")[i]) * time) as f32;
                    }
                    target
                })
                .collect();
            queue.write_buffer(
                buffers.get("pin_targets"),
                0,
                bytemuck::cast_slice(&targets),
            );
        }
        if !self.has("p.capsules") {
            return CapsuleSet::default();
        }
        let time = f64::from(frame - 1) * dt;
        let capsules: Vec<Capsule> = self
            .f("p.capsules")
            .chunks_exact(12)
            .map(|row| {
                let mut a: [f32; 4] = row[0..4].try_into().unwrap();
                let mut b: [f32; 4] = row[4..8].try_into().unwrap();
                for i in 0..3 {
                    a[i] = (f64::from(row[i]) + f64::from(row[8 + i]) * time) as f32;
                    b[i] = (f64::from(row[4 + i]) + f64::from(row[8 + i]) * time) as f32;
                }
                Capsule {
                    p0_r: a,
                    p1_pad: b,
                    vel: row[8..12].try_into().unwrap(),
                    angular: [0.0; 4],
                }
            })
            .collect();
        assert!(capsules.len() <= LEGACY_CAPSULE_SET_CAPACITY);
        CapsuleSet::from_capsules(&capsules)
    }
}

fn records_as_arrays<T: Copy, const N: usize>(values: &[T]) -> Vec<[T; N]> {
    assert_eq!(values.len() % N, 0);
    values
        .chunks_exact(N)
        .map(|v| v.try_into().unwrap())
        .collect()
}

fn read(solver: &GpuSolverScheduler<'_>, name: &str, count: usize) -> Vec<f32> {
    let size = (count * 4) as u64;
    let readback = solver.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("conformance readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = solver.device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(solver.buffers.get(name), 0, &readback, 0, size);
    solver.queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        sender.send(result).unwrap();
    });
    solver
        .device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    receiver.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let out = mapped
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    drop(mapped);
    readback.unmap();
    out
}

fn write(solver: &GpuSolverScheduler<'_>, name: &str, values: &[f32]) {
    solver
        .queue
        .write_buffer(solver.buffers.get(name), 0, bytemuck::cast_slice(values));
}

fn dispatch(solver: &GpuSolverScheduler<'_>, body: impl FnOnce(&mut wgpu::ComputePass<'_>)) {
    let mut encoder = solver.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        body(&mut pass);
    }
    solver.queue.submit([encoder.finish()]);
}

fn forward(
    solver: &GpuSolverScheduler<'_>,
    pack: &Pack,
    input: &str,
    output: &str,
    results: &mut Records,
) {
    for (key, buffer) in [
        ("grad_in", "grad_u32"),
        ("last_grad", "last_grad"),
        ("last_update", "last_update"),
    ] {
        write(solver, buffer, pack.f(&format!("{input}.{key}")));
    }
    let mut scale = [0.0; 8];
    scale[..3].copy_from_slice(pack.f(&format!("{input}.log_scale_in")));
    write(solver, "log_scale", &scale);
    dispatch(solver, |pass| solver.cycle.encode(pass));
    results.insert(
        format!("{output}.update"),
        Record::F32(read(
            solver,
            "update_out",
            solver.buffers.counts().0 as usize * 4,
        )),
    );
    results.insert(
        format!("{output}.log_scale"),
        Record::F32(read(solver, "log_scale", 8)[4..7].to_vec()),
    );
}

fn gradient(solver: &GpuSolverScheduler<'_>, pack: &Pack, results: &mut Records) {
    let counts = solver.buffers.topology_counts();
    let caps = pack.script(1, solver.queue, solver.buffers);
    let mut options = pack.options();
    options.num_capsules = caps.count;
    let (sim, dat) = options
        .pack(StepMeshCounts {
            verts: counts.vertices,
            faces: counts.faces,
            hinges: counts.hinges,
            edges: counts.edges,
        })
        .unwrap();
    solver
        .buffers
        .update_uniforms(solver.queue, &sim, &dat, &caps)
        .unwrap();
    for buffer in ["pos_curr", "candidate", "inertial"] {
        write(solver, buffer, pack.f("k.pos_perturbed"));
    }
    dispatch(solver, |pass| {
        for (stage, count) in [
            (Stage::VertexGrad, counts.vertices),
            (Stage::ElasticGrad, counts.faces.max(counts.hinges)),
            (Stage::TetElastic, counts.tets),
        ] {
            if count > 0 {
                solver.bind_stage(pass, stage, false);
                pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
            }
        }
    });
    results.insert(
        "grad.grad".into(),
        Record::F32(read(solver, "grad_u32", counts.vertices as usize * 4)),
    );
}

fn trajectory(solver: &GpuSolverScheduler<'_>, pack: &Pack, results: &mut Records) {
    let config = pack.config();
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let options = pack.options();
    let checkpoints = pack.u("t.checkpoints");
    let mut positions = Vec::new();
    let count = solver.buffers.counts().0 as usize * 4;
    for frame in 1..=pack.u("t.frames")[0] {
        // Upstream engine.js rebuilds contact pairs every fourth iteration.
        let report = solver
            .advance_frame(
                &mut clock,
                &config,
                f64::from(config.fixed_dt),
                4,
                |_| (options, pack.script(frame, solver.queue, solver.buffers)),
                &mut (),
            )
            .unwrap();
        assert_eq!(report.steps, 1);
        if checkpoints.contains(&frame) {
            for vertex in read(solver, "pos_curr", count).chunks_exact(4) {
                positions.extend_from_slice(&vertex[..3]);
            }
        } else if frame % 8 == 0 {
            solver
                .device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
    }
    assert_eq!(positions.len(), checkpoints.len() * count / 4 * 3);
    results.insert("traj.checkpoints".into(), Record::U32(checkpoints.to_vec()));
    results.insert("traj.pos".into(), Record::F32(positions));
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn reference_dir() -> PathBuf {
    root().join("vendor/tinynedo/conformance")
}

fn node(script: &Path, args: &[&str]) {
    let status = Command::new("node")
        .arg(script)
        .args(args)
        .status()
        .expect("Node.js is required for conformance tools");
    assert!(status.success(), "{} failed: {status}", script.display());
}

fn check_golden_hash(pack: &Pack, path: &Path) {
    let golden = Pack::load(path);
    assert_eq!(
        golden.u("meta.pack_fnv1a64"),
        pack.hash.as_slice(),
        "stale scene pack {}",
        path.display()
    );
}

#[test]
fn tnpk_roundtrip_and_reject_corruption() {
    let records = Records::from([
        ("f".into(), Record::F32(vec![1.0, -0.5])),
        ("long name".into(), Record::U32(vec![7])),
        ("b".into(), Record::Bytes(vec![1, 2, 3])),
    ]);
    let bytes = encode(&records);
    assert_eq!(decode(&bytes).unwrap(), records);
    for end in 0..bytes.len() {
        assert!(decode(&bytes[..end]).is_err());
    }
    assert_eq!(hash_words(b""), vec![0x84222325, 0xcbf29ce4]);
}

#[test]
fn conformance_goldens_present() {
    let base = reference_dir();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(base.join("goldens/manifest.json")).unwrap()).unwrap();
    let tolerances: serde_json::Value =
        serde_json::from_slice(&fs::read(base.join("tolerances.json")).unwrap()).unwrap();
    assert_eq!(manifest["scenes"].as_object().unwrap().len(), SCENES.len());
    assert_eq!(
        tolerances["default"]["kernel_forward_rel"].as_f64(),
        Some(3e-5)
    );
    for scene in SCENES {
        for family in ["f32", "f16"] {
            let golden = Pack::load(
                &base
                    .join("goldens")
                    .join(family)
                    .join(format!("{scene}.tnpk")),
            );
            assert_eq!(golden.f("fwd.log_scale").len(), 3);
            assert_eq!(golden.f("fwd2.log_scale").len(), 3);
            let vertices = golden.f("fwd.update").len() / 4;
            assert!(vertices > 0);
            assert_eq!(golden.f("fwd2.update").len(), vertices * 4);
            assert_eq!(golden.f("grad.grad").len(), vertices * 4);
            assert_eq!(
                golden.f("traj.pos").len(),
                vertices * 3 * golden.u("traj.checkpoints").len()
            );
            for key in [
                "fwd.update",
                "fwd2.update",
                "fwd.log_scale",
                "fwd2.log_scale",
                "grad.grad",
                "traj.pos",
            ] {
                assert!(golden.f(key).iter().all(|v| v.is_finite()));
            }
            match &golden.records["meta.weights"] {
                Record::Bytes(value) => assert_eq!(value, family.as_bytes()),
                _ => panic!("wrong golden precision"),
            }
            let hash = golden.u("meta.pack_fnv1a64");
            assert_eq!(
                format!("{:08x}{:08x}", hash[1], hash[0]),
                manifest["scenes"][scene]["pack_fnv1a64"].as_str().unwrap()
            );
        }
    }
}

#[test]
#[ignore = "requires GPU and Node.js; runs all upstream scenes"]
fn tiny_nedo_gpu_conformance() {
    let base = reference_dir();
    node(&base.join("pack_scenes.mjs"), &[]);
    let pack_dir = base.join("out/packs");
    // Unique results directory prevents stale or partial output from passing.
    let results_dir = base
        .join("out")
        .join(format!("graphon-results-{}", std::process::id()));
    assert!(!results_dir.exists(), "stale conformance output directory");
    fs::create_dir_all(&results_dir).unwrap();
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let info = adapter.get_info();
    let device_name = format!("{} {}", info.name, info.driver_info);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let mut required = Vec::new();
    for (tier, variant, family, precision) in [
        (
            ShaderTier::Fp32,
            "graphon-f32",
            "f32",
            WeightPrecision::Fp32,
        ),
        (
            ShaderTier::Fp16,
            "graphon-f16",
            "f16",
            WeightPrecision::Fp16,
        ),
        (
            ShaderTier::Fp16Subgroup,
            "graphon-f16-subgroup",
            "f16",
            WeightPrecision::Fp16,
        ),
    ] {
        if !tier.supported(&device) {
            println!("[SKIP] {variant}: shader-f16 unavailable");
            continue;
        }
        required.push(variant);
        let variant_dir = results_dir.join(variant);
        fs::create_dir_all(&variant_dir).unwrap();
        let weights = gpu.shared_weights_for(&root(), precision).unwrap();
        let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
        for scene in SCENES {
            println!("{variant}/{scene}");
            let filename = format!("{scene}.tnpk");
            let pack = Pack::load(&pack_dir.join(&filename));
            for family in ["f32", "f16"] {
                check_golden_hash(&pack, &base.join("goldens").join(family).join(&filename));
            }
            let mesh = pack.mesh();
            let mut results = Records::from([
                (
                    "meta.backend".into(),
                    Record::Bytes(b"graphon-wgpu".to_vec()),
                ),
                (
                    "meta.variant".into(),
                    Record::Bytes(variant.as_bytes().to_vec()),
                ),
                (
                    "meta.device".into(),
                    Record::Bytes(device_name.as_bytes().to_vec()),
                ),
                (
                    "meta.weights".into(),
                    Record::Bytes(family.as_bytes().to_vec()),
                ),
                ("meta.pack_fnv1a64".into(), Record::U32(pack.hash.clone())),
            ]);
            for kernel in [true, false] {
                let buffers = SimulationBuffers::create(
                    &mut gpu.pool,
                    &mesh,
                    BufferConfig::default(),
                    tier.fp16(),
                )
                .unwrap();
                let solver = pollster::block_on(GpuSolverScheduler::new(
                    &device,
                    &queue,
                    &pipelines,
                    &buffers,
                    weights.clone(),
                ))
                .unwrap();
                let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
                if kernel {
                    forward(&solver, &pack, "k", "fwd", &mut results);
                    forward(&solver, &pack, "k2", "fwd2", &mut results);
                    gradient(&solver, &pack, &mut results);
                } else {
                    trajectory(&solver, &pack, &mut results);
                }
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                assert!(
                    pollster::block_on(scope.pop()).is_none(),
                    "{variant}/{scene}: GPU validation error"
                );
                drop(solver);
                buffers.retire(&mut gpu.pool);
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                gpu.pool.collect();
            }
            fs::write(variant_dir.join(filename), encode(&results)).unwrap();
        }
    }
    // Do not call --bless: upstream references and tolerances must stay immutable.
    let report = results_dir.join("report.json");
    node(
        &base.join("compare.mjs"),
        &[
            "--results",
            results_dir.to_str().unwrap(),
            "--packs",
            pack_dir.to_str().unwrap(),
            "--require",
            &required.join(","),
            "--report",
            report.to_str().unwrap(),
        ],
    );
    println!("conformance report: {}", report.display());
}

// Measure the seven production entry points without CPU submission/readback in the interval.
// A/B can use an immutable Git revision, without changing the working tree.
fn neural_kernel_samples(solver: &GpuSolverScheduler<'_>, samples: u32) -> Vec<[f64; 8]> {
    let device = solver.device;
    let queue = solver.queue;
    let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("Neural kernel timestamps"),
        ty: wgpu::QueryType::Timestamp,
        count: samples * 16,
    });
    let bytes = u64::from(samples) * 128;
    let resolve = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("neural kernel timestamp resolve"),
        size: bytes,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("neural kernel timestamp readback"),
        size: bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        for _ in 0..8 {
            solver.cycle.encode(&mut pass);
        }
        for sample in 0..samples {
            pass.write_timestamp(&queries, sample * 16 + 14);
            solver
                .cycle
                .encode_observed(&mut pass, |pass, stage, _, begin| {
                    let base = match stage {
                        Stage::NedoEncode => 0,
                        Stage::NedoUpdate => 2,
                        Stage::NedoFinish => 4,
                        Stage::NedoCoarse1 => 6,
                        Stage::NedoCoarse2 => 8,
                        Stage::SuperHop1 => 10,
                        Stage::SuperHop2 => 12,
                        _ => return,
                    };
                    pass.write_timestamp(&queries, sample * 16 + base + u32::from(!begin));
                });
            pass.write_timestamp(&queries, sample * 16 + 15);
        }
    }
    encoder.resolve_query_set(&queries, 0..samples * 16, &resolve, 0);
    encoder.copy_buffer_to_buffer(&resolve, 0, &readback, 0, bytes);
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        sender.send(result).unwrap()
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receiver.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let period_us = f64::from(queue.get_timestamp_period()) / 1000.0;
    let values = mapped
        .chunks_exact(128)
        .map(|row| {
            let ts = |i: usize| u64::from_le_bytes(row[i * 8..i * 8 + 8].try_into().unwrap());
            [
                ts(1).checked_sub(ts(0)).unwrap() as f64 * period_us,
                ts(3).checked_sub(ts(2)).unwrap() as f64 * period_us,
                ts(5).checked_sub(ts(4)).unwrap() as f64 * period_us,
                ts(7).checked_sub(ts(6)).unwrap() as f64 * period_us,
                ts(9).checked_sub(ts(8)).unwrap() as f64 * period_us,
                ts(11).checked_sub(ts(10)).unwrap() as f64 * period_us,
                ts(13).checked_sub(ts(12)).unwrap() as f64 * period_us,
                ts(15).checked_sub(ts(14)).unwrap() as f64 * period_us,
            ]
        })
        .collect();
    drop(mapped);
    readback.unmap();
    values
}

// Read an immutable baseline from Git without changing the working tree.
fn neural_baseline_source(reference: &str, file: &str) -> String {
    let path = format!("{reference}:crates/graphon_deform/shaders/{file}");
    let out = Command::new("git")
        .args(["show", &path])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "baseline {path}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "physical GPU timestamp benchmark; optional Git ref for A/B"]
fn tiny_nedo_gpu_kernel_benchmark() {
    let base = reference_dir();
    node(&base.join("pack_scenes.mjs"), &[]);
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
    assert!(
        adapter.features().contains(timing),
        "GPU timestamp support required"
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: timing
            | (adapter.features() & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP)),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    println!("neural benchmark GPU: {info:?}");
    let baseline = std::env::var("GRAPHON_NEDO_BASELINE_REF").ok();
    let mut gpu = DeformableGpuState::new(&device, &queue);
    for tier in [ShaderTier::Fp32, ShaderTier::Fp16, ShaderTier::Fp16Subgroup] {
        if !tier.supported(&device) {
            continue;
        }
        let precision = if tier.fp16() {
            WeightPrecision::Fp16
        } else {
            WeightPrecision::Fp32
        };
        let weights = gpu.shared_weights_for(&root(), precision).unwrap();
        let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
        let old_pipelines = baseline.as_ref().map(|reference| {
            let filename = match tier {
                ShaderTier::Fp32 => "tiny_nedo_v2.wgsl",
                ShaderTier::Fp16 => "tiny_nedo_v2_f16.wgsl",
                ShaderTier::Fp16Subgroup => "tiny_nedo_v2_f16_subgroups.wgsl",
            };
            let source = neural_baseline_source(reference, filename);
            let super_source = neural_baseline_source(reference, "tiny_nedo_v3_super.wgsl");
            // The baseline has one invocation per cluster; use its own dispatch geometry.
            let cooperative = source.contains("wg_coarse1_msg");
            println!("baseline {reference} {tier:?}: cooperative={cooperative}");
            pollster::block_on(ComputePipelines::create_with_sources(
                &device,
                tier,
                &source,
                &super_source,
                cooperative,
                None,
            ))
            .unwrap()
        });
        for scene in ["jelly_tet", "cloth_hang", "cloth_two_layer"] {
            let pack = Pack::load(&base.join("out/packs").join(format!("{scene}.tnpk")));
            let mesh = pack.mesh();
            let buffers = SimulationBuffers::create(
                &mut gpu.pool,
                &mesh,
                BufferConfig::default(),
                tier.fp16(),
            )
            .unwrap();
            let solver = pollster::block_on(GpuSolverScheduler::new(
                &device,
                &queue,
                &pipelines,
                &buffers,
                weights.clone(),
            ))
            .unwrap();
            let old = old_pipelines.as_ref().map(|p| {
                pollster::block_on(GpuSolverScheduler::new(
                    &device,
                    &queue,
                    p,
                    &buffers,
                    weights.clone(),
                ))
                .unwrap()
            });
            for (key, buffer) in [
                ("grad_in", "grad_u32"),
                ("last_grad", "last_grad"),
                ("last_update", "last_update"),
            ] {
                write(&solver, buffer, pack.f(&format!("k.{key}")));
            }
            let mut scale = [0.0; 8];
            scale[..3].copy_from_slice(pack.f("k.log_scale_in"));
            write(&solver, "log_scale", &scale);
            let mut before = Vec::new();
            let mut after = Vec::new();
            // Alternate ordering across batches to reduce clock/temperature bias.
            for round in 0..4 {
                if round % 2 == 0 {
                    if let Some(old) = &old {
                        before.extend(neural_kernel_samples(old, 32));
                    }
                    after.extend(neural_kernel_samples(&solver, 32));
                } else {
                    after.extend(neural_kernel_samples(&solver, 32));
                    if let Some(old) = &old {
                        before.extend(neural_kernel_samples(old, 32));
                    }
                }
            }
            let summarize = |samples: &[[f64; 8]], index: usize| {
                let mut v: Vec<_> = samples.iter().map(|s| s[index]).collect();
                v.sort_by(f64::total_cmp);
                (
                    v.iter().sum::<f64>() / v.len() as f64,
                    v[v.len() / 2],
                    v[(v.len() * 95 / 100).min(v.len() - 1)],
                )
            };
            for (i, kernel) in [
                "NedoEncode",
                "NedoUpdate",
                "NedoFinish",
                "NedoCoarse1",
                "NedoCoarse2",
                "SuperHop1",
                "SuperHop2",
                "V-Cycle",
            ]
            .into_iter()
            .enumerate()
            {
                let (avg, p50, p95) = summarize(&after, i);
                println!(
                    "{tier:?} {scene} N={} {kernel}: new mean={avg:.3}us p50={p50:.3}us p95={p95:.3}us",
                    mesh.positions.len()
                );
                if !before.is_empty() {
                    let (old_avg, old_p50, old_p95) = summarize(&before, i);
                    println!(
                        "{tier:?} {scene} {kernel}: old mean={old_avg:.3}us p50={old_p50:.3}us p95={old_p95:.3}us speedup={:.3}x",
                        old_avg / avg
                    );
                }
            }
            drop(old);
            drop(solver);
            buffers.retire(&mut gpu.pool);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            gpu.pool.collect();
        }
    }
}

fn broadphase_samples(
    solver: &GpuSolverScheduler<'_>,
    samples: u32,
) -> (Vec<[u32; 2]>, Vec<[u32; 2]>, [f64; 2]) {
    let device = solver.device;
    let queue = solver.queue;
    let counts = solver.buffers.topology_counts();
    let hash_groups = solver.buffers.config.hash_size.div_ceil(64);
    let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("Broadphase A/B timestamps"),
        ty: wgpu::QueryType::Timestamp,
        count: samples * 4,
    });
    let bytes = u64::from(samples) * 32;
    let resolve = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("broadphase timestamp resolve"),
        size: bytes,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("broadphase timestamp readback"),
        size: bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        let stages = [
            (Stage::HashClear, hash_groups),
            (Stage::HashInsert, counts.faces.div_ceil(64)),
            (Stage::HashQuery, counts.vertices.div_ceil(64)),
            (Stage::HashClearEE, hash_groups),
            (Stage::HashInsertEE, counts.edges.div_ceil(64)),
            (Stage::HashQueryEE, counts.edges.div_ceil(64)),
        ];
        for sample in 0..samples + 8 {
            for (stage, groups) in stages {
                if groups == 0 {
                    continue;
                }
                let timestamp = match stage {
                    Stage::HashQuery => Some(0),
                    Stage::HashQueryEE => Some(2),
                    _ => None,
                }
                .filter(|_| sample >= 8)
                .map(|offset| (sample - 8) * 4 + offset);
                solver.bind_stage(&mut pass, stage, false);
                if let Some(q) = timestamp {
                    pass.write_timestamp(&query_set, q);
                }
                pass.dispatch_workgroups(groups, 1, 1);
                if let Some(q) = timestamp {
                    pass.write_timestamp(&query_set, q + 1);
                }
            }
        }
    }
    encoder.resolve_query_set(&query_set, 0..samples * 4, &resolve, 0);
    encoder.copy_buffer_to_buffer(&resolve, 0, &readback, 0, bytes);
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        sender.send(result).unwrap()
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receiver.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let period = f64::from(queue.get_timestamp_period()) / 1000.0;
    let mut times = [0.0; 2];
    for row in mapped.chunks_exact(32) {
        let ts = |i: usize| u64::from_le_bytes(row[i * 8..i * 8 + 8].try_into().unwrap());
        for i in 0..2 {
            times[i] += ts(i * 2 + 1).checked_sub(ts(i * 2)).unwrap() as f64 * period;
        }
    }
    times.iter_mut().for_each(|t| *t /= f64::from(samples));
    drop(mapped);
    readback.unmap();
    let counts = read(solver, "pair_counts", 4);
    assert_eq!(counts[2].to_bits(), 0, "test must not overflow");
    let pairs = |name, count: f32| {
        let n = count.to_bits() as usize;
        if n == 0 {
            return Vec::new();
        }
        let mut pairs: Vec<[u32; 2]> = read(solver, name, n * 2)
            .chunks_exact(2)
            .map(|pair| [pair[0].to_bits(), pair[1].to_bits()])
            .collect();
        pairs.sort_unstable();
        assert!(!pairs.windows(2).any(|p| p[0] == p[1]), "duplicate {name}");
        pairs
    };
    (
        pairs("vt_pairs", counts[0]),
        pairs("ee_pairs", counts[1]),
        times,
    )
}

#[test]
#[ignore = "physical GPU, immutable Git baseline for broadphase A/B"]
fn tiny_nedo_broadphase_gpu_benchmark() {
    let base = reference_dir();
    node(&base.join("pack_scenes.mjs"), &[]);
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
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: timing,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let reference =
        std::env::var("GRAPHON_HASH_BASELINE_REF").unwrap_or_else(|_| "aacb8fe6".into());
    let source = neural_baseline_source(&reference, "physics_grad.wgsl");
    let tier = ShaderTier::Fp32;
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let weights = gpu
        .shared_weights_for(&root(), WeightPrecision::Fp32)
        .unwrap();
    let current = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
    let previous = pollster::block_on(ComputePipelines::create_with_sources(
        &device,
        tier,
        tier.neural_source(),
        crate::gpu::compute::SUPER,
        true,
        Some(&source),
    ))
    .unwrap();
    println!("broadphase baseline {reference}: {info:?}");
    for scene in ["cloth_hang", "cloth_two_layer", "jelly_tet"] {
        let pack = Pack::load(&base.join("out/packs").join(format!("{scene}.tnpk")));
        let mesh = pack.mesh();
        for hash_size in [16384, 32] {
            let config = BufferConfig {
                hash_size,
                max_vt_pairs: 2000000,
                max_ee_pairs: 2000000,
                ..Default::default()
            };
            let buffers = SimulationBuffers::create(&mut gpu.pool, &mesh, config, false).unwrap();
            let old = pollster::block_on(GpuSolverScheduler::new(
                &device,
                &queue,
                &previous,
                &buffers,
                weights.clone(),
            ))
            .unwrap();
            let new = pollster::block_on(GpuSolverScheduler::new(
                &device,
                &queue,
                &current,
                &buffers,
                weights.clone(),
            ))
            .unwrap();
            let counts = buffers.topology_counts();
            write(&new, "candidate", pack.f("k.pos_perturbed"));
            for radius in [0.005, 0.02, 0.08, 0.16] {
                let mut options = pack.options();
                options.query_radius = radius;
                options.enable_vt = true;
                options.enable_ee = true;
                let (mut sim, dat) = options
                    .pack(StepMeshCounts {
                        verts: counts.vertices,
                        faces: counts.faces,
                        hinges: counts.hinges,
                        edges: counts.edges,
                    })
                    .unwrap();
                sim.hash_table_mask = hash_size - 1;
                sim.max_vt_pairs = config.max_vt_pairs;
                sim.ee_params[0] = config.max_ee_pairs;
                buffers
                    .update_uniforms(&queue, &sim, &dat, &CapsuleSet::default())
                    .unwrap();
                let mut before = [0.0; 2];
                let mut after = [0.0; 2];
                let mut pair_count = [0; 2];
                for round in 0..4 {
                    let (a, b) = if round % 2 == 0 {
                        (broadphase_samples(&old, 32), broadphase_samples(&new, 32))
                    } else {
                        let b = broadphase_samples(&new, 32);
                        (broadphase_samples(&old, 32), b)
                    };
                    assert_eq!(a.0, b.0, "{scene} radius {radius} VT");
                    assert_eq!(a.1, b.1, "{scene} radius {radius} EE");
                    pair_count = [a.0.len(), a.1.len()];
                    for i in 0..2 {
                        before[i] += a.2[i] / 4.0;
                        after[i] += b.2[i] / 4.0;
                    }
                }
                println!("{scene} hash={hash_size} radius={radius} VT={} EE={} | HashQuery {:.3} -> {:.3}us ({:.3}x) | HashQueryEE {:.3} -> {:.3}us ({:.3}x)",
                    pair_count[0], pair_count[1], before[0], after[0], before[0]/after[0], before[1], after[1], before[1]/after[1]);
            }
            drop(old);
            drop(new);
            buffers.retire(&mut gpu.pool);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            gpu.pool.collect();
        }
    }
}

#[test]
#[ignore = "physical GPU, immediate vs shared encoder with static and moving colliders"]
fn rigid_submission_batch_gpu_ab() {
    use crate::collision::{ColliderProxy, CollisionShape};
    use glam::{Quat, Vec3};
    let base = reference_dir();
    node(&base.join("pack_scenes.mjs"), &[]);
    let pack = Pack::load(&base.join("out/packs/cloth_hang.tnpk"));
    let mesh = crate::preprocess::build_cloth(
        &[[-0.1, 0.12, 0.0], [0.1, 0.12, 0.0], [0.0, 0.25, 0.0]],
        &[[0, 1, 2]],
        &[],
        crate::preprocess::MeshOptions::default(),
    )
    .unwrap();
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
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let tier = ShaderTier::preferred(&device);
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let weights = gpu
        .shared_weights_for(
            &root(),
            if tier.fp16() {
                WeightPrecision::Fp16
            } else {
                WeightPrecision::Fp32
            },
        )
        .unwrap();
    let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
    let cfg = DeformableSolverConfig {
        substeps: 4,
        iterations: 3,
        ..pack.config()
    };
    let elapsed = f64::from(cfg.fixed_dt);
    for moving in [false, true] {
        let buffers: Vec<_> = (0..4)
            .map(|_| {
                SimulationBuffers::create(
                    &mut gpu.pool,
                    &mesh,
                    BufferConfig::default(),
                    tier.fp16(),
                )
                .unwrap()
            })
            .collect();
        let solvers: Vec<_> = buffers
            .iter()
            .map(|b| {
                pollster::block_on(GpuSolverScheduler::new(
                    &device,
                    &queue,
                    &pipelines,
                    b,
                    weights.clone(),
                ))
                .unwrap()
            })
            .collect();
        let mut clocks: Vec<_> = (0..4).map(|_| FrameClock::new(&cfg, 8).unwrap()).collect();
        let mut options = pack.options();
        options.enable_ee = false;
        options.enable_vt = false;
        options.rest_excl_r2 = mesh.rest_excl_r2;
        let scene = |object: usize,
                     tick: FixedTick,
                     substep: u32|
         -> Result<PackedCollisionScene, String> {
            let filter = CollisionFilter {
                owner_entity: Some(object as u64 + 1),
                ..Default::default()
            };
            let mut scene = CollisionScene::new(filter)?;
            let x = if moving {
                (tick.index as f32 * 4.0 + substep as f32) * 0.001
            } else {
                0.0
            };
            let position = Vec3::new(x, 0.1, object as f32 * 0.1);
            scene.push(ColliderProxy {
                entity_id: 99,
                position,
                rotation: Quat::IDENTITY,
                motion_origin: position,
                linear_velocity: Vec3::ZERO,
                angular_velocity: Vec3::ZERO,
                layer_mask: u16::MAX,
                material: ContactMaterial::default(),
                shape: CollisionShape::Sphere { radius: 0.2 },
            })?;
            scene.pack()
        };
        let mut batched_submissions = 0;
        let mut immediate_cpu = 0.0f32;
        let mut batched_cpu = 0.0f32;
        for frame in 0..12 {
            // Include catch-up frames: same-object uniforms must not be overwritten.
            let dt = if frame % 4 == 3 {
                elapsed * 2.0
            } else {
                elapsed
            };
            let start = Instant::now();
            for object in 0..2 {
                solvers[object]
                    .advance_frame_with_rigid_immediate(
                        &mut clocks[object],
                        &cfg,
                        dt,
                        4,
                        |_| Ok((options, CapsuleSet::default())),
                        &mut (),
                        |tick, substep, _| scene(object, tick, substep),
                    )
                    .unwrap();
            }
            immediate_cpu += elapsed_ms(start);
            let start = Instant::now();
            let mut batch = SolverSubmissionBatch::new(&device, &queue);
            for object in 0..2 {
                solvers[object + 2]
                    .advance_frame_with_rigid_batched(
                        &mut clocks[object + 2],
                        &cfg,
                        dt,
                        4,
                        |_| Ok((options, CapsuleSet::default())),
                        &mut (),
                        |tick, substep, _| scene(object, tick, substep),
                        &mut batch,
                    )
                    .unwrap();
            }
            batch.flush();
            assert_eq!(batch.submissions, 1, "moving={moving}, frame={frame}");
            batched_submissions += batch.submissions;
            batched_cpu += elapsed_ms(start);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        let immediate_submissions = solvers[..2]
            .iter()
            .map(|s| s.workload().submissions)
            .sum::<u64>();
        for object in 0..2 {
            assert_eq!(clocks[object].report().total_ticks, 15);
            assert_eq!(clocks[object].report(), clocks[object + 2].report());
            for name in ["pos_curr", "vel_curr", "pos_prev"] {
                let a = read(&solvers[object], name, mesh.positions.len() * 4);
                let b = read(&solvers[object + 2], name, mesh.positions.len() * 4);
                assert!(a.iter().chain(&b).all(|x| x.is_finite()));
                let max_error = a
                    .iter()
                    .zip(&b)
                    .map(|(x, y)| (x - y).abs())
                    .fold(0.0f32, f32::max);
                assert!(max_error < 0.00001, "{name} moving={moving}: {max_error}");
                println!("{name} object={object} moving={moving}: max error={max_error}");
            }
        }
        assert!(batched_submissions < immediate_submissions);
        if !moving {
            assert!(batched_submissions * 4 <= immediate_submissions);
        }
        println!("batch A/B {info:?} moving={moving} ticks=30 submissions={immediate_submissions}->{batched_submissions} CPU={immediate_cpu:.3}->{batched_cpu:.3}ms");
        drop(solvers);
        for b in buffers {
            b.retire(&mut gpu.pool);
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        gpu.pool.collect();
    }
}

#[test]
#[ignore = "physical GPU, exact substep pose atlas and solver conformance"]
fn gpu_rigid_pose_atlas_ab() {
    use crate::collision::{ColliderProxy, CollisionShape};
    use glam::{Quat, Vec3};
    let base = reference_dir();
    node(&base.join("pack_scenes.mjs"), &[]);
    let pack = Pack::load(&base.join("out/packs/cloth_hang.tnpk"));
    let mesh = crate::preprocess::build_cloth(
        &[[-0.1, 0.12, 0.0], [0.1, 0.12, 0.0], [0.0, 0.25, 0.0]],
        &[[0, 1, 2]],
        &[],
        crate::preprocess::MeshOptions::default(),
    )
    .unwrap();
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
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let tier = ShaderTier::preferred(&device);
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let weights = gpu
        .shared_weights_for(
            &root(),
            if tier.fp16() {
                WeightPrecision::Fp16
            } else {
                WeightPrecision::Fp32
            },
        )
        .unwrap();
    let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
    let cfg = DeformableSolverConfig {
        substeps: 4,
        iterations: 3,
        ..pack.config()
    };
    let elapsed = f64::from(cfg.fixed_dt);
    for moving in [false, true] {
        let buffers: Vec<_> = (0..6)
            .map(|_| {
                SimulationBuffers::create(
                    &mut gpu.pool,
                    &mesh,
                    BufferConfig::default(),
                    tier.fp16(),
                )
                .unwrap()
            })
            .collect();
        let solvers: Vec<_> = buffers
            .iter()
            .map(|b| {
                pollster::block_on(GpuSolverScheduler::new(
                    &device,
                    &queue,
                    &pipelines,
                    b,
                    weights.clone(),
                ))
                .unwrap()
            })
            .collect();
        let mut clocks: Vec<_> = (0..6).map(|_| FrameClock::new(&cfg, 8).unwrap()).collect();
        let mut options = pack.options();
        options.enable_ee = false;
        options.enable_vt = false;
        options.rest_excl_r2 = mesh.rest_excl_r2;
        let scene =
            |object: usize, frame: u32, alpha: f32| -> Result<PackedCollisionScene, String> {
                let filter = CollisionFilter {
                    owner_entity: Some(object as u64 + 1),
                    ..Default::default()
                };
                let mut scene = CollisionScene::new(filter)?;
                let t = if moving { frame as f32 + alpha } else { 0.0 };
                let origin = Vec3::new(t * 0.004, 0.02, object as f32 * 0.1);
                let rotation = Quat::from_rotation_z(t * 0.12);
                // Nonzero child offset tests rigid rotation about the body origin.
                let position = origin + rotation * Vec3::new(0.06, 0.02, 0.0);
                scene.push(ColliderProxy {
                    entity_id: 99,
                    position,
                    rotation,
                    motion_origin: origin,
                    linear_velocity: Vec3::ZERO,
                    angular_velocity: Vec3::ZERO,
                    layer_mask: u16::MAX,
                    material: ContactMaterial::default(),
                    shape: CollisionShape::Sphere { radius: 0.065 },
                })?;
                scene.pack()
            };
        let mut batched_submissions = 0;
        let mut immediate_cpu = 0.0f32;
        let mut batched_cpu = 0.0f32;
        let mut gpu_pose_cpu = 0.0f32;
        let mut gpu_pose_submissions = 0;
        for frame in 0..12 {
            // Include catch-up frames: same-object uniforms must not be overwritten.
            let dt = if frame % 4 == 3 {
                elapsed * 2.0
            } else {
                elapsed
            };
            let start = Instant::now();
            for object in 0..2 {
                solvers[object]
                    .advance_frame_with_rigid_immediate(
                        &mut clocks[object],
                        &cfg,
                        dt,
                        4,
                        |_| Ok((options, CapsuleSet::default())),
                        &mut (),
                        |_, substep, _| {
                            scene(object, frame, (substep + 1) as f32 / cfg.substeps as f32)
                        },
                    )
                    .unwrap();
            }
            immediate_cpu += elapsed_ms(start);
            let start = Instant::now();
            let mut batch = SolverSubmissionBatch::new(&device, &queue);
            for object in 0..2 {
                solvers[object + 2]
                    .advance_frame_with_rigid_batched(
                        &mut clocks[object + 2],
                        &cfg,
                        dt,
                        4,
                        |_| Ok((options, CapsuleSet::default())),
                        &mut (),
                        |_, substep, _| {
                            scene(object, frame, (substep + 1) as f32 / cfg.substeps as f32)
                        },
                        &mut batch,
                    )
                    .unwrap();
            }
            batch.flush();
            assert_eq!(batch.submissions, 1, "moving={moving}, frame={frame}");
            batched_submissions += batch.submissions;
            batched_cpu += elapsed_ms(start);
            let start = Instant::now();
            let mut gpu_batch = SolverSubmissionBatch::new(&device, &queue);
            for object in 0..2 {
                let current = scene(object, frame, 1.0).unwrap();
                let poses = if moving {
                    (0..cfg.substeps)
                        .flat_map(|substep| {
                            scene(object, frame, (substep + 1) as f32 / cfg.substeps as f32)
                                .unwrap()
                                .colliders
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let rigid_frame = PackedCollisionFrame { current, poses };
                solvers[object + 4]
                    .advance_frame_with_gpu_rigid_poses_batched(
                        &mut clocks[object + 4],
                        &cfg,
                        dt,
                        4,
                        |_| Ok((options, CapsuleSet::default())),
                        &mut (),
                        &rigid_frame,
                        &mut gpu_batch,
                    )
                    .unwrap();
            }
            gpu_batch.flush();
            assert_eq!(gpu_batch.submissions, 1);
            gpu_pose_submissions += gpu_batch.submissions;
            gpu_pose_cpu += elapsed_ms(start);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        let immediate_submissions = solvers[..2]
            .iter()
            .map(|s| s.workload().submissions)
            .sum::<u64>();
        for object in 0..2 {
            assert_eq!(clocks[object].report().total_ticks, 15);
            assert_eq!(clocks[object].report(), clocks[object + 2].report());
            assert_eq!(clocks[object].report(), clocks[object + 4].report());
            for name in ["pos_curr", "vel_curr", "pos_prev"] {
                let a = read(&solvers[object], name, mesh.positions.len() * 4);
                let b = read(&solvers[object + 2], name, mesh.positions.len() * 4);
                assert!(a.iter().chain(&b).all(|x| x.is_finite()));
                let max_error = a
                    .iter()
                    .zip(&b)
                    .map(|(x, y)| (x - y).abs())
                    .fold(0.0f32, f32::max);
                assert!(max_error < 0.00001, "{name} moving={moving}: {max_error}");
                println!("{name} object={object} moving={moving}: max error={max_error}");
                let c = read(&solvers[object + 4], name, mesh.positions.len() * 4);
                assert!(c.iter().all(|v| v.is_finite()));
                let gpu_error = a
                    .iter()
                    .zip(&c)
                    .map(|(x, y)| (x - y).abs())
                    .fold(0.0f32, f32::max);
                assert!(
                    gpu_error == 0.0,
                    "{name} GPU pose moving={moving}: {gpu_error}"
                );
                println!("{name} GPU pose object={object} moving={moving}: max error={gpu_error}");
            }
        }
        assert!(batched_submissions < immediate_submissions);
        if !moving {
            assert!(batched_submissions * 4 <= immediate_submissions);
        }
        println!("batch A/B {info:?} moving={moving} ticks=30 submissions={immediate_submissions}->{batched_submissions} CPU={immediate_cpu:.3}->{batched_cpu:.3}ms");
        println!("GPU pose A/B moving={moving} ticks=30 submissions={immediate_submissions}->{gpu_pose_submissions} CPU={immediate_cpu:.3}->{gpu_pose_cpu:.3}ms");
        drop(solvers);
        for b in buffers {
            b.retire(&mut gpu.pool);
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        gpu.pool.collect();
    }
}

#[test]
#[ignore = "physical GPU, animation and rigid inputs in one persistent submission batch"]
fn animated_rigid_pose_atlas_gpu_ab() {
    use crate::collision::{ColliderProxy, CollisionShape};
    use glam::{Quat, Vec3};
    let base = reference_dir();
    node(&base.join("pack_scenes.mjs"), &[]);
    let pack = Pack::load(&base.join("out/packs/cloth_hang.tnpk"));
    let mut mesh = crate::preprocess::build_cloth(
        &[[-0.1, 0.12, 0.0], [0.1, 0.12, 0.0], [0.0, 0.25, 0.0]],
        &[[0, 1, 2]],
        &[],
        crate::preprocess::MeshOptions::default(),
    )
    .unwrap();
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
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let tier = ShaderTier::preferred(&device);
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let weights = gpu
        .shared_weights_for(
            &root(),
            if tier.fp16() {
                WeightPrecision::Fp16
            } else {
                WeightPrecision::Fp32
            },
        )
        .unwrap();
    let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
    let cfg = DeformableSolverConfig {
        substeps: 4,
        iterations: 3,
        ..pack.config()
    };
    let elapsed = f64::from(cfg.fixed_dt);
    use crate::animation::{AnimationCursor, AnimationFrame, AnimationSample};
    let mut pin = AnimationSample::empty(mesh.positions.len());
    pin.set_pin(2, Vec3::new(0.0, 0.25, 0.0), 1.0).unwrap();
    pin.mark_hard_pins(&mut mesh).unwrap();
    let buffers: Vec<_> = (0..4)
        .map(|_| {
            SimulationBuffers::create(&mut gpu.pool, &mesh, BufferConfig::default(), tier.fp16())
                .unwrap()
        })
        .collect();
    let solvers: Vec<_> = buffers
        .iter()
        .map(|b| {
            pollster::block_on(GpuSolverScheduler::new(
                &device,
                &queue,
                &pipelines,
                b,
                weights.clone(),
            ))
            .unwrap()
        })
        .collect();
    let mut clocks: Vec<_> = (0..4).map(|_| FrameClock::new(&cfg, 8).unwrap()).collect();
    let mut cursors: Vec<_> = (0..4).map(|_| AnimationCursor::default()).collect();
    let mut options = pack.options();
    options.enable_ee = false;
    options.enable_vt = false;
    options.rest_excl_r2 = mesh.rest_excl_r2;
    let scene = |object: usize, frame: u32, alpha: f32| -> Result<PackedCollisionScene, String> {
        let mut scene = CollisionScene::new(CollisionFilter {
            owner_entity: Some(object as u64 + 1),
            ..Default::default()
        })?;
        let t = frame as f32 + alpha;
        let origin = Vec3::new(t * 0.003, 0.02, object as f32 * 0.1);
        scene.push(ColliderProxy {
            entity_id: 99,
            position: origin,
            rotation: Quat::from_rotation_y(t * 0.1),
            motion_origin: origin,
            linear_velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            layer_mask: u16::MAX,
            material: ContactMaterial::default(),
            shape: CollisionShape::Sphere { radius: 0.065 },
        })?;
        scene.pack()
    };
    let mut uploads = None;
    let mut submissions = 0;
    for frame in 0..12 {
        let dt = match frame % 4 {
            0 => 0.0,
            3 => elapsed * 2.0,
            _ => elapsed,
        };
        let animation = |object: usize| {
            let make_sample = |t: f32| {
                let mut sample = AnimationSample::empty(mesh.positions.len());
                sample
                    .set_pin(
                        2,
                        Vec3::new(0.003 * t, 0.25 + 0.002 * t, object as f32 * 0.01),
                        1.0,
                    )
                    .unwrap();
                sample
            };
            AnimationFrame {
                previous: make_sample(frame as f32),
                current: make_sample(frame as f32 + 1.0),
                seconds: (elapsed * 2.0) as f32,
                reset_epoch: u64::from(frame >= 6),
            }
        };
        for object in 0..2 {
            solvers[object]
                .advance_animated_frame_with_rigid(
                    &mut clocks[object],
                    &cfg,
                    dt,
                    4,
                    &animation(object),
                    &mut cursors[object],
                    Some(&mesh),
                    &[],
                    |_| options,
                    &mut (),
                    |_, substep, _| {
                        scene(object, frame, (substep + 1) as f32 / cfg.substeps as f32)
                    },
                )
                .unwrap();
        }
        let mut batch = SolverSubmissionBatch::with_uploads(&device, &queue, uploads.take());
        for object in 0..2 {
            let rigid_frame = PackedCollisionFrame {
                current: scene(object, frame, 1.0).unwrap(),
                poses: (0..cfg.substeps)
                    .flat_map(|substep| {
                        scene(object, frame, (substep + 1) as f32 / cfg.substeps as f32)
                            .unwrap()
                            .colliders
                    })
                    .collect(),
            };
            solvers[object + 2]
                .advance_animated_frame_with_gpu_rigid_poses_batched(
                    &mut clocks[object + 2],
                    &cfg,
                    dt,
                    4,
                    &animation(object),
                    &mut cursors[object + 2],
                    Some(&mesh),
                    &[],
                    |_| options,
                    &mut (),
                    &rigid_frame,
                    &mut batch,
                )
                .unwrap();
        }
        batch.flush();
        assert_eq!(batch.submissions, 1);
        submissions += batch.submissions;
        uploads = Some(batch.take_uploads());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        // Compare every frame, including zero-tick frames and teleport reset.
        for object in 0..2 {
            assert_eq!(clocks[object].report(), clocks[object + 2].report());
            for name in ["pos_curr", "vel_curr", "pos_prev", "pin_targets"] {
                let a = read(&solvers[object], name, mesh.positions.len() * 4);
                let b = read(&solvers[object + 2], name, mesh.positions.len() * 4);
                assert!(a.iter().chain(&b).all(|x| x.is_finite()));
                let error = a
                    .iter()
                    .zip(&b)
                    .map(|(x, y)| (x - y).abs())
                    .fold(0.0f32, f32::max);
                assert_eq!(error, 0.0, "frame={frame} object={object} {name}");
            }
        }
    }
    let old_submissions: u64 = solvers[..2].iter().map(|s| s.workload().submissions).sum();
    println!("animated GPU atlas A/B {info:?}: submissions={old_submissions}->{submissions}; exact per-frame positions/velocities/pins, reset and zero-tick");
    assert_eq!(submissions, 12);
    assert!(old_submissions > submissions);
}
