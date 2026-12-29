//! Production-packer -> Vulkan -> mapped-buffer checks for 16/32-lane masks.
//! Do not make this a four-primitive scene: we want bit 31, multiple leaves
//! per table, and multiple consecutive tables from the same query.
use super::*;
use std::collections::BTreeMap;

const N: usize = 64;
const WIDTHS: [u8; 2] = [16, 32];

#[derive(Clone, Copy)]
struct Primitive {
    position: Vec3,
    sphere: bool,
    id: usize,
}

fn fixture() -> Vec<Primitive> {
    // First group has analytic spheres; right half alternates spheres/OBBs.
    // Four units apart on X, alternating Z creates genuine empty corridors.
    let mut scene: Vec<_> = (0..N)
        .map(|i| Primitive {
            position: Vec3::new(i as f32 * 4. - 126., 0., if i & 2 == 0 { -2. } else { 2. }),
            sphere: i < 32 || i % 2 == 0,
            id: 0,
        })
        .collect();
    let mut ids = [0, scene.iter().filter(|p| p.sphere).count()];
    for p in &mut scene {
        let next = &mut ids[usize::from(!p.sphere)];
        p.id = *next;
        *next += 1;
    }
    scene
}

fn pack(prims: &[Primitive], options: ProxyBvhOptions) -> Vec<f32> {
    let mut scene = snap_with(
        Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let prototype = scene.instances[0].clone();
    scene.instances = prims
        .iter()
        .map(|p| {
            let mut i = prototype.clone();
            i.mesh = if p.sphere {
                MeshId::SPHERE
            } else {
                MeshId::CUBE
            };
            i.model = Mat4::from_translation(p.position);
            i.prev_model = i.model;
            i.object_id = (5000 + p.id) as _;
            i.material.forward = false;
            let v = (p.id + 1) as f32 / 128.;
            i.material.albedo = Vec3::new(v, 0.25, 0.5);
            i.material.metalness = v;
            i.material.emissive_intensity = 0.5;
            i.material.transmission = v;
            i.material.roughness = v;
            i.material.ior = 1. + v;
            i
        })
        .collect::<Vec<_>>()
        .into();
    crate::stage::frame_data::build_gi_scene_with_options(&scene, options).0
}

fn opts(width: u8) -> ProxyBvhOptions {
    ProxyBvhOptions {
        segment_group: width,
        segment_masks: true,
        ..Default::default()
    }
}

fn rays(prims: &[Primitive]) -> Vec<Ray> {
    let mut rays = Vec::new();
    for p in prims {
        let c = p.position;
        // Front-hit, off-axis normal, empty X corridor, just-before/at/after
        // the upper endpoint (closest includes it, visibility excludes it).
        for dx in [0., 0.25, 1.75] {
            rays.push(vertical(c.x + dx, 5., c.z, 10.));
        }
        let t = 5. - c.y - if p.sphere { 1. } else { 0.5 };
        for u in [t.to_bits() - 1, t.to_bits(), t.to_bits() + 1] {
            rays.push(vertical(c.x, 5., c.z, f32::from_bits(u)));
        }
        rays.push([c.x, c.y, c.z, 0.01, -0., 1., 0., 12.]); // origin inside
        rays.push([c.x + 1., 5., c.z, 0., 0., -1., -0., 10.]); // tangent
        rays.push([c.x - 0.5, 5., c.z + 0.5, 0., 1e-10, -1., -0., 10.]);
    }
    // Long empty rays enter many adjacent four-wide leaves. This is the cache
    // reuse witness: single-leaf rays alone cannot measure decoder amortization.
    for z in [-2.95, -2.7, -1.25, -0.75, 0., 0.75, 1.25, 2.7, 2.95] {
        for y in [0., 0.6, 0.9] {
            rays.push([-150., y, z, 0.01, 1., -0., 0., 300.]);
            rays.push([150., y, z, 0.01, -1., 0., -0., 300.]);
        }
    }
    rays
}

// Independent f64 intersections for the first six regular Y-rays per object.
// Does not inspect the GPU BVH, masks, ranks, or packed primitive descriptors.
fn check_oracle(prims: &[Primitive], rays: &[Ray], rows: &[Row]) {
    for chunk in 0..prims.len() {
        for k in 0..6 {
            let at = 9 * chunk + k;
            let ray = rays[at];
            let h = prims
                .iter()
                .filter_map(|p| {
                    let dx = f64::from(ray[0]) - f64::from(p.position.x);
                    let dz = f64::from(ray[2]) - f64::from(p.position.z);
                    let (height, normal) = if p.sphere {
                        let h2 = 1. - dx * dx - dz * dz;
                        if h2 < 0. {
                            return None;
                        }
                        (h2.sqrt(), [dx, h2.sqrt(), dz])
                    } else {
                        if dx.abs() > 0.5 || dz.abs() > 0.5 {
                            return None;
                        }
                        (0.5, [0., 1., 0.])
                    };
                    let t = f64::from(ray[1]) - f64::from(p.position.y) - height;
                    (t > f64::from(ray[3]) && t <= f64::from(ray[7])).then_some((t, p.id, normal))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let row = rows[at];
            if let Some((t, id, n)) = h {
                assert_eq!(row[4].to_bits(), (id + 1) as u32, "fixture primitive {at}");
                assert!(
                    (f64::from(row[3]) - t).abs() < 2e-5,
                    "fixture distance {at}"
                );
                assert_eq!(
                    row[6] != 0.,
                    t < f64::from(ray[7]),
                    "fixture visibility {at}"
                );
                for (a, b) in row[..3].iter().zip(n) {
                    assert!((f64::from(*a) - b).abs() < 2e-5, "fixture normal {at}");
                }
                let v = (id + 1) as f32 / 128.;
                assert_eq!(
                    row[8..20],
                    [v, 0.25, 0.5, v, v * 0.5, 0.125, 0.25, v, v, 1. + v, 0., 0.]
                );
            } else {
                assert_eq!(row[3], -1., "fixture miss {at}");
                assert_eq!(row[6], 0., "fixture unblocked {at}");
            }
        }
    }
}

// Traverse actual child links. The node arena includes the tails of the
// grouped tables; interpreting these as bounds would corrupt unrelated data.
fn leaves(a: &[f32]) -> Vec<usize> {
    let base = (1 + a[0] as usize + 4 * a[1] as usize) * 4;
    let mut stack = vec![0];
    let mut leaves = Vec::new();
    while let Some(n) = stack.pop() {
        let p = base + 8 * n;
        if a[p + 3] < 0. {
            leaves.push(p);
        } else {
            stack.extend([a[p + 7] as usize, a[p + 3] as usize]);
        }
    }
    leaves
}

fn table_lanes(a: &[f32], width: u8) {
    let mut tables = BTreeMap::<usize, u32>::new();
    for p in leaves(a) {
        let m = &a[p + 12..p + 16];
        assert_eq!(m[3], 70219.);
        assert_eq!(m[2] as u32 % 64, u32::from(width));
        let pair = (-m[0] - 1.) as usize;
        let start = m[1] as u32;
        let count = a[p + 7] as u32;
        let lane_mask = ((1u32 << count) - 1) << start;
        let entry = tables.entry(pair).or_default();
        assert_eq!(*entry & lane_mask, 0);
        *entry |= lane_mask;
    }
    assert_eq!(tables.len(), N / usize::from(width));
    let full = u32::MAX >> (32 - u32::from(width));
    assert!(
        tables.values().all(|&m| m == full),
        "must exercise every lane including bit 31"
    );
}

// Second readback only swaps the final result's audit payload, not the code
// being exercised. Count decodes/cache hits directly, not inferred from hits.
fn group_work(
    d: &wgpu::Device,
    q: &wgpu::Queue,
    a: Vec<f32>,
    r: &[Ray],
    o: ProxyBvhOptions,
) -> [u64; 4] {
    let mut src = crate::resources::resolve_ssrtgi_hybrid_source(false, o);
    let query = QUERY.replace("vec4f(pt_audit_proxy);", "vec4f(pt_audit_proxy_groups);");
    assert_ne!(query, QUERY);
    src.push_str(&query);
    let rows = gpu_queries_compiled(d, q, a, r, &src, (2, 6), 3);
    std::array::from_fn(|i| rows.iter().map(|r| r[20 + i] as u64).sum())
}

#[test]
#[ignore = "requires a hardware GPU"]
fn grouped_segment_masks_gpu_conformance() {
    let (d, q) = hardware();
    let scene = fixture();
    let rays = rays(&scene);
    let off = ProxyBvhOptions::default();
    let old = pack(&scene, off);
    let baseline = run(&d, &q, old.clone(), &rays, off);
    check_oracle(&scene, &rays, &baseline);
    let four = opts(4);
    let leaf4 = pack(&scene, four);
    let leaf_rows = run(&d, &q, leaf4.clone(), &rays, four);
    assert_same(&baseline, &leaf_rows, &rays, "width 4", false);
    assert_eq!(group_work(&d, &q, leaf4.clone(), &rays, four), [0; 4]);
    for width in WIDTHS {
        let o = opts(width);
        let a = pack(&scene, o);
        table_lanes(&a, width);
        let got = run(&d, &q, a.clone(), &rays, o);
        let [before, after] = assert_same(&baseline, &got, &rays, &format!("width {width}"), false);
        assert!(
            after[0] < before[0] && after[1] < before[1],
            "no useful group culls"
        );
        let counters = group_work(&d, &q, a.clone(), &rays, o);
        eprintln!("group{width}: decode/cache/direct-sphere/confirmed={counters:?}");
        assert!(
            counters.into_iter().all(|c| c > 0),
            "groups not exercised: {counters:?}"
        );
        assert_same(
            &baseline,
            &run(&d, &q, old.clone(), &rays, o),
            &rays,
            "old exact arena",
            true,
        );
        assert_same(
            &baseline,
            &run(&d, &q, leaf4.clone(), &rays, o),
            &rays,
            "old leaf4 arena",
            false,
        );
        assert_same(
            &baseline,
            &run(&d, &q, a.clone(), &rays, off),
            &rays,
            "grouped buffer, masks OFF",
            true,
        );
        for mode in [
            ProxyBvhOptions {
                near_first: true,
                ..off
            },
            ProxyBvhOptions { sah: true, ..off },
            ProxyBvhOptions {
                threaded: true,
                ..off
            },
        ] {
            let active = ProxyBvhOptions {
                segment_group: width,
                segment_masks: true,
                ..mode
            };
            let ref_rows = run(&d, &q, pack(&scene, mode), &rays, mode);
            let arena = pack(&scene, active);
            let got = run(&d, &q, arena.clone(), &rays, active);
            assert_same(
                &ref_rows,
                &got,
                &rays,
                &format!("{width}/{mode:?}"),
                mode.sah,
            );
            let counts = group_work(&d, &q, arena, &rays, active);
            if mode.near_first {
                assert!(counts[0] > 0 && counts[1] > 0);
            } else {
                assert_eq!(
                    counts, [0; 4],
                    "unsupported traversal must not decode tables"
                );
            }
        }
    }
}

fn corrupt_metadata(a: &mut [f32], kind: u8) {
    let offsets = leaves(a);
    let base = (1 + a[0] as usize + 4 * a[1] as usize) * 4;
    let tables: Vec<_> = offsets
        .iter()
        .map(|&p| (-a[p + 12] - 1.) as usize)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    assert!(tables.len() > 1);
    let header_count = a[2] as usize;
    for p in offsets {
        let pair = (-a[p + 12] - 1.) as usize;
        let ordinal = (a[p + 14] as u32) >> 6;
        let count = (a[p + 14] as u32) & 63;
        match kind {
            // Valid pointer, valid group, wrong owner. Range checks alone cannot catch this.
            0 => {
                a[p + 12] = -((tables
                    [(tables.iter().position(|&x| x == pair).unwrap() + 1) % tables.len()]
                    + 1) as f32)
            }
            // These are individually representable and within the group's lane range.
            1 => a[p + 13] = ((a[p + 13] as u32 + 4) % count) as f32,
            2 => a[p + 14] = (count + 64 * ((ordinal + 1) % (count / 4))) as f32,
            3 => a[p + 14] = (count - 1 + 64 * ordinal) as f32,
            4 => a[p + 12] = -(header_count as f32), // final pair cannot contain a whole table
            5 => a[p + 15] = f32::NAN,
            6..=8 => (),
            _ => unreachable!(),
        }
    }
    for pair in tables {
        let t = base + pair * 8;
        match kind {
            6 => a[t + 3] = 70218.,
            7 => a[t + 26 * 4 + 3] = 0.,
            // A corrupted footer that points at valid bound records, but belongs to no leaf.
            8 => a[t + 26 * 4 + 1] = a[t + 26 * 4],
            _ => (),
        }
    }
}

#[test]
#[ignore = "requires a hardware GPU"]
fn grouped_segment_masks_gpu_corrupt_and_repacked() {
    let (d, q) = hardware();
    let mut scene = fixture();
    let rq = rays(&scene);
    let off = ProxyBvhOptions::default();
    let old = pack(&scene, off);
    let refs = run(&d, &q, old.clone(), &rq, off);
    // Metadata-only corruption should preserve both answers AND exact primitive work.
    let o = opts(32);
    let arena = pack(&scene, o);
    for kind in 0..=8 {
        let mut a = arena.clone();
        corrupt_metadata(&mut a, kind);
        assert_same(
            &refs,
            &run(&d, &q, a, &rq, o),
            &rq,
            &format!("corrupt table metadata kind {kind}"),
            true,
        );
    }
    let invalidate = |mut a: Vec<f32>| {
        for i in 0..a[1] as usize {
            let b = (1 + a[0] as usize + 4 * i) * 4;
            a[b + 3] = -1.;
            a[b + 7] = (a.len() / 4 + 32) as f32;
        }
        a
    };
    let invalid = run(&d, &q, invalidate(old), &rq, off);
    assert!(
        invalid.iter().any(|r| r[3] == -2. && r[6] == 1.),
        "must visit unknown terrain"
    );
    for width in WIDTHS {
        let o = opts(width);
        let got = run(&d, &q, invalidate(pack(&scene, o)), &rq, o);
        assert_same(&invalid, &got, &rq, "typed terrain invalidation", false);
    }
    // Move one OBB across the median, then create an equal-depth tie between
    // spheres. Old/new rays witness the move; compare to the fresh exact tree,
    // not the old reference or an extrapolation of its membership.
    let moved = scene.len() - 1;
    let before = scene[moved].position;
    let after = Vec3::new(-141., 0., 2.);
    scene[moved].position = after;
    scene[2].position = scene[3].position;
    let tied = scene[2].position;
    let probes = [
        vertical(before.x, 5., before.z, 10.),
        vertical(after.x, 5., after.z, 10.),
        vertical(tied.x, 5., tied.z, 4.),
        vertical(tied.x, 5., tied.z, 4.01),
    ];
    let ref_rows = run(&d, &q, pack(&scene, off), &probes, off);
    assert_eq!(ref_rows[0][3], -1.);
    assert_eq!(ref_rows[1][4].to_bits(), scene[moved].id as u32 + 1);
    assert_eq!(ref_rows[2][3], 4.);
    assert_eq!(ref_rows[2][6], 0.);
    assert_eq!(ref_rows[3][6], 1.);
    for width in WIDTHS {
        let o = opts(width);
        assert_same(
            &ref_rows,
            &run(&d, &q, pack(&scene, o), &probes, o),
            &probes,
            "relocated + ties",
            false,
        );
    }
}
