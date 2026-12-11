//! Smoke test for the hand-authored tinyNeDO cloth demonstration scene.
//! This test validates authoring only; Play/GPU fracture acceptance is separate.

use std::{fs, path::Path};

use graphon_app::{
    asset_ids::AssetRegistry,
    deformable_assets::DeformablePlayState,
    scene::SceneData,
};

#[test]
fn tinynedo_cloth_scene_loads_and_instantiates_three_distinct_simulators() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("project asset root");
    let source = fs::read_to_string("assets/scenes/tinynedo_cloth_test.ges")
        .expect("tinyNeDO cloth scene must be checked in");
    let registry = AssetRegistry::empty();
    let scene = SceneData::from_ges_str(&source, &registry)
        .expect("scene YAML must parse with GraphonEngine's actual .ges loader");

    assert_eq!(scene.deformables.len(), 3);
    assert!(scene.objects.iter().any(|o| o.id == 10));
    assert!(scene.objects.iter().any(|o| o.id == 20));
    assert!(scene.objects.iter().any(|o| o.id == 201));
    assert!(scene.objects.iter().any(|o| o.id == 30));
    for pin_id in [101, 102, 301, 302] {
        assert!(scene.groups.iter().any(|g| g.id == pin_id));
    }

    let hanging = scene.deformables.get(&10).expect("hanging cloth");
    let falling = scene.deformables.get(&20).expect("falling cloth");
    assert!(hanging.cloth.is_some());
    assert!(falling.cloth.is_some());
    let tearing = scene.deformables.get(&30).expect("fracture test cloth");
    let settings = tearing.tearing.expect("real tear enabled in scene");
    assert_eq!(settings.mode, graphon_deform::damage::TearingMode::DynamicVertexSplit);
    assert!(settings.enable_tearing);
    assert!(!settings.enable_plasticity);
    assert!(settings.tear_threshold < 1.1);
    assert_eq!(tearing.attachments.len(), 2);
    assert_eq!((tearing.attachments[0].vertex, tearing.attachments[1].vertex), (0, 8));
    assert_eq!((tearing.attachments[0].target_entity, tearing.attachments[1].target_entity), (301, 302));
    assert_eq!(tearing.wind_volumes.len(), 1);
    assert_eq!(hanging.attachments.len(), 2);
    assert_eq!(hanging.attachments[0].vertex, 0);
    assert_eq!(hanging.attachments[1].vertex, 8);
    assert_eq!(hanging.attachments[0].target_entity, 101);
    assert_eq!(hanging.attachments[1].target_entity, 102);
    assert_eq!(hanging.wind_volumes.len(), 1);
    assert!(falling.attachments.is_empty());
    assert!(falling.wind_volumes.is_empty());

    for component in [&hanging, &falling, &tearing] {
        component.validate().expect("valid cloth authoring");
        let asset = component.asset.as_ref().expect("shared .gdf");
        assert!(root.join("assets").join(&asset.path).is_file());
    }

    let running = DeformablePlayState::instantiate(&scene.deformables, &registry)
        .expect("both cloth instances must instantiate from the preset asset");
    assert_eq!(running.instances.len(), 3);
    assert_ne!(running.handles.get(&10), running.handles.get(&20));
    assert_ne!(running.handles.get(&10), running.handles.get(&30));
    assert_ne!(running.handles.get(&20), running.handles.get(&30));
    assert_eq!(
        scene.deformables,
        SceneData::from_ges_str(&scene.to_ges_string(None).unwrap(), &registry)
            .unwrap()
            .deformables
    );
}

