use super::*;
use crate::snapshot::TransparencyMode;

// This is an ordinary, node-only Graphon glass material. ScreenProbe computes a
// refracted ray and samples the actual scene-color texture at the hit UV.
const LENS: &str = r#"
version: 2
kind: glass
name: tilted refraction probe
nodes:
- { id: 1, pos: [0,0], kind: constant-color, value: [0.75, 0.0, 0.6614378] }
- { id: 2, pos: [0,80], kind: constant-scalar, value: 1.8 }
- { id: 3, pos: [200,0], kind: screen-probe, mode: refract }
- { id: 4, pos: [400,0], kind: glass-output }
edges:
- { from_node: 1, from_port: 0, to_node: 3, to_port: 0 }
- { from_node: 2, from_port: 0, to_node: 3, to_port: 1 }
- { from_node: 3, from_port: 0, to_node: 4, to_port: 0 }
render_state: { blend: replace, cull: back }
"#;

fn red_marker(row: &[[f32; 3]]) -> Vec<usize> {
    row.iter()
        .enumerate()
        .filter(|(_, c)| c[0] > 0.6 && c[0] > 2. * c[2])
        .map(|(x, _)| x)
        .collect()
}

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn refracted_probe_moves_a_transparent_stripe_present_only_in_the_previous_layer() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let sz = (192, 128);
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::PRIMITIVE_INDEX,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mut r = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb, sz, 1.);
    let place = |x, z, width, height| {
        Mat4::from_scale_rotation_translation(
            Vec3::new(width, height, 0.04),
            glam::Quat::IDENTITY,
            Vec3::new(x, 0., z),
        )
    };
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        place(0., -9., 30., 30.),
    );
    let proj = glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.5, 0.1, 100.);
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
    let paint = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_red.gsg")
        .replace("blend: alpha", "blend: replace\n  cull: back");
    let blue_paint = paint.replace("[0.97, 0.15, 0.2]", "[0.04, 0.09, 0.90]");
    s.surface_graphs = vec![graph(91, &paint), graph(92, &blue_paint), graph(93, LENS)];
    let mut opaque = s.instances[0].clone();
    opaque.object_id = 1;
    opaque.material.albedo = Vec3::splat(0.06);
    let layer = |id, shader, z, width, height| {
        let mut o = opaque.clone();
        o.transparent = true;
        o.object_id = id;
        o.material.shader = shader;
        o.model = place(0., z, width, height);
        o.prev_model = o.model;
        o
    };
    let blue = layer(11, 92, -5., 26., 22.);
    let stripe = layer(12, 91, -4., 0.38, 12.);
    let lens = layer(13, 93, -2., 16., 12.);
    let output = std::env::var_os("GRAPHON_HYBRID_TEST_OUTPUT").map(std::path::PathBuf::from);
    let row = |r: &mut Renderer, s: &mut RenderSnapshot, frame: &str| {
        let presented = picture(&d, &q, r, s, V::Final, sz);
        if let Some(dir) = &output {
            std::fs::create_dir_all(dir).unwrap();
            let mut ppm = format!("P6\n{} {}\n255\n", sz.0, sz.1).into_bytes();
            for p in presented.chunks_exact(4) {
                ppm.extend_from_slice(&p[..3]);
            }
            std::fs::write(dir.join(format!("transport-{frame}.ppm")), ppm).unwrap();
        }
        let (t, format, size) = r.readback_source("fogged").unwrap();
        assert_eq!(format, TextureFormat::Rgba16Float);
        let bytes = gpu_read(&d, &q, &t, format, size);
        (0..sz.0)
            .map(|x| {
                let p = ((sz.1 / 2 * sz.0 + x) * 8) as usize;
                std::array::from_fn(|c| half(&bytes[p + c * 2..]))
            })
            .collect::<Vec<[f32; 3]>>()
    };
    s.transparency_mode = TransparencyMode::Sorted;
    s.instances = vec![opaque.clone(), blue.clone(), stripe.clone()].into();
    let naked = red_marker(&row(&mut r, &mut s, "bare"));
    s.instances = vec![opaque.clone(), lens.clone()].into();
    let no_rear = row(&mut r, &mut s, "lens-no-rear");
    s.instances = vec![opaque.clone(), blue.clone(), stripe.clone(), lens.clone()].into();
    let sorted = row(&mut r, &mut s, "sorted");
    let moved = red_marker(&sorted);
    assert!(
        naked.len() >= 4 && moved.len() >= 4,
        "must have two actual stripe samples: {naked:?} vs {moved:?}"
    );
    let center = |v: &[usize]| v.iter().sum::<usize>() as f32 / v.len() as f32;
    assert!(
        (center(&naked) - center(&moved)).abs() > 6.,
        "ray must leave its own pixel: {naked:?} -> {moved:?}"
    );
    let shifted = moved[moved.len() / 2];
    assert!(
        !naked.contains(&shifted) && !red_marker(&no_rear).contains(&shifted),
        "refracted red must come from another pixel of *transparent* geometry"
    );
    s.transparency_mode = TransparencyMode::Hybrid;
    let hybrid = row(&mut r, &mut s, "hybrid");
    assert!(r.resources.hybrid.active, "{:?}", r.resources.hybrid.reason);
    let stats = r
        .resources
        .hybrid
        .buffer
        .as_ref()
        .unwrap()
        .last_stats()
        .expect("GPU decision read back");
    assert!(
        !stats.overflow && stats.max_count >= 2 && stats.max_count <= 4,
        "{stats:?}"
    );
    let max_rgb = |a: &[[f32; 3]], b: &[[f32; 3]]| {
        a.iter()
            .zip(b)
            .flat_map(|(a, b)| a.iter().zip(b).map(|(a, b)| (a - b).abs()))
            .fold(0.0, f32::max)
    };
    assert!(
        red_marker(&hybrid).contains(&shifted),
        "Hybrid did not transport the rear stripe"
    );
    let error = max_rgb(&hybrid, &sorted);
    assert!(
        error < 0.003,
        "Hybrid differs from an independent well-ordered Sorted scene: {error}"
    );
    s.instances = vec![lens, stripe, blue, opaque].into();
    assert!(
        max_rgb(&row(&mut r, &mut s, "hybrid-reversed"), &hybrid) < 0.003,
        "reordering geometry altered refraction"
    );
    println!(
        "{}: stripe x {:.2} -> {:.2}, offset {:.2}px, witness x={} rearless={:?} hybrid={:?}, max Sorted RGB error={error:.6}; {stats:?}",
        adapter.get_info().name,
        center(&naked),
        center(&moved),
        center(&moved) - center(&naked),
        shifted,
        no_rear[shifted],
        hybrid[shifted]
    );
}
