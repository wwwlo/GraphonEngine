//! Smoke test for the hand-authored tinyNeDO cloth demonstration scene.
//! This test validates authoring only; Play/GPU fracture acceptance is separate.

use std::{fs, path::Path};

use graphon_app::{
    asset_ids::AssetRegistry, deformable_assets::DeformablePlayState, scene::SceneData,
};

#[test]
fn tinynedo_cloth_scene_loads_and_instantiates_eight_distinct_simulators() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("project asset root");
    let source = fs::read_to_string("assets/scenes/tinynedo_cloth_test.ges")
        .expect("tinyNeDO cloth scene must be checked in");
    let registry = AssetRegistry::empty();
    let scene = SceneData::from_ges_str(&source, &registry)
        .expect("scene YAML must parse with GraphonEngine's actual .ges loader");

    assert_eq!(scene.deformables.len(), 8);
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
    assert_eq!(
        settings.mode,
        graphon_deform::damage::TearingMode::DynamicVertexSplit
    );
    assert!(settings.enable_tearing);
    assert!(!settings.enable_plasticity);
    assert!(settings.tear_threshold < 1.1);
    assert_eq!(tearing.attachments.len(), 2);
    assert_eq!(
        (tearing.attachments[0].vertex, tearing.attachments[1].vertex),
        (0, 8)
    );
    assert_eq!(
        (
            tearing.attachments[0].target_entity,
            tearing.attachments[1].target_entity
        ),
        (301, 302)
    );
    assert_eq!(tearing.wind_volumes.len(), 1);
    assert_eq!(hanging.attachments.len(), 2);
    assert_eq!(hanging.attachments[0].vertex, 0);
    assert_eq!(hanging.attachments[1].vertex, 8);
    assert_eq!(hanging.attachments[0].target_entity, 101);
    assert_eq!(hanging.attachments[1].target_entity, 102);
    assert_eq!(hanging.wind_volumes.len(), 1);
    assert!(falling.attachments.is_empty());
    assert!(falling.wind_volumes.is_empty());

    for id in [40, 50, 60, 70, 80] {
        assert!(scene.objects.iter().any(|o| o.id == id));
    }
    for id in [401, 605] {
        assert!(scene
            .objects
            .iter()
            .any(|o| o.id == id && o.physics.is_some()));
    }
    for id in [40, 50] {
        assert!(scene.objects.iter().any(|o| o.id == id && o.transparent));
    }
    let hammock = &scene.deformables[&60];
    assert_eq!(hammock.attachments.len(), 4);
    let plastic = scene.deformables[&70].tearing.unwrap();
    assert!(plastic.enable_plasticity && !plastic.enable_tearing);
    let deactivation = scene.deformables[&80].tearing.unwrap();
    assert_eq!(
        deactivation.mode,
        graphon_deform::damage::TearingMode::ElementDeactivation
    );
    assert!(deactivation.enable_tearing);
    for component in scene.deformables.values() {
        for attachment in &component.attachments {
            assert!(scene
                .groups
                .iter()
                .any(|g| g.id == attachment.target_entity));
        }
        let material = component
            .material_asset
            .as_ref()
            .expect("physical material");
        assert!(root.join("assets").join(&material.path).is_file());
        component.validate().expect("valid cloth authoring");
        let asset = component.asset.as_ref().expect("shared .gdf");
        assert!(root.join("assets").join(&asset.path).is_file());
    }

    let running = DeformablePlayState::instantiate(&scene.deformables, &registry)
        .expect("both cloth instances must instantiate from the preset asset");
    assert_eq!(running.instances.len(), 8);
    let ids = [10, 20, 30, 40, 50, 60, 70, 80];
    for (i, id) in ids.iter().enumerate() {
        assert!(running.handles.get(id).is_some());
        for other in &ids[i + 1..] {
            assert_ne!(running.handles.get(id), running.handles.get(other));
        }
    }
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
    assert_eq!(frames.len(), 8);
    assert!(frames
        .iter()
        .any(|frame| frame.object_id == 30 && frame.tearing.is_some()));

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("physical GPU adapter");
    assert!(
        matches!(
            adapter.get_info().device_type,
            wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
        ),
        "fracture acceptance must run on a physical GPU",
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("full scene cloth fracture acceptance"),
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("live cloth fracture scene render"),
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let mut runtime = ClothGpuRuntime::default();
    let mut peers =
        graphon_app::deformable_interobject::InterObjectGpuContacts::new(&device).unwrap();
    let mut before = None;
    let mut after = None;
    let mut deactivation_before = None;
    let mut deactivation_after = None;

    // Real fixed-time solver; require GPU vertex duplication while the
    // immutable visual layout is retained for raster and triangle RT.
    for tick in 0..=180 {
        world.time_s = tick as f32 / 60.0;
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, 50.0, 0.1, 100.0);
        peers
            .prepare(&device, &queue, &runtime.peer_meshes())
            .unwrap();
        runtime
            .update_and_publish_with_peers(
                &device,
                &queue,
                &mut renderer,
                &mut snapshot,
                &frames,
                Some(&peers),
            )
            .expect("live GPU solver -> deformable publish");
        // Production never waits for readback. This deterministic acceptance
        // loop has no real-time swapchain pacing, so drain GPU work between ticks.
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

        // Test-only diagnostic: normal Play never maps the resident topology.
        let inspect = |object: u64| {
            let (topology, visual_slots) = runtime
                .live_gpu_topology(object)
                .expect("resident fracture cloth topology");
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("test-only resident topology header"),
                size: 32,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_buffer_to_buffer(topology, 0, &staging, 0, 32);
            queue.submit([encoder.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let state = {
                let data = staging.slice(..).get_mapped_range().unwrap();
                let word =
                    |i: usize| u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
                assert_eq!(word(4), 0);
                (
                    u64::from(word(5)),
                    word(0) as usize,
                    visual_slots as usize,
                    word(6),
                )
            };
            staging.unmap();
            state
        };
        let state = inspect(30);
        let deactivation = inspect(80);
        if tick == 0 {
            deactivation_before = Some(deactivation);
        } else if deactivation_after.is_none() {
            let initial = deactivation_before.unwrap();
            assert_eq!(
                deactivation.1, initial.1,
                "ElementDeactivation duplicated physical vertices"
            );
            assert_eq!(
                deactivation.2, initial.2,
                "ElementDeactivation changed fixed visual layout"
            );
            if deactivation.3 < initial.3 {
                assert!(deactivation.0 > initial.0);
                deactivation_after = Some((tick, deactivation));
                queue.submit([renderer.render(
                    &device,
                    &queue,
                    &snapshot,
                    &target_view,
                    (WIDTH, HEIGHT),
                    false,
                )]);
            }
        }
        let profile = runtime.profile();
        assert_eq!(
            profile.damage_readback_requests, 0,
            "resident scene scheduled a structural snapshot"
        );
        assert_eq!(
            profile.damage_probe_requests, 0,
            "resident scene scheduled a damage header readback"
        );
        if tick == 0 {
            before = Some(state);
            // Render initial unsplit geometry with two-phase occlusion,
            // shadows and triangle BLAS enabled.
            queue.submit([renderer.render(
                &device,
                &queue,
                &snapshot,
                &target_view,
                (WIDTH, HEIGHT),
                false,
            )]);
        } else if after.is_none() {
            let initial = before.unwrap();
            if state.0 > initial.0 && state.1 > initial.1 && state.2 == initial.2 {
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
                snapshot
                    .surface_graphs
                    .push(graphon_render::snapshot::SgFrameGraph {
                        uid: SHADER_UID,
                        graph,
                        params_key: 0,
                        params_page: [0.0; graphon_render::shader_graph::SG_PARAMS_PAGE_FLOATS],
                        params_storage_rows: None,
                        statics: Default::default(),
                        identity_hash: SHADER_UID,
                        code: None,
                    });
                // Render after the solver-driven topology event through the
                // real raster/shadow/occlusion/triangle-RT scene paths.
                queue.submit([renderer.render(
                    &device,
                    &queue,
                    &snapshot,
                    &target_view,
                    (WIDTH, HEIGHT),
                    false,
                )]);
            }
        }
        if after.is_some() && deactivation_after.is_some() {
            break;
        }
    }

    let (deactivation_tick, deactivated) = deactivation_after
        .expect("ElementDeactivation never disabled a material triangle by 180 ticks");
    let intact = deactivation_before.unwrap();
    println!("full scene GPU deactivation: tick={deactivation_tick}, vertices {}->{}, indices {}->{}, generation {}->{}",
        intact.1,deactivated.1,intact.3,deactivated.3,intact.0,deactivated.0);
    let (tick, fractured) = after.expect(
        "GPU solver never generated a render-visible DynamicVertexSplit by 180 ticks;          do not mark full scene fracture acceptance as passed",
    );
    let original = before.unwrap();
    assert!(
        runtime.profile().peer_query_dispatches > 0,
        "the resident solver must execute inter-object GPU contact queries after fracture"
    );
    assert!(fractured.0 > original.0, "topology generation must advance");
    assert!(
        fractured.1 > original.1,
        "solver must duplicate simulation vertices"
    );
    assert!(
        fractured.2 == original.2,
        "preclipped visual allocation must remain stable across a GPU fracture"
    );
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
    cloth_frame_benchmark(false);
}

#[test]
#[ignore = "physical GPU, uncapped wall-clock and bounded frames in flight"]
fn tinynedo_cloth_uncapped_frame_budget_gpu() {
    cloth_frame_benchmark(true);
}

fn cloth_frame_benchmark(uncapped: bool) {
    use graphon_app::{
        deformable_runtime::{collect_cloth_frames, ClothGpuRuntime},
        world::{GiMode, World},
    };
    use graphon_render::{raytracing::RayTracingBackend, Renderer};
    use std::time::Instant;

    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 720;
    let warmup = if uncapped { 30 } else { 12 };
    let measured = if uncapped { 300 } else { 60 };

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("project asset root");
    let source = fs::read_to_string("assets/scenes/tinynedo_cloth_baseline.ges").unwrap();
    let registry = AssetRegistry::scan(Path::new("assets"));
    let scene = SceneData::from_ges_str(&source, &registry).unwrap();
    let mut world = World::from_scene_in(&scene, &registry);
    world.gi_mode = GiMode::Webray;
    world.ray_backend = RayTracingBackend::SoftwareTriangles;
    world.shadows_enabled = true;
    world.start_play();
    let frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 3);

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("physical GPU adapter");
    let gpu_info = adapter.get_info();
    assert!(
        matches!(
            gpu_info.device_type,
            wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
        ),
        "performance must not be sampled on a software adapter",
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("cloth steady-state 60fps GPU benchmark"),
        required_features: adapter.features()
            & (wgpu::Features::SHADER_F16
                | wgpu::Features::SUBGROUP
                | wgpu::Features::EXPERIMENTAL_RAY_QUERY),
        // RequestDevice rejects experimental ray queries unless the opt-in is explicit.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("cloth 60fps benchmark color"),
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let mut runtime = ClothGpuRuntime::default();
    let mut peers =
        graphon_app::deformable_interobject::InterObjectGpuContacts::new(&device).unwrap();
    let mut total_ms = Vec::with_capacity(measured);
    let mut cloth_ms = Vec::with_capacity(measured);
    let mut render_ms = Vec::with_capacity(measured);
    let mut wait_ms = Vec::with_capacity(measured);
    let mut simulated_ticks = 0u64;
    let mut deferred_objects = 0u64;
    let mut reused_objects = 0u64;
    let mut refreshed_objects = 0u64;
    let mut damage_readback_ms = 0.0f64;
    let mut contact_readback_ms = 0.0f64;
    let mut submissions = 0u64;
    let mut peer_refits = 0u64;
    let mut peer_reuse = 0u64;
    let mut peer_queries = 0u64;
    let mut gpu_backpressure = 0u64;
    let mut dropped_ms = 0.0f64;
    let mut max_backlog_ms = 0.0f32;
    let mut encode_ms = 0.0f64;
    let mut submit_ms = 0.0f64;
    let mut render_in_flight = std::collections::VecDeque::new();
    let wall = Instant::now();
    let mut window_start = 0.0f32;
    for tick in 0..warmup + measured {
        if tick == warmup {
            window_start = world.time_s;
        }
        world.time_s = if uncapped {
            wall.elapsed().as_secs_f32()
        } else {
            tick as f32 / 60.0
        };
        let begin = Instant::now();
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, 50.0, 0.1, 100.0);
        let before_cloth = Instant::now();
        peers
            .prepare(&device, &queue, &runtime.peer_meshes())
            .unwrap();
        runtime
            .update_and_publish_with_peers(
                &device,
                &queue,
                &mut renderer,
                &mut snapshot,
                &frames,
                Some(&peers),
            )
            .expect("live cloth GPU update");
        let before_render = Instant::now();
        let submission = queue.submit([renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let before_wait = Instant::now();
        if uncapped {
            render_in_flight.push_back(submission);
            if render_in_flight.len() >= 3 {
                device
                    .poll(wgpu::PollType::Wait {
                        submission_index: render_in_flight.pop_front(),
                        timeout: None,
                    })
                    .expect("bound uncapped render queue");
            } else {
                device.poll(wgpu::PollType::Poll).expect("poll GPU");
            }
        } else {
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("complete GPU frame before taking wall-time sample");
        }
        if tick >= warmup {
            let profile = runtime.profile();
            simulated_ticks += u64::from(profile.fixed_steps);
            submissions += profile.solver_submissions;
            peer_refits += profile.peer_refits;
            peer_reuse += profile.peer_reused_substeps;
            peer_queries += profile.peer_query_dispatches;
            gpu_backpressure += u64::from(profile.gpu_backpressure_frames);
            dropped_ms += f64::from(profile.dropped_simulation_ms);
            max_backlog_ms = max_backlog_ms.max(profile.backlog_ms);
            encode_ms += f64::from(profile.encode_ms);
            submit_ms += f64::from(profile.submit_ms);
            deferred_objects += u64::from(profile.simulation_deferred_objects);
            reused_objects += u64::from(profile.broadphase_reuse_objects);
            refreshed_objects += u64::from(profile.broadphase_refresh_objects);
            damage_readback_ms += f64::from(profile.damage_readback_ms);
            contact_readback_ms += f64::from(profile.contact_readback_ms);
            total_ms.push(begin.elapsed().as_secs_f64() * 1000.0);
            cloth_ms.push((before_render - before_cloth).as_secs_f64() * 1000.0);
            render_ms.push((before_wait - before_render).as_secs_f64() * 1000.0);
            wait_ms.push(before_wait.elapsed().as_secs_f64() * 1000.0);
        }
    }

    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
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
        gpu_info.name,
        WIDTH,
        HEIGHT,
        warmup,
        measured,
        avg,
        p50,
        p95,
        1000.0 / p95,
        cloth_avg,
        cloth_p95,
        render_avg,
        render_p95,
        wait_avg,
        wait_p95,
    );
    println!("mean_fps={:.2} peer_refits={peer_refits} peer_reuse={peer_reuse} peer_queries={peer_queries}", 1000.0 / avg);
    let expected_ticks = if uncapped {
        f64::from(world.time_s - window_start) * 60.0 * frames.len() as f64
    } else {
        (measured * frames.len()) as f64
    };
    println!("cloth benchmark work: uncapped={uncapped} ticks={simulated_ticks}/{expected_ticks:.2} simulated_ratio={:.4} deferred={deferred_objects} backpressure={gpu_backpressure} dropped_ms={dropped_ms:.3} max_backlog_ms={max_backlog_ms:.3} submissions={submissions} encode_ms={:.4} submit_ms={:.4} broadphase reuse={reused_objects} refresh={refreshed_objects} damage_readback avg={:.4}ms contact_readback avg={:.4}ms",
        simulated_ticks as f64 / expected_ticks, encode_ms / measured as f64,
        submit_ms / measured as f64, damage_readback_ms / measured as f64, contact_readback_ms / measured as f64);
    // Allow at most one fixed tick per object at the measurement boundary.
    assert!(
        simulated_ticks as f64 + frames.len() as f64 >= expected_ticks * 0.99,
        "benchmark did not execute the expected fixed ticks"
    );
    assert!(dropped_ms < 0.1, "simulation debt was discarded");
    if !uncapped {
        assert_eq!(
            deferred_objects, 0,
            "GPU work was deferred despite test pacing"
        );
    }
    if std::env::var("GRAPHON_CLOTH_BENCH_STRICT").as_deref() == Ok("1") {
        assert!(p95 <= 1000.0 / 60.0, "cloth frame p95 exceeds 60fps budget");
    }
}

/// The profiler must publish genuine, delayed timestamp results while the
/// solver runs on a physical GPU. No render or performance threshold required.
#[test]
#[ignore = "physical GPU timestamp profiling"]
fn tinynedo_cloth_profiler_gpu() {
    use graphon_app::{
        deformable_runtime::{collect_cloth_frames, ClothGpuRuntime},
        profiler_panel::set_cloth_gpu_detail,
        world::World,
    };
    use graphon_render::{gpu_timer::set_gpu_timing, Renderer};

    struct ResetProfiling;
    impl Drop for ResetProfiling {
        fn drop(&mut self) {
            set_gpu_timing(false);
            set_cloth_gpu_detail(false);
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("project asset root");
    let source = fs::read_to_string("assets/scenes/tinynedo_cloth_baseline.ges").unwrap();
    let registry = AssetRegistry::scan(Path::new("assets"));
    let scene = SceneData::from_ges_str(&source, &registry).unwrap();
    let mut world = World::from_scene_in(&scene, &registry);
    world.start_play();
    let frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 3);

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("physical GPU adapter");
    let info = adapter.get_info();
    assert!(matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    let features = adapter.features()
        & (wgpu::Features::SHADER_F16
            | wgpu::Features::TIMESTAMP_QUERY
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("cloth profiler physical GPU test"),
        required_features: features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");
    let mut renderer = Renderer::new(
        &device,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        (160, 120),
        1.0,
    );
    let mut runtime = ClothGpuRuntime::default();
    let _reset = ResetProfiling;
    set_gpu_timing(true);
    set_cloth_gpu_detail(true);
    let mut gpu_seen = false;
    let mut detail_seen = false;
    let mut kernels_seen = false;
    let mut probe_requests = 0;
    let mut probe_completed = 0;
    let mut damage_requests = 0;
    let mut damage_completed = 0;
    let mut contact_requests = 0;
    let mut contact_completed = 0;
    let mut broadphase_reuse = 0;
    let mut steps = 0;
    for tick in 0..5 {
        world.time_s = tick as f32 / 60.0;
        let mut snapshot = world.extract(4.0 / 3.0, 50.0, 0.1, 100.0);
        runtime
            .update_and_publish(&device, &queue, &mut renderer, &mut snapshot, &frames)
            .unwrap();
        let p = runtime.profile();
        assert_eq!(p.objects, 3);
        assert_eq!(p.completed_objects, p.objects);
        assert!(!p.failed && p.total_ms.is_finite() && p.total_ms > 0.0);
        assert!(p.sim_vertices > 0 && p.render_vertices > 0);
        assert!(
            p.total_ms + 0.01
                >= p.solver_ms + p.reconstruction_ms + p.damage_readback_ms + p.batch_finalize_ms
        );
        assert!(
            p.total_ms + 0.05
                >= p.setup_ms
                    + p.solver_ms
                    + p.reconstruction_ms
                    + p.damage_readback_ms
                    + p.contact_readback_ms
                    + p.topology_ms
                    + p.publish_ms
                    + p.batch_finalize_ms,
            "overlapping cloth CPU phase accounting: {p:?}"
        );
        steps += p.fixed_steps;
        probe_requests += p.damage_probe_requests;
        probe_completed += p.damage_probes;
        damage_requests += p.damage_readback_requests;
        damage_completed += p.damage_readbacks;
        contact_requests += p.contact_readback_requests;
        contact_completed += p.contact_probes;
        broadphase_reuse += p.broadphase_reuse_objects;
        assert!(probe_completed <= probe_requests);
        assert!(damage_completed <= damage_requests);
        assert!(contact_completed <= contact_requests);
        if p.substeps > 0 {
            assert!(p.direct_dispatches > 0 && p.direct_workgroups >= p.direct_dispatches);
            assert!(p.iterations > 0);
            assert!(p.solver_submissions > 0);
            assert!(p.kernel_dispatches.iter().sum::<u64>() <= p.direct_dispatches);
            assert!(p.kernel_workgroups.iter().sum::<u64>() <= p.direct_workgroups);
            for (index, &count) in p.kernel_dispatches[..13].iter().enumerate() {
                assert_eq!(
                    count,
                    if matches!(index, 2 | 4 | 5 | 10) {
                        0
                    } else {
                        p.iterations
                    },
                    "one dispatch per kernel per neural iteration"
                );
            }
        }
        if p.gpu_kernel_pairs > 0 {
            assert!(p.gpu_kernel_pairs <= p.gpu_kernel_expected);
            assert_eq!(
                p.gpu_kernel_ms.iter().flatten().count(),
                p.gpu_kernel_pairs as usize
            );
            assert!(p
                .gpu_kernel_ms
                .iter()
                .flatten()
                .all(|ms| ms.is_finite() && *ms >= 0.0));
            kernels_seen |= p.gpu_kernel_ms[..13]
                .iter()
                .enumerate()
                .all(|(index, ms)| matches!(index, 2 | 4 | 5 | 10) || ms.is_some())
                && p.gpu_kernel_ms[13].is_some()
                && p.gpu_kernel_ms[19].is_some();
        }
        if p.gpu_sequence != 0 {
            assert!(p.gpu_sequence < p.sequence);
            assert!(p.gpu_pairs > 0 && p.gpu_pairs <= p.gpu_expected_pairs);
            if p.gpu_solver_ms.is_some_and(|ms| ms.is_finite() && ms > 0.0)
                && p.gpu_reconstruction_ms
                    .is_some_and(|ms| ms.is_finite() && ms > 0.0)
            {
                gpu_seen = true;
            }
        }
        if p.gpu_detail_pairs > 0 {
            assert!(p.gpu_detail_pairs <= p.gpu_detail_expected);
            assert!(frames
                .iter()
                .any(|frame| frame.object_id == p.gpu_detail_object));
            assert!(p
                .gpu_detail_ms
                .iter()
                .flatten()
                .all(|ms| ms.is_finite() && *ms >= 0.0));
            detail_seen |= p.gpu_detail_ms[4].is_some_and(|ms| ms > 0.0);
        }
        println!("cloth profiler frame {}: {:?}", tick, p);
        // Only the test waits; production profiling is asynchronous.
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    assert!(steps > 0);
    assert_eq!(
        (probe_requests, probe_completed),
        (0, 0),
        "resident dynamic split must not probe damage headers"
    );
    assert!(contact_requests > 0 && contact_completed > 0);
    assert!(
        broadphase_reuse > 0,
        "quiet objects must use upstream broadphase reuse"
    );
    if features.contains(wgpu::Features::TIMESTAMP_QUERY) {
        assert!(
            gpu_seen,
            "no delayed solver/reconstruction GPU measurements"
        );
    }
    if features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES) {
        assert!(detail_seen, "no in-pass neural cycle measurements");
        assert!(
            kernels_seen,
            "no complete neural kernel / hash-clear / indirect-build sample"
        );
    }
    let mut snapshot = world.extract(4.0 / 3.0, 50.0, 0.1, 100.0);
    runtime
        .update_and_publish(&device, &queue, &mut renderer, &mut snapshot, &[])
        .unwrap();
    let p = runtime.profile();
    assert_eq!(p.objects, 0);
    assert_eq!(p.fixed_steps, 0);
    assert_eq!(p.gpu_sequence, 0);
    println!(
        "physical cloth profiling verified: {} aggregate={} detailed={} kernels={}",
        info.name, gpu_seen, detail_seen, kernels_seen
    );
}

#[test]
#[ignore = "physical GPU, independent object clocks at uncapped render cadence"]
fn tinynedo_quiet_damage_stream_uncapped_clocks_gpu() {
    use graphon_app::{
        deformable_interobject::InterObjectGpuContacts,
        deformable_runtime::{collect_cloth_frames, ClothGpuRuntime},
        world::World,
    };
    use graphon_render::Renderer;
    use std::sync::Arc;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("project asset root");
    let source = fs::read_to_string("assets/scenes/tinynedo_cloth_baseline.ges").unwrap();
    let registry = AssetRegistry::scan(Path::new("assets"));
    let scene = SceneData::from_ges_str(&source, &registry).unwrap();
    let mut world = World::from_scene_in(&scene, &registry);
    world.start_play();
    let mut frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 3);
    assert_eq!(frames.iter().filter(|f| f.tearing.is_some()).count(), 1);
    // Keep the actual scene's three distinct meshes and solver settings,
    // but remove external excitation for the no-fracture acceptance case.
    for frame in &mut frames {
        frame.component.gravity = 0.0;
        frame.component.wind_drag = 0.0;
        frame.component.wind_lift = 0.0;
        frame.wind = [0.0; 3];
        frame.animation = None;
        frame.rigid_colliders = Arc::new(Vec::new());
        if let Some(tearing) = frame.tearing.as_mut() {
            tearing.tear_threshold = 100.0;
            tearing.yield_threshold = 50.0;
            tearing.weakening_start = 50.0;
            tearing.weakening_rate = 0.0;
        }
    }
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
    let mut renderer = Renderer::new(
        &device,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        (160, 120),
        1.0,
    );
    let mut peers = InterObjectGpuContacts::new(&device).unwrap();
    for fps in [120u32, 180, 240] {
        let mut runtime = ClothGpuRuntime::default();
        let mut probes = 0;
        let mut probe_pending = 0;
        let mut snapshots = 0;
        let mut damage_pending = 0;
        let mut dropped_ms = 0.0f32;
        let mut peak_backlog_ms = 0.0f32;
        let mut submissions = 0;
        let mut peer_refits = 0;
        let mut peer_reuse = 0;
        let mut peer_queries = 0;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        for frame in 0..=fps * 2 {
            world.time_s = frame as f32 / fps as f32;
            let mut snapshot = world.extract(4.0 / 3.0, 50.0, 0.1, 100.0);
            peers
                .prepare(&device, &queue, &runtime.peer_meshes())
                .unwrap();
            runtime
                .update_and_publish_with_peers(
                    &device,
                    &queue,
                    &mut renderer,
                    &mut snapshot,
                    &frames,
                    Some(&peers),
                )
                .unwrap();
            let profile = runtime.profile();
            assert!(!profile.failed);
            probes += profile.damage_probes;
            probe_pending += profile.damage_probe_pending_objects;
            snapshots += profile.damage_readback_requests;
            damage_pending += profile.damage_pending_objects;
            dropped_ms += profile.dropped_simulation_ms;
            peak_backlog_ms = peak_backlog_ms.max(profile.backlog_ms);
            submissions += profile.solver_submissions;
            peer_refits += profile.peer_refits;
            peer_reuse += profile.peer_reused_substeps;
            peer_queries += profile.peer_query_dispatches;
            // Keep multiple render updates between explicit test waits; production
            // never waits on header maps. This tests scheduling, not measured FPS.
            if frame % 3 == 2 {
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            }
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        // Drain any last stale header without advancing the wall clock.
        let mut snapshot = world.extract(4.0 / 3.0, 50.0, 0.1, 100.0);
        runtime
            .update_and_publish(&device, &queue, &mut renderer, &mut snapshot, &frames)
            .unwrap();
        let ticks: Vec<_> = frames
            .iter()
            .map(|f| runtime.live_clock(f.object_id).unwrap().total_ticks)
            .collect();
        for &ticks in &ticks {
            assert!(
                (119..=120).contains(&ticks),
                "{fps} FPS: object ticks={ticks}"
            );
        }
        assert_eq!(
            (probes, probe_pending),
            (0, 0),
            "resident dynamic split must not read damage headers"
        );
        assert!(peer_refits > 0 && peer_reuse > peer_refits && peer_queries > peer_refits);
        println!("peer refits={peer_refits} reused={peer_reuse} queries={peer_queries}");
        assert_eq!(snapshots, 0, "quiet cloth must never read a full snapshot");
        assert_eq!(
            damage_pending, 0,
            "quiet header must never freeze an object"
        );
        assert_eq!(dropped_ms, 0.0);
        assert!(
            peak_backlog_ms < 50.0,
            "unexpected physics debt {peak_backlog_ms}"
        );
        assert!(pollster::block_on(scope.pop()).is_none());
        println!("uncapped cadence={fps}Hz ticks={ticks:?} probes={probes} header_pending_frames={probe_pending} full_snapshots={snapshots} blocked_frames={damage_pending} dropped_ms={dropped_ms} peak_backlog_ms={peak_backlog_ms:.3} submissions={submissions} gpu={}", info.name);
        // Detach all live streams before the next test runtime.
        runtime
            .update_and_publish(&device, &queue, &mut renderer, &mut snapshot, &[])
            .unwrap();
    }
}
