#[path = "support/gpu.rs"]
mod gpu;
#[path = "support/oracle.rs"]
mod oracle;
use glam::{DVec3, Vec3};
use graphon_sdf::*;
use std::sync::Arc;
use std::time::Instant;

const BOX_V: [[f32; 3]; 8] = [
    [-1., -1., -1.],
    [1., -1., -1.],
    [1., 1., -1.],
    [-1., 1., -1.],
    [-1., -1., 1.],
    [1., -1., 1.],
    [1., 1., 1.],
    [-1., 1., 1.],
];
const BOX_F: [[u32; 3]; 12] = [
    [0, 2, 1],
    [0, 3, 2],
    [4, 5, 6],
    [4, 6, 7],
    [0, 1, 5],
    [0, 5, 4],
    [3, 7, 6],
    [3, 6, 2],
    [0, 4, 7],
    [0, 7, 3],
    [1, 2, 6],
    [1, 6, 5],
];
#[test]
fn validate_wgsl_including_gi() {
    for s in [MESH_TO_SDF, GI_SAMPLE] {
        let module = naga::front::wgsl::parse_str(s).expect("SDF shader parses");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("SDF shader validates");
    }
}
fn q(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p).round() as usize]
}
fn angle(a: DVec3, b: DVec3) -> f64 {
    a.normalize()
        .dot(b.normalize())
        .clamp(-1., 1.)
        .acos()
        .to_degrees()
}
struct Fixture<'a> {
    name: &'a str,
    v: &'a [[f32; 3]],
    f: &'a [[u32; 3]],
    res: SdfResolution,
    padding: f32,
    signed: bool,
}
// Trilinear reference formed from exact f64 triangle distances quantized to f16
// at the eight virtual texel centers. Independent of atlas layout and page order.
fn stencil_reference(p: DVec3, mesh: &SdfMesh, tris: &[oracle::Tri]) -> (f64, bool) {
    let n = mesh.resolution.size() as i32;
    let voxel = ((mesh.bounds.max - mesh.bounds.min) / n as f32).as_dvec3();
    let min = mesh.bounds.min.as_dvec3();
    let grid = (p - min) / voxel - DVec3::splat(0.5);
    let base = grid
        .floor()
        .clamp(DVec3::ZERO, DVec3::splat(f64::from(n - 2)));
    let w = (grid - base).clamp(DVec3::ZERO, DVec3::ONE);
    let bi = base.as_ivec3();
    let seam = bi.x % 8 == 7 || bi.y % 8 == 7 || bi.z % 8 == 7;
    let mut total = 0.;
    for i in 0..8 {
        let o = DVec3::new(f64::from(i & 1), f64::from((i >> 1) & 1), f64::from(i >> 2));
        let center = min + (base + o + DVec3::splat(0.5)) * voxel;
        let tap = half::f16::from_f64(oracle::sample(center, tris, mesh.signed).d).to_f64();
        let k = DVec3::ONE - (o - w).abs();
        total += tap * k.x * k.y * k.z;
    }
    (total, seam)
}
fn check_field(device: &wgpu::Device, queue: &wgpu::Queue, baker: &SdfBaker, case: Fixture) {
    let Fixture {
        name,
        v,
        f,
        res,
        padding,
        signed,
    } = case;
    let mesh = SdfMesh::prepare(
        v,
        f,
        res,
        padding,
        if signed {
            OpenMeshPolicy::Reject
        } else {
            OpenMeshPolicy::UnsignedShell
        },
    )
    .unwrap();
    assert_eq!(mesh.signed, signed);
    let tris = oracle::triangles(v, f);
    let ids: Vec<u32> = (0..f.len())
        .map(|i| 0xde000000u32 + (i / 2) as u32 * 17)
        .collect();
    let mut cache = SdfCache::default();
    let now = Instant::now();
    let legacy = cache.get_or_bake(baker, device, queue, &mesh).unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let physics_ms = now.elapsed().as_secs_f64() * 1000.;
    let now = Instant::now();
    let compact = cache
        .get_or_bake_gi(baker, device, queue, &mesh, None)
        .unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let gi_ms = now.elapsed().as_secs_f64() * 1000.;
    let labeled = cache
        .get_or_bake_gi(baker, device, queue, &mesh, Some(&ids))
        .unwrap();
    assert!(Arc::ptr_eq(
        &compact,
        &cache
            .get_or_bake_gi(baker, device, queue, &mesh, None)
            .unwrap()
    ));
    assert!(Arc::ptr_eq(
        &labeled,
        &cache
            .get_or_bake_gi(baker, device, queue, &mesh, Some(&ids))
            .unwrap()
    ));
    assert_eq!(
        cache.bytes(),
        legacy.resident_bytes() + compact.resident_bytes() + labeled.resident_bytes()
    );
    assert_eq!(compact.distance.format(), wgpu::TextureFormat::R16Float);
    assert!(compact.materials.is_none());
    assert_eq!(
        labeled.materials.as_ref().unwrap().format(),
        wgpu::TextureFormat::R32Uint
    );
    assert!(compact.resident_bytes() < legacy.resident_bytes());
    assert!(cache
        .get_or_bake_gi(baker, device, queue, &mesh, Some(&ids[1..]))
        .is_err());
    let mut invalid_ids = ids.clone();
    invalid_ids[0] = UNKNOWN_MATERIAL;
    assert!(cache
        .get_or_bake_gi(baker, device, queue, &mesh, Some(&invalid_ids))
        .is_err());
    let mut mutated = mesh.clone();
    mutated.triangles[0][0] += 1.;
    assert!(cache
        .get_or_bake_gi(baker, device, queue, &mutated, None)
        .is_err());
    let legacy_data = legacy.read_asset(device, queue).unwrap();
    // Decode and upload the legacy physics wire format without a rebake or conversion.
    let bytes = legacy_data.encode().unwrap();
    let decoded = SdfAsset::decode(&bytes).unwrap();
    assert_eq!(
        decoded
            .upload(device, queue)
            .unwrap()
            .read_asset(device, queue)
            .unwrap()
            .texels,
        legacy_data.texels
    );
    let n = res.size();
    let voxel = (mesh.bounds.max - mesh.bounds.min) / n as f32;
    let diag = voxel.length() as f64;
    let stride = 1;
    let mut pts = Vec::new();
    let mut indices = Vec::new();
    for z in (0..n).step_by(stride) {
        for y in (0..n).step_by(stride) {
            for x in (0..n).step_by(stride) {
                let coord = Vec3::new(x as f32, y as f32, z as f32) + Vec3::splat(0.5);
                pts.push((mesh.bounds.min + voxel * coord).extend(0.).to_array());
                indices.push((x + n * (y + n * z)) as usize);
            }
        }
    }
    let grid_count = pts.len();
    for i in (0..grid_count).step_by(7) {
        let p = Vec3::from_array(pts[i][0..3].try_into().unwrap())
            + voxel * Vec3::new(0.27, -0.23, 0.39);
        pts.push(p.extend(0.).to_array());
    }
    pts.push((mesh.bounds.max + Vec3::splat(1.)).extend(0.).to_array());
    let plain = gpu::query(device, queue, &compact, &pts);
    let with_ids = gpu::query(device, queue, &labeled, &pts);
    assert_eq!(plain.last().unwrap().flags[0], 0);
    let mut seams = 0;
    let mut max_interp_error = 0f64;
    let mut material_point = None;
    let mut errors = vec![];
    let mut sub_errors = vec![];
    let mut pn = vec![];
    let mut gn = vec![];
    let (
        mut rejected,
        mut accepted,
        mut material,
        mut checked_sign,
        mut inside,
        mut physics_checked,
    ) = (0, 0, 0, 0, 0, 0);
    for (i, &point) in pts.iter().enumerate() {
        let r = plain[i];
        let m = with_ids[i];
        let p = DVec3::new(point[0] as f64, point[1] as f64, point[2] as f64);
        let reference = oracle::sample(p, &tris, signed);
        if i < grid_count {
            let b = &legacy_data.texels[8 * indices[i]..][..8];
            let row: [f64; 4] = std::array::from_fn(|k| {
                half::f16::from_bits(u16::from_le_bytes([b[2 * k], b[2 * k + 1]])).to_f64()
            });
            if row[3] != 65504. {
                let er = (row[3] - reference.d).abs();
                assert!(
                    er < reference.d.abs() * 0.001 + 0.000009,
                    "{name}: collision d {er} {:?}",
                    point
                );
                if reference.normal_unique {
                    pn.push(angle(DVec3::new(row[0], row[1], row[2]), reference.n));
                }
                physics_checked += 1;
            }
        }
        if r.flags[0] == 0 {
            assert_eq!(f32::from_bits(r.flags[2]), 0.);
            rejected += 1;
            continue;
        }
        accepted += 1;
        let d = r.value[3] as f64;
        let err = (d - reference.d).abs();
        if i < grid_count {
            assert!(
                err < reference.d.abs() * 0.001 + 0.000009,
                "{name}: center d {err}, {:?}, {d}, {}",
                point,
                reference.d
            );
            errors.push(err);
        } else {
            assert!(
                err < diag + reference.d.abs() * 0.001 + 0.000009,
                "{name}: interpolation exceeds Lipschitz bound"
            );
            let (interpolated, seam) = stencil_reference(p, &mesh, &tris);
            let e = (interpolated - d).abs();
            assert!(
                e < reference.d.abs() * 0.001 + diag * 0.0001 + 4.0e-6,
                "{name}: filtering/halo error {e} @ {p:?}"
            );
            seams += usize::from(seam);
            max_interp_error = max_interp_error.max(e);
            sub_errors.push(err);
        }
        let safe = f32::from_bits(r.flags[2]) as f64;
        assert!(
            safe >= 0. && safe <= reference.d.max(0.) + 1.0e-6,
            "{name}: unsafe step {safe} vs {}",
            reference.d
        );
        if i < grid_count && reference.d.abs() > 1.0e-5 {
            assert_eq!(d < 0., reference.d < 0., "{name}: sign at {point:?}");
            checked_sign += 1;
            if d < 0. {
                inside += 1;
            }
        }
        if m.flags[0] != 0 {
            assert!((m.value[3] - r.value[3]).abs() < 1.0e-5);
            if i < grid_count && m.flags[3] != UNKNOWN_MATERIAL && reference.normal_unique {
                assert!(
                    reference
                        .nearest_faces
                        .iter()
                        .any(|&face| ids[face] == m.flags[3]),
                    "{name}: material {point:?}: {} vs {:?}",
                    m.flags[3],
                    reference.nearest_faces
                );
                material += 1;
                material_point = Some((point, m.flags[3]));
            }
        }
        // Exclude non-differentiable loci; only score GI normals on locally planar,
        // smooth patches whose independent oracle normal is stable throughout a stencil.
        if reference.normal_unique && i % 5 == 0 && reference.d.abs() > diag * 0.02 {
            let near = voxel.as_dvec3();
            let stable = (0..8).all(|j| {
                let step = DVec3::new(
                    if j & 1 == 0 { -1. } else { 1. },
                    if j & 2 == 0 { -1. } else { 1. },
                    if j & 4 == 0 { -1. } else { 1. },
                ) * near;
                let neighbor = oracle::sample(p + step, &tris, signed);
                neighbor.normal_unique && reference.n.dot(neighbor.n) > 0.997
            });
            if stable {
                assert_eq!(r.flags[1], 1, "{name}: smooth normal missing");
                gn.push(angle(
                    DVec3::new(r.value[0] as f64, r.value[1] as f64, r.value[2] as f64),
                    reference.n,
                ));
            }
        }
    }
    assert!(accepted > 0 && checked_sign > 0 && material > 0 && physics_checked > 0);
    if signed {
        assert!(inside > 0);
    }
    let sparse = compact.page_table().is_some();
    if name.contains("sparse") {
        assert!(sparse && rejected > 1);
    } else {
        assert!(!sparse);
    }
    let gp = if gn.is_empty() { 0. } else { q(&mut gn, 0.95) };
    let gm = gn.last().copied().unwrap_or(0.);
    let pp = q(&mut pn, 0.95);
    let pm = *pn.last().unwrap();
    let err95 = q(&mut errors, 0.95);
    let err_max = *errors.last().unwrap();
    let off95 = q(&mut sub_errors, 0.95);
    let offmax = *sub_errors.last().unwrap();
    println!("{name}: n={n} sparse={sparse} physical={} bytes(P/G/G+M)={}/{}/{} bake_wait_ms(P/G)={physics_ms:0.3}/{gi_ms:0.3}; queries={}/{} sign={} inside={} material={} physics={} center_p95/max={err95:0.8}/{err_max:0.8} offgrid_p95/max={off95:0.8}/{offmax:0.8} normal_deg_p95/max(P/G)={pp:0.4}/{pm:0.4} {gp:0.4}/{gm:0.4} normal_counts={}/{}",compact.physical_resolution(),legacy.resident_bytes(),compact.resident_bytes(),labeled.resident_bytes(),accepted,rejected,checked_sign,inside,material,physics_checked,pn.len(),gn.len());
    assert!(
        !gn.is_empty() && gp < 3. && gm < 12.,
        "{name}: stable gradient error"
    );
    assert!(pp < 0.1 && pm < 1., "{name}: collision normal error");
    let changed_ids: Vec<u32> = ids.iter().map(|x| x + 1).collect();
    let changed = cache
        .get_or_bake_gi(baker, device, queue, &mesh, Some(&changed_ids))
        .unwrap();
    assert!(!Arc::ptr_eq(&changed, &labeled));
    let (pt, id) = material_point.unwrap();
    let changed_answer = gpu::query(device, queue, &changed, &[pt]);
    assert_eq!(changed_answer[0].flags[3], id + 1);
    assert!(seams > 0);
    println!("{name}: cross-brick stencil samples {seams}, max GPU vs independently interpolated f16 distance {max_interp_error:.8}");
    cache.clear();
    assert_eq!(cache.bytes(), 0);
}
// Exercise maximum metadata dimensions and the true copy layout on the
// physical GPU without materializing a dense 256^3 CPU readback.
fn large_fields(d: &wgpu::Device, q: &wgpu::Queue, baker: &SdfBaker) {
    for (res, padding, expect_sparse) in [
        (SdfResolution::R128, 0.06, false),
        (SdfResolution::R256, 12., true),
    ] {
        let mesh = SdfMesh::prepare(&BOX_V, &BOX_F, res, padding, OpenMeshPolicy::Reject).unwrap();
        let field = baker.bake_gi(d, q, &mesh, None).unwrap();
        assert_eq!(field.page_table().is_some(), expect_sparse);
        let points = [
            [-0.40, 0.2, 0.1, 0.],
            [-1.02, 0.2, 0.1, 0.],
            [1.02, 0.2, 0.1, 0.],
            [0.2, 0.2, -1.02, 0.],
            [0.2, 12., 0.1, 0.],
        ];
        let ans = gpu::query(d, q, &field, &points);
        for (i, &expected) in [-0.60, 0.02, 0.02, 0.02].iter().enumerate() {
            assert_eq!(ans[i].flags[0], 1);
            assert!((ans[i].value[3] - expected).abs() < 0.0015);
        }
        assert_eq!(ans[4].flags[0], 0);
        println!("max-size smoke: n={} sparse={expect_sparse}, physical={} R16 resident={} bytes, 4/4 distances + invalid far page", res.size(),field.physical_resolution(),field.resident_bytes());
    }
}
#[test]
#[ignore = "uses a physical GPU"]
fn real_device_triangle_oracle() {
    let (d, q) = gpu::device();
    let scope = d.push_error_scope(wgpu::ErrorFilter::Validation);
    let baker = pollster::block_on(SdfBaker::new(&d)).unwrap();
    check_field(
        &d,
        &q,
        &baker,
        Fixture {
            name: "box_dense_edges",
            v: &BOX_V,
            f: &BOX_F,
            res: SdfResolution::R32,
            padding: 0.32,
            signed: true,
        },
    );
    let skewed = BOX_V.map(|[x, y, z]| {
        [
            x + 0.29 * y - 0.18 * z,
            0.65 * y + 0.41 * z,
            0.56 * z + 0.19 * x,
        ]
    });
    check_field(
        &d,
        &q,
        &baker,
        Fixture {
            name: "oblique_closed",
            v: &skewed,
            f: &BOX_F,
            res: SdfResolution::R32,
            padding: 0.31,
            signed: true,
        },
    );
    let reverse = BOX_F.map(|[a, b, c]| [a, c, b]);
    check_field(
        &d,
        &q,
        &baker,
        Fixture {
            name: "reversed_sparse",
            v: &BOX_V,
            f: &reverse,
            res: SdfResolution::R64,
            padding: 7.,
            signed: true,
        },
    );
    let v = [
        [0.012, -0.61, 0.32],
        [-0.42, 0.371, 0.028],
        [0.73, 0.096, -0.4],
        [0.17, 0.57, 0.09],
        [-0.55, -0.19, 0.62],
        [-0.549, -0.187, 0.623],
        [-0.548, -0.191, 0.624],
    ];
    let f = [[0, 1, 2], [1, 3, 2], [4, 5, 6]];
    check_field(
        &d,
        &q,
        &baker,
        Fixture {
            name: "slanted_open_tiny",
            v: &v,
            f: &f,
            res: SdfResolution::R32,
            padding: 0.2,
            signed: false,
        },
    );
    large_fields(&d, &q, &baker);
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    if let Some(e) = pollster::block_on(scope.pop()) {
        panic!("SDF GPU validation: {e}");
    }
}

