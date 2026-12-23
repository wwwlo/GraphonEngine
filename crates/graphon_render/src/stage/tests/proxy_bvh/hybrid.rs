//! Physical P0.4 oracle: mixed actual terrain, superposed thin sheets and analytical proxies.
use super::{snap_with, Mat4, MeshId, MeshLibrary, Vec3};
use crate::{hybrid_trace::*, mesh::CpuMesh, snapshot::RenderSnapshot};
use graphon_sdf::clipmap::{ClipmapBindings, ClipmapConfig, ClipmapSource, GpuSdfClipmap};
use std::sync::Arc;
use wgpu::{util::DeviceExt, *};
const FLOOR: u64 = 0xfedcba98_deadbeef;
const SHELF: u64 = 0xabcd0001_4281c035;
const SPHERE: u64 = 0x100000007;
const NEAR: u64 = 0x200000007;
const BOX: u64 = 0x300000007;
const LOWER: u64 = 0x400000007;
const UPPER: u64 = 0x500000007;
const CREASE: u64 = 0x600000007;
fn surface(patches: &[[f32; 4]], shelf: bool) -> CpuMesh {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for &[x0, z0, x1, z1] in patches {
        let start = vertices.len() as u32;
        for (x, z) in [(x0, z0), (x1, z0), (x0, z1), (x1, z1)] {
            let mut v = [0.; 16];
            v[..3].copy_from_slice(&[x, x * 0.1 + if shelf { 0.004 + z * 0.0005 } else { 0. }, z]);
            v[4] = 1.;
            vertices.push(v);
        }
        indices.extend([start, start + 2, start + 1, start + 1, start + 2, start + 3]);
    }
    CpuMesh { vertices, indices }
}
mod witness;
fn scene() -> RenderSnapshot {
    let mut lib = MeshLibrary::procedural();
    let floor = lib.push(
        "file:fixture.blend#Terrain.001".into(),
        surface(
            &[
                [-24., -24., 8., 24.],
                [12., -24., 24., 24.],
                [8., -24., 12., -2.],
                [8., 2., 12., 24.],
            ],
            false,
        ),
    );
    let shelf = lib.push(
        "file:fixture.blend#Terrain.002".into(),
        surface(&[[3., -2., 5., 2.]], true),
    );
    // Two coextensive triangles differ by exactly one representable f32 y.
    // The second patch is a true equal-depth tie and must keep the lower source rank.
    let pair = |upper: bool| {
        let mut m = surface(&[[28., 28., 30., 30.], [28., 31., 30., 33.]], false);
        for v in &mut m.vertices {
            v[1] = if upper && v[2] < 31. {
                f32::from_bits(4f32.to_bits() + 1)
            } else {
                4.
            };
        }
        m
    };
    let lower = lib.push("file:fixture.blend#Terrain.003".into(), pair(false));
    let upper = lib.push("file:fixture.blend#Terrain.004".into(), pair(true));
    let crease = CpuMesh {
        vertices: [
            [35., 0., 35.],
            [35., 0., 37.],
            [34., 1., 36.],
            [36., 2., 36.],
        ]
        .into_iter()
        .map(|pos| {
            let mut v = [0.; 16];
            v[..3].copy_from_slice(&pos);
            v[4] = 1.;
            v
        })
        .collect(),
        indices: vec![0, 2, 1, 0, 1, 3],
    };
    let crease = lib.push("file:fixture.blend#Terrain.005".into(), crease);
    let mut snap = snap_with(Arc::new(lib), floor, Mat4::IDENTITY);
    let mesh = |m, id, color: Vec3, t: Vec3| {
        let mut i = snap.instances[0].clone();
        i.mesh = m;
        i.object_id = id;
        i.material.albedo = color;
        i.material.metalness = 0.75;
        i.material.emissive_intensity = 0.25;
        i.material.transmission = 0.125;
        i.material.roughness = 0.375;
        i.material.ior = 1.625;
        i.material.forward = false;
        i.model = Mat4::from_translation(t);
        i
    };
    snap.instances = vec![
        mesh(floor, FLOOR, Vec3::X, Vec3::ZERO),
        mesh(shelf, SHELF, Vec3::Z, Vec3::ZERO),
        mesh(MeshId::SPHERE, SPHERE, Vec3::Y, Vec3::new(0., -3., 0.)),
        mesh(MeshId::SPHERE, NEAR, Vec3::Y, Vec3::new(-4., 2., 0.)),
        mesh(MeshId::CUBE, BOX, Vec3::ONE, Vec3::new(-8., 2., 0.)),
        mesh(lower, LOWER, Vec3::ONE, Vec3::ZERO),
        mesh(upper, UPPER, Vec3::ONE, Vec3::ZERO),
        mesh(crease, CREASE, Vec3::ONE, Vec3::ZERO),
    ]
    .into();
    snap
}
struct Gpu {
    d: Device,
    q: Queue,
    arena: Buffer,
    objects: Buffer,
    c: GpuSdfClipmap,
    source_key: u64,
}
impl Gpu {
    fn new() -> Self {
        let mut desc = InstanceDescriptor::new_without_display_handle_from_env();
        desc.backends = Backends::VULKAN;
        let a =
            pollster::block_on(Instance::new(desc).request_adapter(&Default::default())).unwrap();
        let info = a.get_info();
        assert!(matches!(
            info.device_type,
            DeviceType::DiscreteGpu | DeviceType::IntegratedGpu
        ));
        println!(
            "physical adapter: {} {:?}, {}",
            info.name, info.backend, info.driver_info
        );
        let (d, q) = pollster::block_on(a.request_device(&Default::default())).unwrap();
        let snap = scene();
        let prepared = crate::stage::terrain_sdf::prepare_for_test(&snap).unwrap();
        let mut objects = vec![];
        let (words, _, _) = crate::stage::frame_data::pack_gi_proxies(
            &snap,
            Default::default(),
            Some(&prepared),
            true,
            Some(&mut objects),
        );
        let base = (1 + words[0] as u32 + 4 * words[1] as u32 + 2 * words[2] as u32) as u32;
        let storage = |data: &[u8]| {
            d.create_buffer_init(&util::BufferInitDescriptor {
                label: None,
                usage: BufferUsages::STORAGE,
                contents: data,
            })
        };
        let arena = storage(bytemuck::cast_slice(&words));
        let objects = storage(bytemuck::cast_slice(&objects));
        let src = ClipmapSource::prepare(&prepared.field).unwrap();
        let c = GpuSdfClipmap::new(
            &d,
            ClipmapConfig {
                pages_per_frame: 64,
                ..Default::default()
            },
            &src,
            &arena,
            base,
        )
        .unwrap();
        Self {
            d,
            q,
            arena,
            objects,
            c,
            source_key: u64::from_le_bytes(prepared.field.key[..8].try_into().unwrap()),
        }
    }
    fn update(&mut self, eye: [f32; 3], n: usize) {
        for _ in 0..n {
            let mut e = self.d.create_command_encoder(&Default::default());
            self.c.encode(&self.d, &mut e, Some(eye));
            self.q.submit([e.finish()]);
        }
        self.d.poll(PollType::wait_indefinitely()).unwrap();
    }
    fn run(
        &self,
        b: &HybridTraceBackend,
        clip: Option<ClipmapBindings<'_>>,
        rays: &[HybridRay],
        diag: bool,
    ) -> (Vec<HybridHit>, Vec<HybridDiagnostics>) {
        let d = &self.d;
        let n = rays.len() as u64;
        let input = d.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(rays),
            usage: BufferUsages::STORAGE,
        });
        let mk = |sz, usage| {
            d.create_buffer(&BufferDescriptor {
                label: None,
                size: sz,
                usage,
                mapped_at_creation: false,
            })
        };
        let gpu = BufferUsages::STORAGE | BufferUsages::COPY_SRC;
        let out = mk(n * 96, gpu);
        let stats = diag.then(|| mk(n * 32, gpu));
        let read = mk(
            n * (96 + if diag { 32 } else { 0 }),
            BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        );
        let mut e = d.create_command_encoder(&Default::default());
        b.encode(
            d,
            &mut e,
            HybridScene {
                proxies: &self.arena,
                objects: &self.objects,
                clipmap: clip,
                source_key: Some(self.source_key),
                layout: Default::default(),
            },
            &input,
            &out,
            stats.as_ref(),
            n as u32,
        )
        .unwrap();
        e.copy_buffer_to_buffer(&out, 0, &read, 0, n * 96);
        if let Some(s) = stats {
            e.copy_buffer_to_buffer(&s, 0, &read, n * 96, n * 32);
        }
        self.q.submit([e.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        read.slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let m = read.slice(..).get_mapped_range().unwrap();
        let (hits, stats) = m.split_at(n as usize * 96);
        (
            bytemuck::cast_slice(hits).to_vec(),
            bytemuck::cast_slice(stats).to_vec(),
        )
    }
}
fn ray(o: [f32; 3], d: [f32; 3], lo: f32, hi: f32) -> HybridRay {
    HybridRay {
        origin_min: [o[0], o[1], o[2], lo],
        direction_max: [d[0], d[1], d[2], hi],
    }
}
#[test]
#[ignore = "physical Vulkan GPU"]
fn mixed_hybrid_queries_seams_exit_limits_and_exact_fallback() {
    let mut fx = Gpu::new();
    let mut b = HybridTraceBackend::new(&fx.d, Default::default(), true).unwrap();
    assert!(
        b.acceleration_error().is_none(),
        "{:?}",
        b.acceleration_error()
    );
    let mut rays = vec![];
    let mut truth = vec![];
    let mut add = |o, d, lo, hi, t: f32, id: Option<u64>| {
        rays.push(ray(o, d, lo, hi));
        truth.push((t, id));
    };
    let down = [0., -1., 0.];
    let up = [0., 1., 0.];
    // The uncertain seam x=0 has nearer terrain and a farther sphere. The second ray reverses ordering.
    add([0., 5., 0.], down, 0., 20., 5., Some(FLOOR));
    add([-4., 5., 0.], down, 0., 20., 2., Some(NEAR));
    add([4., 5., 0.], down, 0., 20., 4.596, Some(SHELF));
    add([4., 0.402, 0.], down, 0., 20., 0.002, Some(FLOOR));
    add([10., 5., 0.], down, 0., 20., -1., None);
    add([0., -3., 0.], up, 0., 20., 1., Some(SPHERE));
    add([-8., 2., 0.], [1., 0., 0.], 0., 20., 0.5, Some(BOX));
    add([-8., 5., 0.], down, 0., 2.5, 2.5, Some(BOX));
    add([-4., 5., 0.], down, 2., 4., 4., Some(NEAR));
    add([-4., 5., 0.], down, 0., 1.999, -1., None);
    add([30., 5., 0.], down, 0., 20., -1., None);
    add([-3., 5., 0.], down, 0., 20., 3., Some(NEAR)); // tangent
    add([0., 0., 0.], [0., 0., 0.], 0., 1., -2., None);
    add([f32::NAN, 0., 0.], up, 0., 1., -2., None);
    add([0., 0., 0.], [0., 2., 0.], 0., 1., -2., None);
    add([0., 0., 0.], up, 2., 1., -2., None);
    add([0., 5., 0.], down, 5., 10., 7., Some(SPHERE)); // exclude exact terrain at open t_min
    add(
        [29., 12., 28.5],
        down,
        0.,
        20.,
        12. - f32::from_bits(4f32.to_bits() + 1),
        Some(UPPER),
    );
    add([29., 12., 31.5], down, 0., 20., 8., Some(LOWER));
    for bits in [35f32.to_bits() - 1, 35f32.to_bits(), 35f32.to_bits() + 1] {
        let x = f32::from_bits(bits);
        let delta = x - 35.;
        add(
            [x, 5., 36.],
            down,
            0.,
            20.,
            5. - if delta > 0. { 2. * delta } else { -delta },
            Some(CREASE),
        );
    }
    for i in -80..80 {
        let x = i as f32 * 0.25 + 0.125;
        let z = 2.75;
        add([x, 6., z], down, 0., 20., 6. - 0.1 * x, Some(FLOOR));
        // Horizontal short segments: clipmap can certify many wholly before the true crossing.
        add([x, x * 0.1 + 0.75, z], [0., 0., 1.], 0., 0.4, -1., None);
    }
    let (exact, _) = fx.run(&b, None, &rays, true);
    for (i, (h, (t, id))) in exact.iter().zip(&truth).enumerate() {
        assert!(
            (h.position_t[3] - t).abs() < 2e-5,
            "ray {i} t={} expected {t} {:?}",
            h.position_t[3],
            rays[i]
        );
        assert_eq!(h.object_id(), *id, "ray {i}");
        if matches!(id, Some(UPPER) | Some(LOWER)) {
            assert_eq!(h.position_t[3].to_bits(), t.to_bits(), "one-ULP layer {i}");
        }
        if let Some(id) = id {
            let color = match *id {
                FLOOR => [1., 0., 0.],
                SHELF => [0., 0., 1.],
                BOX | LOWER | UPPER | CREASE => [1., 1., 1.],
                _ => [0., 1., 0.],
            };
            assert_eq!(&h.albedo_metal[..3], &color);
            assert_eq!(h.albedo_metal[3], 0.75);
            assert_eq!(
                h.emissive_transmission,
                [color[0] * 0.25, color[1] * 0.25, color[2] * 0.25, 0.125]
            );
            assert_eq!(h.ext, [0.375, 1.625, 0., 0.]);
            for axis in 0..3 {
                let p = rays[i].origin_min[axis] + rays[i].direction_max[axis] * t;
                assert!(
                    (h.position_t[axis] - p).abs() < 2e-5,
                    "ray {i} world position"
                );
            }
            assert_eq!(
                h.ids[3] != u32::MAX,
                matches!(*id, FLOOR | SHELF | LOWER | UPPER | CREASE),
                "face {i}"
            );
            let d = Vec3::from_array(rays[i].direction_max[..3].try_into().unwrap());
            let n = Vec3::from_array(h.normal[..3].try_into().unwrap());
            assert!((n.length() - 1.).abs() < 1e-5 && n.dot(d) <= 1e-5);
            if *id == CREASE {
                let x = rays[i].origin_min[0];
                // Exactly on the shared edge, both triangle tests return the same t.
                // The smaller canonical face index owns the normal.
                let want = if x <= 35. {
                    Vec3::new(1., 1., 0.)
                } else {
                    Vec3::new(-2., 1., 0.)
                }
                .normalize();
                assert!(
                    n.dot(want) > 0.9999998,
                    "wrong face normal at x={x}, n={n}, want={want}"
                );
                assert_eq!(h.position_t[3].to_bits(), t.to_bits());
            }
            if *id == FLOOR || *id == SHELF {
                let slope_z = if *id == SHELF { 0.0005 } else { 0. };
                assert!(
                    n.dot(Vec3::new(-0.1, 1., -slope_z).normalize()).abs() > 0.9999998,
                    "face normal {i}: {n}"
                );
            }
        }
    }
    let check = |fx: &Gpu, b: &HybridTraceBackend, view: ClipmapBindings<'_>, phase: &str| {
        let (h, s) = fx.run(b, Some(view), &rays, true);
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(&h),
            bytemuck::cast_slice::<_, u8>(&exact),
            "{phase}"
        );
        let totals = s.iter().fold([0u32; 8], |mut a, s| {
            for j in 0..4 {
                a[j] += s.steps[j];
                a[j + 4] += s.fallback[j];
            }
            a
        });
        println!("{phase}: rays={} steps/fallback={totals:?}", h.len());
        (s, totals)
    };
    fx.update([0.; 3], 1);
    check(&fx, &b, fx.c.bindings(), "cold");
    // Offset the fully resident window so actual terrain spans L0, L1 and L2.
    fx.update([32., 0., 0.], 192);
    witness::check_witness(&fx);
    fx.update([0.; 3], 192);
    let (_, warm) = check(&fx, &b, fx.c.bindings(), "warm");
    assert!(
        warm[1] > 0 && warm[2] > 0 && warm[3] > 0,
        "exercise both certificates and refinements"
    );
    let clean = HybridTraceBackend::new(&fx.d, Default::default(), false).unwrap();
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&fx.run(&clean, Some(fx.c.bindings()), &rays, false).0),
        bytemuck::cast_slice::<_, u8>(&exact)
    );
    fx.source_key ^= 1u64 << 40;
    let (_, st) = check(&fx, &b, fx.c.bindings(), "wrong high source word");
    assert_eq!((st[1], st[2]), (0, 0));
    assert!(st[4] > 0);
    fx.source_key ^= 1u64 << 40;
    b.set_step_budget(0).unwrap();
    let (_, cap) = check(&fx, &b, fx.c.bindings(), "budget zero");
    assert!(cap[7] > 0);
    b.set_step_budget(8).unwrap();
    // Force only one X seam side stale across all levels at the first floor sample's XZ/Y footprint.
    let views = fx.c.bindings();
    for l in 0..3u32 {
        for y in [0u32, 15] {
            for z in [0u32, 15] {
                let slot = l * 4096 + 15 + 16 * (y + 16 * z);
                fx.q.write_buffer(views.tags, u64::from(slot) * 16 + 12, &[0; 4]);
            }
        }
    }
    let (seam, _) = check(&fx, &b, fx.c.bindings(), "forced seam");
    assert!(
        seam[0].fallback[0] > 0 && seam[0].steps[3] > 0,
        "nearer terrain exact despite farther sphere: {:?}",
        seam[0]
    );
    fx.update([192., 0., 0.], 1);
    let (_, cut) = check(&fx, &b, fx.c.bindings(), "cut 192m");
    assert!(cut[4] > 0);
    fx.update([0.; 3], 1);
    check(&fx, &b, fx.c.bindings(), "return");
}