#[test]
#[ignore = "requires a physical GPU and tinyNeDO weight files"]
fn tinynedo_full_scene_solver_fracture_bounds_and_blas_gpu() {
    use graphon_app::{
        deformable_runtime::{collect_cloth_frames, ClothGpuRuntime},
        world::{GiMode, World},
    };
    use graphon_render::{raytracing::RayTracingBackend, Renderer};

    const WIDTH: u32 = 160;
    const HEIGHT: u32 = 120;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("project asset root");
    let source = fs::read_to_string("assets/scenes/tinynedo_cloth_test.ges").unwrap();
    let registry = AssetRegistry::scan(Path::new("assets"));
    let scene = SceneData::from_ges_str(&source, &registry).unwrap();
    let mut world = World::from_scene_in(&scene, &registry);
    world.gi_mode = GiMode::Webray;
    world.ray_backend = RayTracingBackend::SoftwareTriangles;
    world.shadows_enabled = true;
    world.start_play();

    let frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 3);
    assert!(frames.iter().any(|frame| frame.object_id == 30
        && frame.tearing.is_some()));

    let instance = wgpu::Instance::new(
        wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
    );
    let adapter = pollster::block_on(
        instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
    ).expect("physical GPU adapter");
    assert!(
        matches!(
            adapter.get_info().device_type,
            wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
        ),
        "fracture acceptance must run on a physical GPU",
    );
    let (device, queue) = pollster::block_on(
        adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("full scene cloth fracture acceptance"),
            required_features: adapter.features() & wgpu::Features::SHADER_F16,
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }),
    ).expect("GPU device");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("live cloth fracture scene render"),
        size: wgpu::Extent3d {
            width: WIDTH, height: HEIGHT, depth_or_array_layers: 1,
        },
        mip_level_count: 1, sample_count: 1,
        dimension: wgpu::TextureDimension::D2, format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let mut runtime = ClothGpuRuntime::default();
    let mut before = None;
    let mut after = None;

    // Real fixed-time GPU solver, not a synthetic DamageReadback or a
    // manually published pre-fractured mesh. Stop only when the Play runtime
    // actually duplicates vertices and publishes a new render lineage.
    for tick in 0..=180 {
        world.time_s = tick as f32 / 60.0;
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, 50.0, 0.1, 100.0);
        runtime.update_and_publish(
            &device, &queue, &mut renderer, &mut snapshot, &frames,
        ).expect("live GPU solver -> deformable publish");

        let state = runtime.live_topology(30).expect("fracture cloth topology");
        if tick == 0 {
            before = Some(state);
            // Render initial unsplit geometry with two-phase occlusion,
            // shadows and triangle BLAS enabled.
            queue.submit([renderer.render(
                &device, &queue, &snapshot, &target_view,
                (WIDTH, HEIGHT), false,
            )]);
        } else if let Some(initial) = before {
            if state.0 > initial.0 && state.1 > initial.1 && state.2 > initial.2 {
                after = Some((tick, state));
                // Custom WGSL runs after the cloth solver; its final stream
                // must also drive the shadow/occlusion/triangle RT passes.
                let mut graph = graphon_render::shader_graph::ShaderGraph::new_surface(
                    "live torn cloth displacement",
                );
                graph.set_vertex_module_source(Some(
                    "fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult { \
                     var out = graphon_vertex_identity(v); \
                     out.position.y += 0.125; return out; }",
                ));
                const SHADER_UID: u64 = 0x5445_4152_434c_4f54;
                for draw in &mut snapshot.instances {
                    if draw.object_id == 30 {
                        draw.material.shader = SHADER_UID;
                    }
                }
                snapshot.surface_graphs.push(graphon_render::snapshot::SgFrameGraph {
                    uid: SHADER_UID,
                    graph,
                    params_key: 0,
                    params_page: [0.0; graphon_render::shader_graph::SG_PARAMS_PAGE_FLOATS],
                    statics: Default::default(),
                    identity_hash: SHADER_UID,
                    code: None,
                });
                // Render after the solver-driven topology event through the
                // real raster/shadow/occlusion/triangle-RT scene paths.
                queue.submit([renderer.render(
                    &device, &queue, &snapshot, &target_view,
                    (WIDTH, HEIGHT), false,
                )]);
                break;
            }
        }
    }

    let (tick, fractured) = after.expect(
        "GPU solver never generated a render-visible DynamicVertexSplit by 180 ticks;          do not mark full scene fracture acceptance as passed",
    );
    let original = before.unwrap();
    assert!(fractured.0 > original.0, "topology generation must advance");
    assert!(fractured.1 > original.1, "solver must duplicate simulation vertices");
    assert!(fractured.2 > original.2, "render lineage must grow with split topology");
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    println!(
        "full scene GPU fracture: tick={tick}, solver vertices {}->{},          render vertices {}->{}, generation {}->{}",
        original.1, fractured.1, original.2, fractured.2, original.0, fractured.0,
    );
}