/// Diagnostic only: this is time to create and finish an uncached field, not a
/// GPU timestamp, frame time, or performance gate. Run with --test-threads=1.
#[test]
#[ignore = "uses a physical GPU; run without competing GPU work"]
fn real_device_warm_bake_latency() {
    let (device, queue) = gpu::device();
    let baker = pollster::block_on(SdfBaker::new(&device)).unwrap();
    for (name, res, padding) in [
        ("dense64", SdfResolution::R64, 0.07),
        ("sparse128", SdfResolution::R128, 8.),
    ] {
        let mesh = SdfMesh::prepare(&BOX_V, &BOX_F, res, padding, OpenMeshPolicy::Reject).unwrap();
        let mut times = [Vec::new(), Vec::new()];
        for cycle in 0..18 {
            // Alternating ABBA cancels a steady frequency drift. First two cycles warm up.
            for format in [0, 1, 1, 0] {
                let t = Instant::now();
                let bytes = if format == 0 {
                    let field = baker.bake(&device, &queue, &mesh).unwrap();
                    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    field.resident_bytes()
                } else {
                    let field = baker.bake_gi(&device, &queue, &mesh, None).unwrap();
                    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                    field.resident_bytes()
                };
                std::hint::black_box(bytes);
                let ms = t.elapsed().as_secs_f64() * 1000.;
                if cycle >= 2 {
                    times[format].push(ms);
                }
            }
        }
        for (f, times) in ["RGBA16F", "R16F"].into_iter().zip(&mut times) {
            println!("{name} {f} raw_wall_ms {times:?}");
            let median = q(times, 0.5);
            let p95 = q(times, 0.95);
            println!(
                "{name} {f} n={} bake+wait wall ms p50={median:.4}, p95={p95:.4}",
                times.len()
            );
        }
    }
}
