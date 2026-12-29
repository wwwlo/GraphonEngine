//! Differential readbacks of actual Hybrid closest/visibility and its page-3 work counters.
use super::*;

// Use the actual inline Hybrid pipeline import: only bindings reachable from this
// entry point are required. No test implementation of the intersection or material logic.
const QUERY: &str = r#"
struct SegmentQaResult {
    normal_t:vec4f, status:vec4f, albedo:vec4f, emission:vec4f, ext:vec4f, audit:vec4f,
}
@group(2) @binding(10) var<storage,read> segment_qa_rays:array<HybridRay>;
@group(2) @binding(11) var<storage,read_write> segment_qa_rows:array<SegmentQaResult>;
@compute @workgroup_size(1)
fn check_proxies(@builtin(global_invocation_id) index:vec3u) {
    let r=segment_qa_rays[index.x];
    let h=hybrid_closest_candidate(r);
    let blocked=proxy_visible(r.origin_min.xyz,r.direction_max.xyz,r.direction_max.w);
    var out:SegmentQaResult;
    out.normal_t.w=h.t;
    // Keep integer identity lossless, but avoid transporting a NaN miss sentinel.
    out.status=vec4f(bitcast<f32>(h.primitive+1u),bitcast<f32>(h.face+1u),select(0.,1.,blocked),0.);
    if h.t>=0. {
        let p=r.origin_min.xyz+h.t*r.direction_max.xyz;
        out.normal_t=vec4f(hybrid_normal(h.primitive,h.face,p,r.direction_max.xyz),h.t);
        let m=proxy_material(h.primitive);
        out.albedo=m.albedo_metal;out.emission=m.emissive;out.ext=m.ext;
    }
    out.audit=vec4f(pt_audit_proxy);
    segment_qa_rows[index.x]=out;
}
"#;

type Ray = [f32; 8];
type Row = [f32; 24];
fn run(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    arena: Vec<f32>,
    rays: &[Ray],
    options: ProxyBvhOptions,
) -> Vec<Row> {
    let mut source = crate::resources::resolve_ssrtgi_hybrid_source(false, options);
    source.push_str(QUERY);
    gpu_queries_compiled(device, queue, arena, rays, &source, (2, 6), 3)
}

fn assert_same(
    refs: &[Row],
    got: &[Row],
    rays: &[Ray],
    label: &str,
    equal_work: bool,
) -> [[u64; 2]; 2] {
    assert_eq!(refs.len(), rays.len());
    assert_eq!(got.len(), rays.len());
    let mut sums = [[0; 2]; 2];
    for (i, (a, b)) in refs.iter().zip(got).enumerate() {
        for j in 0..if equal_work { 24 } else { 20 } {
            assert_eq!(
                a[j].to_bits(),
                b[j].to_bits(),
                "{label} ray {i} {:?} field {j}: {:?} -> {:?}",
                rays[i],
                a,
                b
            );
        }
        for (sum, row) in sums.iter_mut().zip([a, b]) {
            sum[0] += row[21] as u64;
            sum[1] += row[23] as u64;
        }
    }
    eprintln!(
        "{label}: {} rays; closest/visibility primitive tests {:?} -> {:?}",
        rays.len(),
        sums[0],
        sums[1]
    );
    sums
}

fn assert_analytic(rows: &[Row]) {
    for ((ray, _), row) in RAYS.iter().zip(rows) {
        let hit = closest(*ray, 0..CENTERS.len());
        let blocked = hit.is_some_and(|h| h.distance < ray[3]);
        assert_eq!(row[6] != 0., blocked, "visibility {ray:?}");
        if let Some(h) = hit {
            assert_eq!(row[4].to_bits(), h.id as u32 + 1, "id {ray:?}");
            assert!((h.distance - row[3]).abs() < 4e-4, "distance {ray:?}");
            for (a, b) in row[..3].iter().zip(h.normal) {
                assert!((a - b).abs() < 4e-4, "normal {ray:?}");
            }
            let [albedo, emission, extension] = material(h.id);
            assert_eq!(row[8..12], albedo);
            assert_eq!(row[12..16], emission);
            assert_eq!(row[16..20], extension);
        } else {
            assert_eq!(row[3], -1., "miss {ray:?}");
        }
    }
}

