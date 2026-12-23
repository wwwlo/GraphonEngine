//! One draw call, one object ID, one material, two crossing sheets.
//! Reversing the index-stream's triangle order cannot be repaired by sorting objects.
use super::*;
use crate::{
    mesh::{CpuMesh, with_color},
    snapshot::TransparencyMode,
};
const UV_MATERIAL: &str = r#"
version: 2
kind: glass
name: crossing sheets UV
nodes:
- { id: 1, pos: [0,0], kind: uv }
- { id: 2, pos: [120,0], kind: split-vec2 }
- { id: 3, pos: [250,0], kind: combine-vec3 }
- { id: 4, pos: [250,80], kind: constant-scalar, value: 0.65 }
- { id: 5, pos: [400,0], kind: glass-output }
edges:
- { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }
- { from_node: 2, from_port: 0, to_node: 3, to_port: 0 }
- { from_node: 2, from_port: 1, to_node: 3, to_port: 1 }
- { from_node: 3, from_port: 0, to_node: 5, to_port: 0 }
- { from_node: 4, from_port: 0, to_node: 5, to_port: 1 }
render_state: { blend: alpha, cull: off }
"#;

fn crossing_mesh() -> CpuMesh {
    let mut mesh = CpuMesh {
        vertices: Vec::new(),
        indices: Vec::new(),
    };
    for (slope, u, v) in [(0.55f32, 0.94, 0.04), (-0.55f32, 0.05, 0.96)] {
        let start = mesh.vertices.len() as u32;
        let n = Vec3::new(-slope, 0., 1.).normalize();
        for (x, y) in [(-2., -1.6), (2., -1.6), (2., 1.6), (-2., 1.6)] {
            mesh.vertices.push(with_color(
                [x, y, slope * x, n.x, n.y, n.z, u, v, 1., 0., 0.],
                [1.; 4],
            ));
        }
        mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|i| start + i));
    }
    mesh
}

