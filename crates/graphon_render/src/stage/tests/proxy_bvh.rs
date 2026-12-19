use super::pt_scene_tests::snap_with;
use crate::bvh::ProxyBvhOptions;
use crate::mesh::{MeshId, MeshLibrary};
use glam::{Mat4, Vec3};
use std::sync::Arc;
use wgpu::{BufferUsages, util::DeviceExt};

const CENTERS: [[f32; 3]; 9] = [
    [20.0, 0.0, 0.0], // Built-in sphere.
    [6.0, 0.0, 0.0],
    [9.0, 0.0, 0.0],
    [12.0, 0.0, 0.0],
    [6.0, -3.0, 0.0],
    [-6.0, 0.0, 0.0],
    [-9.0, 0.0, 0.0],
    [-12.0, 0.0, 0.0],
    [-6.0, -3.0, 0.0],
];
const SPHERES: usize = 5;
const RAYS: [([f32; 4], Option<usize>); 14] = [
    ([-6.0, 5.0, 0.0, 10.0], Some(5)), // Both boxes lie on this ray.
    ([-9.0, 5.0, 0.0, 10.0], Some(6)),
    ([-12.0, 5.0, 0.0, 10.0], Some(7)),
    ([-6.0, -1.0, 0.0, 10.0], Some(8)),
    ([6.0, 5.0, 0.0, 10.0], Some(1)), // Both forward spheres lie on this ray.
    ([9.4, 5.0, 0.2, 10.0], Some(2)), // Non-axial normal.
    ([12.0, 5.0, 0.0, 10.0], Some(3)),
    ([6.0, -1.0, 0.0, 10.0], Some(4)),
    ([20.0, 5.0, 0.0, 10.0], Some(0)),
    ([-6.0, 5.0, 0.0, 4.25], None),
    ([-6.0, 5.0, 0.0, 4.75], Some(5)),
    ([6.0, 5.0, 0.0, 4.0], None),
    ([6.0, 5.0, 0.0, 4.5], Some(1)),
    ([9.7, 5.0, 0.7, 10.0], None), // Inside the sphere AABB, outside the sphere.
];

fn material(id: usize) -> [[f32; 4]; 3] {
    let v = (id + 1) as f32 / 16.0;
    [
        [v, 0.25, 0.5, v],
        [v * 0.5, 0.125, 0.25, v],
        [v, 1.0 + v, 0.0, 0.0],
    ]
}