fn vertical(x: f32, y: f32, z: f32, limit: f32) -> Ray {
    [x, y, z, 0.01, -0., -1., 0., limit]
}
fn mixed_rays() -> Vec<Ray> {
    let mut r: Vec<_> = RAYS
        .iter()
        .map(|(a, _)| vertical(a[0], a[1], a[2], a[3]))
        .collect();
    // Includes whole-leaf hits in the gaps, tangent & exact open/closed endpoint;
    // alternate signed zero, a small nonzero slope, a distant origin, range and invalid cases.
    for i in -55..=88 {
        for j in -2..=2 {
            r.push(vertical(i as f32 * 0.25, 8., j as f32 * 0.25, 16.));
        }
    }
    for t in [
        f32::from_bits(4.5f32.to_bits() - 1),
        4.5,
        f32::from_bits(4.5f32.to_bits() + 1),
    ] {
        r.push(vertical(-6., 5., 0., t));
    }
    r.extend([
        [21., 5., 0., 0., 0., -1., -0., 10.],
        [-5.5, 5., 0., 0., -1e-10, -1., -0., 10.],
        [20., 2., -8192., 0., -0., 0., 1., 16384.],
        [20., 0., -1e19, 0., 0., 0., 1., 2e19],
        [20., 5., 0., 5., 0., -1., 0., 5.],
        [20., 5., 0., 0., 0., -1., 0., 0.],
        [20., 5., 0., 0., 0., 0., 0., 10.],
    ]);
    r
}

fn check_malformed(arena: &mut [f32]) {
    let base = 1 + arena[0] as usize + 4 * arena[1] as usize;
    let mut i = 0;
    while i < arena[2] as usize {
        let p = (base + i * 2) * 4;
        if arena[p + 3] < 0. {
            // Non-integral negative, out of range, NaN and a legacy positive rank.
            arena[p + 12..p + 16].copy_from_slice(&[-0.5, -33554432., f32::NAN, 7.]);
            i += 2;
        } else {
            i += 1;
        }
    }
}

fn hardware() -> (wgpu::Device, wgpu::Queue) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    eprintln!("Segment masks: {:?} {:?}", info.name, info.backend);
    assert!(matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    pollster::block_on(adapter.request_device(&Default::default())).unwrap()
}

#[test]
#[ignore = "requires a hardware GPU"]
fn segment_masks_hybrid_gpu_conformance() {
    let (d, q) = hardware();
    let off = ProxyBvhOptions::default();
    let on = ProxyBvhOptions {
        segment_masks: true,
        ..off
    };
    let rays = mixed_rays();
    let old = mixed_arena(off);
    let new = mixed_arena(on);
    let baseline = run(&d, &q, old.clone(), &rays, off);
    assert_analytic(&baseline);
    let enabled = run(&d, &q, new.clone(), &rays, on);
    let [a, b] = assert_same(&baseline, &enabled, &rays, "median", false);
    assert!(
        b[0] < a[0] && b[1] < a[1],
        "no effective rejection {a:?} -> {b:?}"
    );
    assert_same(
        &baseline,
        &run(&d, &q, old.clone(), &rays, on),
        &rays,
        "old zero metadata",
        true,
    );
    assert_same(
        &baseline,
        &run(&d, &q, new.clone(), &rays, off),
        &rays,
        "new metadata + disabled shader",
        true,
    );
    let mut malformed = new;
    check_malformed(&mut malformed);
    assert_same(
        &baseline,
        &run(&d, &q, malformed, &rays, on),
        &rays,
        "malformed metadata",
        true,
    );
    for o in [
        ProxyBvhOptions { sah: true, ..off },
        ProxyBvhOptions {
            near_first: true,
            ..off
        },
        ProxyBvhOptions {
            threaded: true,
            ..off
        },
    ] {
        let mask = ProxyBvhOptions {
            segment_masks: true,
            ..o
        };
        let no = run(&d, &q, mixed_arena(o), &rays, o);
        let yes = run(&d, &q, mixed_arena(mask), &rays, mask);
        assert_same(&no, &yes, &rays, &format!("{o:?}"), o.sah);
        let tie = [3.499, 3.5, 4.].map(|max| [4., 0., 0., 0.01, -1., -0., 0., max]);
        let no = run(&d, &q, tie_arena(o), &tie, o);
        let yes = run(&d, &q, tie_arena(mask), &tie, mask);
        assert_same(&no, &yes, &tie, "equal-depth sphere/OBB", false);
        assert_eq!(yes[1][3], 3.5);
        assert_eq!(yes[1][6], 0.);
        assert_eq!(yes[2][6], 1.);
    }

    // Same physical record order, stale candidate metadata for a lane which has
    // become typed terrain with a corrupt (out-of-arena) source. Unknown is
    // neither visible nor a verified miss even when the primitive bounds miss.
    let corrupt = |mut a: Vec<f32>| {
        for i in 0..a[1] as usize {
            let p = (1 + a[0] as usize + 4 * i) * 4;
            a[p + 3] = -1.;
            a[p + 7] = (a.len() / 4 + 32) as f32;
        }
        a
    };
    let invalid_rays = [vertical(-7.3, 5., 0., 10.), vertical(-10.2, 5., 0., 10.)];
    let no = run(&d, &q, corrupt(old), &invalid_rays, off);
    let yes = run(&d, &q, corrupt(mixed_arena(on)), &invalid_rays, on);
    assert_same(&no, &yes, &invalid_rays, "corrupt typed terrain", false);
    assert!(
        yes.iter().any(|r| r[3] == -2. && r[6] == 1.),
        "fixture must encounter invalid terrain"
    );
}