// Ignored by default because this measures a real GPU, not the software adapter.
// Run with --ignored --test-threads=1 to avoid concurrent WGPU adapter teardown.
#[test]
#[ignore = "physical GPU, warmup and 1280x720 frame timing"]
fn tinynedo_cloth_60fps_frame_budget_gpu() {
    use std::time::Instant;
    use graphon_app::{
        deformable_runtime::{collect_cloth_frames, ClothGpuRuntime},
        world::{GiMode, World},
    };
    use graphon_render::{raytracing::RayTracingBackend, Renderer};

    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 720;
    const WARMUP: usize = 12;
    const MEASURED: usize = 60;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("project asset root");
    let source = fs::read_to_string("assets/scenes/tinynedo_cloth_test.ges").unwrap();
    let registry = AssetRegistry::scan(Path::new("assets"));
    let scene = SceneData::from_ges_str(&source, &registry).unwrap();
    let mut world = World::from_scene_in(&scene, &registry);
    world.gi_mode = GiMode::Webray;
    world.ray_backend = RayTracingBackend::SoftwareTriangles;
    world.shadows_enabled = true;
    world.start_play();
    let frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 3);

    let instance = wgpu::Instance::new(
        wgpu::InstanceDescriptor::new_without_display_handle_from_env(),
    );
    let adapter = pollster::block_on(
        instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
    ).expect("physical GPU adapter");
    let gpu_info = adapter.get_info();
    assert!(
        matches!(
            gpu_info.device_type,
            wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
        ),
        "performance must not be sampled on a software adapter",
    );
    let (device, queue) = pollster::block_on(
        adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("cloth steady-state 60fps GPU benchmark"),
            required_features: adapter.features() & wgpu::Features::SHADER_F16,
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }),
    ).expect("GPU device");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("cloth 60fps benchmark color"),
        size: wgpu::Extent3d {
            width: WIDTH, height: HEIGHT, depth_or_array_layers: 1,
        },
        mip_level_count: 1, sample_count: 1,
        dimension: wgpu::TextureDimension::D2, format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let mut runtime = ClothGpuRuntime::default();
    let mut total_ms = Vec::with_capacity(MEASURED);
    let mut cloth_ms = Vec::with_capacity(MEASURED);
    let mut render_ms = Vec::with_capacity(MEASURED);
    let mut wait_ms = Vec::with_capacity(MEASURED);
    for tick in 0..WARMUP + MEASURED {
        world.time_s = tick as f32 / 60.0;
        let begin = Instant::now();
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, 50.0, 0.1, 100.0);
        let before_cloth = Instant::now();
        runtime.update_and_publish(
            &device, &queue, &mut renderer, &mut snapshot, &frames,
        ).expect("live cloth GPU update");
        let before_render = Instant::now();
        queue.submit([renderer.render(
            &device, &queue, &snapshot, &target_view,
            (WIDTH, HEIGHT), false,
        )]);
        let before_wait = Instant::now();
        device.poll(wgpu::PollType::wait_indefinitely())
            .expect("complete GPU frame before taking wall-time sample");
        if tick >= WARMUP {
            total_ms.push(begin.elapsed().as_secs_f64() * 1000.0);
            cloth_ms.push((before_render - before_cloth).as_secs_f64() * 1000.0);
            render_ms.push((before_wait - before_render).as_secs_f64() * 1000.0);
            wait_ms.push(before_wait.elapsed().as_secs_f64() * 1000.0);
        }
    }

    fn stats(times: &mut [f64]) -> (f64, f64, f64) {
        times.sort_by(f64::total_cmp);
        let median = times[times.len() / 2];
        let p95 = times[((times.len() * 95).div_ceil(100) - 1).min(times.len() - 1)];
        let average = times.iter().sum::<f64>() / times.len() as f64;
        (average, median, p95)
    }
    let (avg, p50, p95) = stats(&mut total_ms);
    let (cloth_avg, _, cloth_p95) = stats(&mut cloth_ms);
    let (render_avg, _, render_p95) = stats(&mut render_ms);
    let (wait_avg, _, wait_p95) = stats(&mut wait_ms);
    println!(
        "cloth GPU benchmark: gpu={} resolution={}x{} warmup={} frames={} \
         total avg={:.2}ms p50={:.2}ms p95={:.2}ms p95_fps={:.1}; \
         cloth avg={:.2}ms p95={:.2}ms; render_encode avg={:.2}ms p95={:.2}ms; \
         gpu_wait avg={:.2}ms p95={:.2}ms",
        gpu_info.name, WIDTH, HEIGHT, WARMUP, MEASURED,
        avg, p50, p95, 1000.0 / p95,
        cloth_avg, cloth_p95, render_avg, render_p95, wait_avg, wait_p95,
    );
    if std::env::var("GRAPHON_CLOTH_BENCH_STRICT").as_deref() == Ok("1") {
        assert!(p95 <= 1000.0 / 60.0, "cloth frame p95 exceeds 60fps budget");
    }
}