fn mixed_arena(options: ProxyBvhOptions) -> Vec<f32> {
    let mut snapshot = snap_with(
        Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let prototype = snapshot.instances[0].clone();
    // Boxes precede all forward spheres; the two classes occupy disjoint
    // spatial leaves. The explicit MeshId::SPHERE still belongs at ID 0.
    snapshot.instances = (SPHERES..CENTERS.len())
        .chain(1..SPHERES)
        .chain([0])
        .map(|id| {
            let mut instance = prototype.clone();
            instance.model = Mat4::from_translation(Vec3::from_array(CENTERS[id]));
            instance.prev_model = instance.model;
            instance.object_id = (id + 1) as _;
            instance.material.forward = (1..SPHERES).contains(&id);
            if id == 0 {
                instance.mesh = MeshId::SPHERE;
            }
            let [albedo_metal, emit_trans, ext] = material(id);
            instance.material.albedo = Vec3::from_slice(&albedo_metal[..3]);
            instance.material.metalness = albedo_metal[3];
            instance.material.emissive_intensity = 0.5;
            instance.material.transmission = emit_trans[3];
            instance.material.roughness = ext[0];
            instance.material.ior = ext[1];
            instance
        })
        .collect::<Vec<_>>()
        .into();
    super::super::build_gi_scene_with_options(&snapshot, options).0
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Hit {
    id: usize,
    distance: f32,
    normal: [f32; 3],
}

// Analytic oracle for the fixture's vertical rays, independent of the packed
// bounds, inverse matrices and leaf IDs. Forward cube proxies are spheres
// with radius sqrt(3)/2; the other cubes are unit OBBs with no rotation.
fn intersect(ray: [f32; 4], id: usize) -> Option<Hit> {
    let [x, y, z] = CENTERS[id];
    let dx = ray[0] - x;
    let dz = ray[2] - z;
    let (top, normal) = if id < SPHERES {
        let radius = if id == 0 { 1.0 } else { 0.75f32.sqrt() };
        let h2 = radius * radius - dx * dx - dz * dz;
        if h2 < 0.0 {
            return None;
        }
        let h = h2.sqrt();
        (y + h, [dx / radius, h / radius, dz / radius])
    } else if dx.abs() <= 0.5 && dz.abs() <= 0.5 {
        (y + 0.5, [0.0, 1.0, 0.0])
    } else {
        return None;
    };
    let distance = ray[1] - top;
    (distance > 0.01 && distance <= ray[3]).then_some(Hit {
        id,
        distance,
        normal,
    })
}

fn closest(ray: [f32; 4], ids: impl IntoIterator<Item = usize>) -> Option<Hit> {
    ids.into_iter()
        .filter_map(|id| intersect(ray, id))
        .min_by(|a, b| a.distance.total_cmp(&b.distance))
}

fn slot(arena: &[f32], index: usize) -> [f32; 4] {
    arena[index * 4..index * 4 + 4].try_into().unwrap()
}

fn candidates(arena: &[f32], ray: [f32; 4]) -> Vec<usize> {
    let base = 1 + arena[0] as usize + 4 * arena[1] as usize;
    let [x, y, z, limit] = ray;
    let mut ids = Vec::new();
    let mut stack = vec![0];
    while let Some(node) = stack.pop() {
        let start = base + 2 * node;
        let lo = slot(arena, start);
        let hi = slot(arena, start + 1);
        if !(lo[0] <= x
            && x <= hi[0]
            && lo[2] <= z
            && z <= hi[2]
            && y - lo[1] >= 0.0
            && y - hi[1] <= limit)
        {
            continue;
        }
        if lo[3] < 0.0 {
            ids.extend(
                slot(arena, start + 2)[..hi[3] as usize]
                    .iter()
                    .map(|&id| id as usize),
            );
        } else {
            stack.push(hi[3] as usize);
            stack.push(lo[3] as usize);
        }
    }
    ids
}

#[test]
fn mixed_proxy_leaf_ids_match_brute_force() {
    let arena = mixed_arena(ProxyBvhOptions::default());
    assert_eq!((arena[0] as usize, arena[1] as usize), (SPHERES, 4));
    let materials = arena[3] as usize;
    for (ray, expected_id) in RAYS {
        let all = closest(ray, 0..CENTERS.len());
        assert_eq!(all.map(|hit| hit.id), expected_id, "fixture ray {ray:?}");
        let leaf_ids = candidates(&arena, ray);
        let culled = closest(ray, leaf_ids.iter().copied());
        assert_eq!(culled, all, "ray {ray:?}, leaf IDs {leaf_ids:?}");
        let blocks = |id| intersect(ray, id).is_some_and(|hit| hit.distance < ray[3]);
        assert_eq!(
            leaf_ids.iter().copied().any(blocks),
            (0..CENTERS.len()).any(blocks),
            "shadow segment {ray:?}"
        );
        if let Some(hit) = culled {
            let first = materials + hit.id * 3;
            let packed: [[f32; 4]; 3] = std::array::from_fn(|i| slot(&arena, first + i));
            assert_eq!(
                packed,
                material(hit.id),
                "packed material for ID {}",
                hit.id
            );
        }
    }
}

const GPU_QUERY: &str = r#"
#import "proxy_shading.wgsl"

struct Probe {
    normal_t: vec4f,
    status: vec4f,
    albedo_metal: vec4f,
    emit_trans: vec4f,
    extension: vec4f,
    audit: vec4f,
}
struct ProbeRay { origin_limit: vec4f, direction: vec4f }
@group(1) @binding(10) var<storage, read> rays: array<ProbeRay>;
@group(1) @binding(11) var<storage, read_write> probes: array<Probe>;

@compute @workgroup_size(1)
fn check_proxies(@builtin(global_invocation_id) index: vec3u) {
    let ray = rays[index.x].origin_limit;
    let rd = rays[index.x].direction.xyz;
    let hit = hit_proxies_bounded(ray.xyz, rd, ray.w);
    var result: Probe;
    result.normal_t = vec4f(hit.n, hit.t);
    let blocked = proxy_visible(ray.xyz, rd, ray.w);
    result.status = vec4f(f32(hit.id), select(0.0, 1.0, blocked), 0.0, 0.0);
    result.audit = vec4f(pt_audit_proxy);
    if hit.t > 0.0 {
        let material = proxy_material(hit.id);
        result.albedo_metal = material.albedo_metal;
        result.emit_trans = material.emissive;
        result.extension = material.ext;
    }
    probes[index.x] = result;
}
"#;

#[test]
#[ignore = "requires a hardware GPU"]
fn mixed_proxy_shader_matches_brute_force() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .expect("hardware GPU adapter");
    let info = adapter.get_info();
    assert!(matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();

    let vertical = RAYS.map(|(ray, _)| [ray[0], ray[1], ray[2], ray[3], 0.0, -1.0, 0.0, 0.0]);
    let tied = [3.499, 3.5, 4.0].map(|max| [4.0, 0.0, 0.0, max, -1.0, 0.0, 0.0, 0.0]);
    let mut baseline = [None, None];
    let mut variants = 0;
    for options in [
        ProxyBvhOptions::default(),
        ProxyBvhOptions {
            near_first: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            sah: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            near_first: true,
            sah: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            threaded: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            threaded: true,
            sah: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            vector_box: true,
            ..Default::default()
        },
        ProxyBvhOptions {
            threaded: true,
            vector_box: true,
            ..Default::default()
        },
    ] {
        variants += 1;
        let actual = gpu_queries(&device, &queue, mixed_arena(options), &vertical, options);
        let tie_result = gpu_queries(&device, &queue, tie_arena(options), &tied, options);
        if !options.near_first {
            let i = usize::from(options.sah);
            if options.threaded || options.vector_box {
                let (expected, expected_ties) = baseline[i].as_ref().unwrap();
                // In addition to hit ID / distance / material / blocker,
                // all four node/primitive work counters must be unchanged.
                assert_eq!(&actual, expected, "{options:?}: mixed exact output/work");
                assert_eq!(
                    &tie_result, expected_ties,
                    "{options:?}: ties exact output/work"
                );
            } else {
                baseline[i] = Some((actual.clone(), tie_result.clone()));
            }
        }
        for (row, (ray, expected_id)) in actual.into_iter().zip(RAYS) {
            let all = closest(ray, 0..CENTERS.len());
            assert_eq!(all.map(|hit| hit.id), expected_id, "fixture ray {ray:?}");
            check_result(row, all, all.is_some(), options, ray);
        }

        // Two touching front planes at x=0.5 in opposite median leaves.
        // Negative-X sign order sees the box first, but the original median
        // winner is the built-in sphere. The tNear == best_t leaf remains legal.
        let actual = tie_result;
        let nearest = Hit {
            id: 0,
            distance: 3.5,
            normal: [1.0, 0.0, 0.0],
        };
        check_result(actual[0], None, false, options, [4.0, 0.0, 0.0, 3.499]);
        check_result(
            actual[1],
            Some(nearest),
            false,
            options,
            [4.0, 0.0, 0.0, 3.5],
        );
        check_result(
            actual[2],
            Some(nearest),
            true,
            options,
            [4.0, 0.0, 0.0, 4.0],
        );
    }
    println!(
        "{} {:?}: {} mixed/tie/range queries matched in each of {variants} modes",
        info.name,
        info.backend,
        RAYS.len() + tied.len()
    );
}

fn check_result(
    actual: [f32; 24],
    expected: Option<Hit>,
    blocked: bool,
    options: ProxyBvhOptions,
    ray: [f32; 4],
) {
    assert_eq!(
        actual[5],
        if blocked { 1.0 } else { 0.0 },
        "{options:?}: blocker for {ray:?}"
    );
    if let Some(hit) = expected {
        assert_eq!(
            actual[4], hit.id as f32,
            "{options:?}: nearest ID for {ray:?}"
        );
        assert!(
            (actual[3] - hit.distance).abs() < 1e-4,
            "{options:?}: {actual:?} != {hit:?}"
        );
        for (a, b) in actual[..3].iter().zip(hit.normal) {
            assert!((*a - b).abs() < 1e-4, "{options:?}: {actual:?} != {hit:?}");
        }
        assert_eq!(
            &actual[8..20],
            material(hit.id).as_flattened(),
            "material for {ray:?}"
        );
    } else {
        assert_eq!(actual[3], -1.0, "{options:?}: bounded miss {ray:?}");
    }
}

fn tie_arena(options: ProxyBvhOptions) -> Vec<f32> {
    let mut snapshot = snap_with(
        Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::IDENTITY,
    );
    let prototype = snapshot.instances[0].clone();
    snapshot.instances = [
        (-0.5, 0.0),
        (-13.0, 3.0),
        (-12.0, 3.0),
        (-11.0, 3.0),
        (0.0, 0.0),
        (11.0, 3.0),
        (12.0, 3.0),
        (13.0, 3.0),
    ]
    .into_iter()
    .enumerate()
    .map(|(id, (x, y))| {
        let mut instance = prototype.clone();
        instance.object_id = (id + 1) as _;
        instance.model = Mat4::from_translation(Vec3::new(x, y, 0.0));
        instance.prev_model = instance.model;
        if id == 0 {
            instance.mesh = MeshId::SPHERE;
        }
        let [albedo_metal, emit_trans, ext] = material(id);
        instance.material.albedo = Vec3::from_slice(&albedo_metal[..3]);
        instance.material.metalness = albedo_metal[3];
        instance.material.emissive_intensity = 0.5;
        instance.material.transmission = emit_trans[3];
        instance.material.roughness = ext[0];
        instance.material.ior = ext[1];
        instance
    })
    .collect::<Vec<_>>()
    .into();
    let (arena, stats, _) = super::super::build_gi_scene_with_options(&snapshot, options);
    assert!(stats.leaves >= 2 && stats.max_depth <= 30);
    arena
}

fn gpu_queries(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    arena: Vec<f32>,
    query_rays: &[[f32; 8]],
    options: ProxyBvhOptions,
) -> Vec<[f32; 24]> {
    let storage = |label, values: Vec<f32>| {
        let bytes: Vec<_> = values.into_iter().flat_map(f32::to_ne_bytes).collect();
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: &bytes,
            usage: BufferUsages::STORAGE,
        })
    };
    let proxies = storage("packed mixed proxies", arena);
    let rays = storage(
        "mixed proxy rays",
        query_rays.iter().flatten().copied().collect(),
    );
    let source = crate::resources::try_resolve_imports(GPU_QUERY)
        .unwrap()
        .replace(
            "const PROXY_NEAR_FIRST: bool = true;",
            "const PROXY_NEAR_FIRST: bool = false;",
        )
        .replace(
            "const PROXY_MEDIAN_RANKS: bool = true;",
            "const PROXY_MEDIAN_RANKS: bool = false;",
        )
        .replace(
            "const PROXY_THREADED: bool = true;",
            "const PROXY_THREADED: bool = false;",
        )
        .replace(
            "const PROXY_VECTOR_BOX: bool = true;",
            "const PROXY_VECTOR_BOX: bool = false;",
        );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("production mixed proxy queries"),
        source: wgpu::ShaderSource::Wgsl(options.specialize(&source).into_owned().into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("mixed proxy conformance"),
        layout: None,
        module: &module,
        entry_point: Some("check_proxies"),
        compilation_options: wgpu::PipelineCompilationOptions {
            constants: &[("PT_AUDIT_PAGE", 3.0)],
            ..Default::default()
        },
        cache: None,
    });
    let stride = 6 * 16;
    let size = (stride * query_rays.len()) as u64;
    let buffer = |label, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(
        "proxy query results",
        BufferUsages::STORAGE | BufferUsages::COPY_SRC,
    );
    let readback = buffer(
        "proxy query readback",
        BufferUsages::COPY_DST | BufferUsages::MAP_READ,
    );
    let empty = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 9,
                resource: proxies.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: rays.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &empty, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.dispatch_workgroups(query_rays.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = readback.slice(..).get_mapped_range().unwrap();
    let results = mapped
        .chunks_exact(stride)
        .map(|row| {
            std::array::from_fn(|i| f32::from_ne_bytes(row[i * 4..i * 4 + 4].try_into().unwrap()))
        })
        .collect();
    drop(mapped);
    readback.unmap();
    results
}
