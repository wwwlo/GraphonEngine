//! Regression fixture for runtime RT scene lifetime and backend switches.
use super::{read_half, DebugView, Device, Queue, Renderer, SIZE};
use glam::{Mat4, Vec3};
use graphon_render::snapshot::RenderSnapshot;

pub(super) fn fixture(
    device: &Device,
    queue: &Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    mut snapshot: RenderSnapshot,
    native: bool,
) {
    println!("RT scene lifecycle: starting");
    let previous = std::env::var_os("GRAPHON_TRIANGLE_GI");
    std::env::set_var("GRAPHON_TRIANGLE_GI", "1");
    snapshot.debug_view = DebugView::GiProxy;
    snapshot.directional_gi_enabled = false;
    snapshot.gi_accum_enabled = false;
    snapshot.taa_enabled = false;
    snapshot.ssr_enabled = false;
    snapshot.indirect_enabled = false;
    snapshot.occlusion.enabled = false;
    let original = snapshot.instances.clone();
    assert!(
        original.len() >= 2,
        "lifecycle needs two independent meshes"
    );
    let render = |renderer: &mut Renderer, snap: &RenderSnapshot| {
        // The live editor submits all preparation and scene buffers together.
        queue.submit(renderer.render_batched(device, queue, snap, view, SIZE, false));
        let (tex, _, _) = renderer
            .readback_source("gi irradiance")
            .expect("RT debug target");
        let pixels = read_half(device, queue, &tex);
        assert!(pixels.iter().flatten().all(|v| v.is_finite()));
        let count = renderer.prep_breakdown().ray_scene.instances;
        let expected = if native { count as usize } else { 0 };
        assert_eq!(renderer.native_ray_scene_instances(), expected);
        pixels
    };
    let initial = render(renderer, &snapshot);
    let baseline = renderer.prep_breakdown().ray_scene;
    assert!(baseline.instances >= 2 && baseline.blas_count >= 2);

    // Repeated unchanged frames must not upload/rebuild the same geometry.
    render(renderer, &snapshot);
    let cached = renderer.prep_breakdown();
    assert_eq!(cached.rt_geometry_upload_bytes, 0);
    assert_eq!(cached.rt_build_jobs, 0);
    assert_eq!(cached.rt_refit_jobs, 0);

    // Transform change must update actual ray hits without changing BLAS count.
    snapshot.instances[1].model =
        Mat4::from_translation(Vec3::X * 2.0) * snapshot.instances[1].model;
    let moved = render(renderer, &snapshot);
    assert_ne!(
        initial, moved,
        "ray hits did not change after object motion"
    );
    assert_eq!(
        renderer.prep_breakdown().ray_scene.blas_count,
        baseline.blas_count
    );

    // Clear and restore the scene twice, including native fallback teardown.
    for _ in 0..2 {
        snapshot.instances.clear();
        render(renderer, &snapshot);
        assert_eq!(renderer.prep_breakdown().ray_scene.instances, 0);
        assert_eq!(renderer.native_ray_scene_instances(), 0);
        snapshot.instances = original.clone();
        let restored = render(renderer, &snapshot);
        assert_eq!(
            renderer.prep_breakdown().ray_scene.instances,
            baseline.instances
        );
        assert_eq!(
            renderer.prep_breakdown().ray_scene.arena_bytes,
            baseline.arena_bytes
        );
        assert_eq!(restored, initial, "restored ray debug image differs");
    }

    std::env::set_var("GRAPHON_TRIANGLE_GI", "0");
    render(renderer, &snapshot);
    assert_eq!(renderer.prep_breakdown().ray_scene.instances, 0);
    assert_eq!(renderer.native_ray_scene_instances(), 0);
    std::env::set_var("GRAPHON_TRIANGLE_GI", "1");
    let restored = render(renderer, &snapshot);
    assert_eq!(restored, initial, "backend switch left stale geometry");
    assert_eq!(
        renderer.prep_breakdown().ray_scene.instances,
        baseline.instances
    );

    // Exercise RT tessellation with a constant displacement (height bias).
    // Both positive and negative bias must refresh GPU vertex transfer even
    // when the effective tessellation topology/absolute bounds are unchanged.
    if std::env::var_os("GRAPHON_RT_TESS").is_some_and(|v| v == "1") {
        snapshot.instances.truncate(1);
        // Raster tessellation supports built-in PBR, not custom Shader Graphs.
        snapshot.instances[0].material.shader = 0;
        snapshot.instances[0].lod_override = Some(0);
        snapshot.instances[0].material.tess = None;
        render(renderer, &snapshot);
        let flat = renderer.prep_breakdown().ray_scene.triangles;
        assert!(flat > 0);
        snapshot.instances[0].material.tess = Some(graphon_render::tess::TessSettings {
            factor: 3,
            height_scale: 0.0,
            height_bias: 0.5,
            ..Default::default()
        });
        let lifted = render(renderer, &snapshot);
        assert_eq!(renderer.prep_breakdown().ray_scene.triangles, flat * 9);
        snapshot.instances[0]
            .material
            .tess
            .as_mut()
            .unwrap()
            .height_bias = -0.5;
        let lowered = render(renderer, &snapshot);
        assert_eq!(renderer.prep_breakdown().ray_scene.triangles, flat * 9);
        assert_ne!(
            lifted, lowered,
            "RT displacement did not refresh posed vertices"
        );
        println!("RT tessellation topology and signed displacement refresh: PASS");
    }
    match previous {
        Some(value) => std::env::set_var("GRAPHON_TRIANGLE_GI", value),
        None => std::env::remove_var("GRAPHON_TRIANGLE_GI"),
    }
    println!("RT scene lifecycle: PASS (static cache, transform, removal/re-add, backend switch)");
}