#[derive(Debug)]
struct Probes {
    full: [Vec<u8>; 3],
    rg: [[f32; 2]; 2],
    z: [u32; 2],
    a: [u8; 2],
}

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn reversing_triangle_stream_in_a_single_draw_keeps_depth_order_and_blending() {
    let i = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(i.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::PRIMITIVE_INDEX,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let sz = (128, 80);
    let mut r = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb, sz, 1.);
    let mut meshes = MeshLibrary::procedural();
    let mut folded = crossing_mesh();
    let id = meshes.push("two sheets, one section".to_owned(), folded.clone());
    let mut s = snap_with(
        std::sync::Arc::new(meshes),
        MeshId::CUBE,
        Mat4::from_scale_rotation_translation(
            Vec3::new(24., 18., 0.1),
            glam::Quat::IDENTITY,
            Vec3::new(0., 0., -8.),
        ),
    );
    let proj = glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.6, 0.1, 100.);
    s.camera.proj = proj;
    s.camera.view_proj = proj;
    s.camera.inv_view_proj = proj.inverse();
    s.taa_enabled = false;
    s.ssao.enabled = false;
    s.ssr_enabled = false;
    s.shadows_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.glass_enabled = true;
    s.post.auto_exposure = 0.;
    let mut opaque = s.instances[0].clone();
    opaque.object_id = 7;
    opaque.material.albedo = Vec3::splat(0.06);
    let mut layers = opaque.clone();
    layers.object_id = 12;
    layers.mesh = id;
    layers.material.shader = 123;
    layers.transparent = true;
    layers.model = Mat4::from_translation(Vec3::new(0., 0., -3.));
    layers.prev_model = layers.model;
    s.instances = vec![opaque, layers].into();
    s.surface_graphs = vec![graph(123, UV_MATERIAL)];
    let probe = |r: &mut Renderer, s: &mut RenderSnapshot, mode| {
        s.transparency_mode = mode;
        picture(&d, &q, r, s, V::Final, sz);
        assert_eq!(
            r.resources.glass_graph_draws().len(),
            1,
            "fixture accidentally split the geometry into multiple draws"
        );
        let (h, hf, hs) = r.readback_source("fogged").unwrap();
        assert_eq!(hf, TextureFormat::Rgba16Float);
        let hdr = gpu_read(&d, &q, &h, hf, hs);
        let (z, zf, zs) = r.readback_source("depth transparent").unwrap();
        assert_eq!(zf, TextureFormat::Depth32Float);
        let depth = gpu_read(&d, &q, &z, zf, zs);
        let coverage = picture(&d, &q, r, s, V::TransparentCoverage, sz);
        let p = [45usize, 83].map(|x| (sz.1 / 2 * sz.0) as usize + x);
        if mode == TransparencyMode::Hybrid {
            assert!(r.resources.hybrid.active, "{:?}", r.resources.hybrid.reason);
            let counters = r
                .resources
                .hybrid
                .buffer
                .as_ref()
                .unwrap()
                .last_stats()
                .unwrap();
            assert_eq!(counters.max_count, 2);
            assert!(!counters.overflow);
        }
        Probes {
            rg: p.map(|i| [half(&hdr[i * 8..]), half(&hdr[i * 8 + 2..])]),
            z: p.map(|i| u32::from_le_bytes(depth[i * 4..i * 4 + 4].try_into().unwrap())),
            a: p.map(|i| coverage[4 * i]),
            full: [hdr, depth, coverage],
        }
    };
    let sorted_a = probe(&mut r, &mut s, TransparencyMode::Sorted);
    let hybrid_a = probe(&mut r, &mut s, TransparencyMode::Hybrid);
    assert!(
        r.resources.hybrid.direct_geometry,
        "small static geometry should clip the disabled GPU banks in vertex"
    );
    folded.indices = folded
        .indices
        .chunks_exact(3)
        .rev()
        .flat_map(|t| t.iter().copied())
        .collect();
    // Update the same asset handle / same scene object, not just a second instance.
    assert!(std::sync::Arc::make_mut(&mut s.meshes).replace(id, folded.clone(), None));
    let sorted_b = probe(&mut r, &mut s, TransparencyMode::Sorted);
    let hybrid_b = probe(&mut r, &mut s, TransparencyMode::Hybrid);
    assert_eq!(
        hybrid_a.full, hybrid_b.full,
        "any wrong pixel under index stream reorder"
    );
    // Make the same uploaded object substantially heavier without changing any surface.
    // Degenerate triangles fetch real data if a direct draw is submitted, so the static
    // cost cap must keep true indexed-indirect suppression for this scene.
    folded.indices.extend(std::iter::repeat_n(0u32, 3 * 40_000));
    assert!(std::sync::Arc::make_mut(&mut s.meshes).replace(id, folded, None));
    let heavy = probe(&mut r, &mut s, TransparencyMode::Hybrid);
    assert!(
        !r.resources.hybrid.direct_geometry,
        "expensive mesh was submitted on inactive banks"
    );
    assert_eq!(
        heavy.full, hybrid_b.full,
        "bounded direct route must agree with the true-indirect route across all pixels"
    );
    let redder = |p: &Probes| p.rg.map(|[red, green]| red > green);
    assert_eq!(
        redder(&sorted_a),
        [false, false],
        "old draw order should put the green triangles last"
    );
    assert_eq!(
        redder(&sorted_b),
        [true, true],
        "reversing triangles should reverse Sorted"
    );
    assert_eq!(
        redder(&hybrid_a),
        [false, true],
        "green sheet is in front on the left, red on the right"
    );
    assert_eq!(
        hybrid_a.rg, hybrid_b.rg,
        "HDR changed under primitive reordering"
    );
    let alpha = ((1. - (1. - 0.65f32).powi(2)) * 255.).round() as u8;
    for result in [&sorted_a, &sorted_b, &hybrid_a, &hybrid_b] {
        assert!(
            result.a.iter().all(|&a| a.abs_diff(alpha) <= 2),
            "coverage {result:?}"
        );
        assert_eq!(result.z, hybrid_a.z, "nearest transparent depth changed");
        assert!(
            result
                .z
                .iter()
                .all(|&v| (0.0..1.0).contains(&f32::from_bits(v)))
        );
    }
    println!(
        "{} single mesh / 4 triangles: Sorted RG {:?} -> {:?}; Hybrid {:?} -> {:?}; depth {:?}, coverage {:?}",
        adapter.get_info().name,
        sorted_a.rg,
        sorted_b.rg,
        hybrid_a.rg,
        hybrid_b.rg,
        hybrid_a.z.map(f32::from_bits),
        hybrid_a.a
    );
}