// Ill-conditioned and sheared model matrices exercise the shader's *actual*
// rounded inverse rows. Do not compare to an idealized inverse for these cases.
#[test]
#[ignore = "requires a hardware GPU"]
fn segment_masks_ill_conditioned_and_legacy_gpu() {
    let (d, q) = hardware();
    let off = ProxyBvhOptions::default();
    let on = ProxyBvhOptions {
        segment_masks: true,
        ..off
    };
    let mut scene = snap_with(
        Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let prototype = scene.instances[0].clone();
    let transforms = [
        Mat4::from_scale(Vec3::new(1.0 / 1024., 32., 0.25)),
        Mat4::from_cols_array_2d(&[
            [1., 0., 0., 0.],
            [8., 0.125, 0., 0.],
            [0.125, 0., 0.5, 0.],
            [2., 0., 0., 1.],
        ]),
        Mat4::from_scale_rotation_translation(
            Vec3::new(-1., 0.25, 2.),
            glam::Quat::from_rotation_z(0.7),
            Vec3::new(-2., 0., 0.),
        ),
        Mat4::from_translation(Vec3::new(8., 0., 0.)),
    ];
    scene.instances = transforms
        .into_iter()
        .enumerate()
        .map(|(i, m)| {
            let mut r = prototype.clone();
            r.model = m;
            r.prev_model = m;
            r.object_id = (i + 1) as _;
            r.material.forward = false;
            r
        })
        .collect::<Vec<_>>()
        .into();
    let arena = |o| super::super::super::build_gi_scene_with_options(&scene, o).0;
    let mut rays = vec![];
    for x in [-2., -0.01, -1. / 2048., 0., 1. / 2048., 0.01, 2., 5., 8.] {
        for z in [0., 0.01, 0.1249999, 0.125, 0.1250001] {
            rays.push(vertical(x, 20., z, 40.));
            rays.push([x, 20., z, 0., -1e-8, -1., -0., 40.]);
        }
    }
    // Dedicated controls; the broad sheared proxy covers all of the near-surface sweep.
    rays.push(vertical(200., 20., 0., 40.));
    rays.push(vertical(8., 20., 0., 40.));
    let no = run(&d, &q, arena(off), &rays, off);
    let yes = run(&d, &q, arena(on), &rays, on);
    assert_same(&no, &yes, &rays, "affine proxy stress", false);
    assert_eq!(no[no.len() - 2][3], -1., "outside all world bounds");
    assert_eq!(
        no[no.len() - 1][3],
        19.5,
        "through the translated unit cube"
    );

    // Legacy has different sphere/slab arithmetic; EVEN a historical numerical
    // false hit is part of its existing behaviour, never input to a Hybrid proof.
    let mut legacy: Vec<_> = mixed_rays()
        .into_iter()
        .map(|r| [r[0], r[1], r[2], r[7], r[4], r[5], r[6], 0.])
        .collect();
    legacy.push([20., 2., -8192., 16384., 0., 0., 1., 0.]);
    let no = gpu_queries(&d, &q, mixed_arena(off), &legacy, off);
    let yes = gpu_queries(&d, &q, mixed_arena(on), &legacy, on);
    assert_same(&no, &yes, &legacy, "legacy SSR/proxy", true);
}

// Exercise tables spanning multiple independently traversed leaves.
mod grouped;