#[test]
#[ignore = "physical Vulkan adapter with restricted exposed limits"]
fn limited_device_keeps_exact_backend_and_rejects_mismatched_layout() {
    let mut desc = InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = Backends::VULKAN;
    let a = pollster::block_on(Instance::new(desc).request_adapter(&Default::default())).unwrap();
    assert!(matches!(
        a.get_info().device_type,
        DeviceType::DiscreteGpu | DeviceType::IntegratedGpu
    ));
    let limits = Limits {
        max_storage_buffers_per_shader_stage: 4,
        ..Default::default()
    };
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: limits,
        ..Default::default()
    }))
    .unwrap();
    let b = HybridTraceBackend::new(&d, Default::default(), false).unwrap();
    assert!(b.acceleration_error().is_some()); // exact needs four storage buffers; clip needs six
    let snap = scene();
    let field = crate::stage::terrain_sdf::prepare_for_test(&snap).unwrap();
    let mut ids = Vec::new();
    let (arena, _, _) = crate::stage::frame_data::pack_gi_proxies(
        &snap,
        Default::default(),
        Some(&field),
        true,
        Some(&mut ids),
    );
    let storage = |data: &[u8]| {
        d.create_buffer_init(&util::BufferInitDescriptor {
            label: None,
            usage: BufferUsages::STORAGE,
            contents: data,
        })
    };
    let arena = storage(bytemuck::cast_slice(&arena));
    let objects = storage(bytemuck::cast_slice(&ids));
    let input = storage(bytemuck::bytes_of(&ray(
        [0., 5., 0.],
        [0., -1., 0.],
        0.,
        20.,
    )));
    let out = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 96,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = d.create_buffer(&BufferDescriptor {
        label: None,
        size: 96,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let s = |layout| HybridScene {
        proxies: &arena,
        objects: &objects,
        clipmap: None,
        source_key: None,
        layout,
    };
    let mut enc = d.create_command_encoder(&Default::default());
    let wrong = HybridBvhOptions {
        threaded: true,
        ..Default::default()
    };
    assert!(b
        .encode(&d, &mut enc, s(wrong), &input, &out, None, 1)
        .unwrap_err()
        .contains("layout"));
    assert!(b
        .encode(&d, &mut enc, s(Default::default()), &input, &out, None, 2)
        .is_err());
    b.encode(&d, &mut enc, s(Default::default()), &input, &out, None, 1)
        .unwrap();
    enc.copy_buffer_to_buffer(&out, 0, &read, 0, 96);
    q.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let m = read.slice(..).get_mapped_range().unwrap();
    let h: HybridHit = bytemuck::pod_read_unaligned(&m);
    assert_eq!((h.position_t[3], h.object_id()), (5., Some(FLOOR)));
    println!(
        "4-storage limit: exact terrain t=5, u64 owner={FLOOR}; cache unsupported as required"
    );
}
