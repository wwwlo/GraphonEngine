//! Build and exercise the real three-region A-Life test scene.
//! Run from repository root: cargo run -p graphon_app --bin alife_scene_smoke -- --bake
use glam::Vec3;
use graphon_alife::{RegionId, ResidencyState};
use graphon_app::{
    asset_ids::{ensure_uid, AssetRegistry, MetaKind},
    nav::{self, NavBakeConfig},
    project::ProjectSettings,
    scene::SceneData,
    world::{SaveFile, World},
};
use std::{path::Path, thread, time::Duration};
#[path = "alife_scene_smoke/billboard_fixture.rs"]
mod billboard_fixture;
const SCENES: [(&str, f32); 3] = [("cordon", 0.0), ("garbage", 48.0), ("dark_valley", 96.0)];
fn region(n: u64) -> RegionId {
    RegionId::new(n).unwrap()
}
fn bake() {
    let assets = AssetRegistry::scan(Path::new("assets"));
    for (name, x) in SCENES {
        let path = format!("assets/scenes/locations/{name}.ges");
        let mut scene = SceneData::load(&path, &assets).expect("load region");
        scene.navmesh_rel = None;
        let world = World::from_scene_in(&scene, &assets);
        let triangles = world.collect_static_triangles();
        assert!(
            !triangles.is_empty(),
            "{name}: no static navigation geometry"
        );
        let config = NavBakeConfig {
            radius: 0.35,
            height: 1.8,
            ..Default::default()
        };
        let mesh = nav::bake(&triangles, &config).expect("bake region");
        assert!(
            mesh.walkable_cells() > 1000,
            "{name}: too few walkable cells"
        );
        assert!(
            nav::find_path(
                &mesh,
                Vec3::new(x - 20., 0., 0.),
                Vec3::new(x + 20., 0., 0.)
            )
            .is_some(),
            "{name}: blocked transit lane"
        );
        let nav_name = match name {
            "cordon" => "alife_demo",
            "garbage" => "alife_demo_market",
            _ => "alife_demo_factory",
        };
        let path = format!("assets/nav/{nav_name}.genav");
        std::fs::write(
            &path,
            mesh.to_asset()
                .to_genav_string()
                .expect("serialize navmesh"),
        )
        .unwrap();
        ensure_uid(Path::new(&path), MetaKind::NavMesh).expect("navmesh UID");
        println!("ALIFE_BAKE {name} walkable_cells={}", mesh.walkable_cells());
    }
}
fn state(world: &World, n: u64) -> ResidencyState {
    world
        .alife_residency_diagnostics()
        .expect("A-Life residency")
        .regions
        .into_iter()
        .find(|r| r.region == region(n))
        .unwrap()
        .state
}
fn check_graph(world: &World) {
    let debug = world.alife_debug_snapshot(None, 100).unwrap();
    let graph = world.alife_graph_snapshot(None, 256).unwrap();
    assert!(graph.live);
    assert_eq!(graph.regions.len(), 3);
    assert_eq!(graph.portals.len(), 4);
    assert_eq!(graph.total, debug.total_agents);
    assert_eq!(graph.online, debug.active_agents);
    assert_eq!(
        graph.regions.iter().map(|r| r.total).sum::<usize>(),
        graph.total
    );
    assert_eq!(
        graph.regions.iter().map(|r| r.online).sum::<usize>(),
        graph.online
    );
    assert_eq!(
        graph
            .regions
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Кордон", "Свалка", "Тёмная долина"]
    );
    assert!(graph.portals.iter().all(|p| p.capacity == Some(2)));
    for r in &graph.regions {
        let local = world.alife_graph_snapshot(Some(r.id), 256).unwrap();
        assert_eq!(local.selected_total, r.total);
        assert!(local.agents.iter().all(|a| a.region == r.id));
        assert_eq!(local.total, graph.total);
        assert_eq!(r.state, Some(state(world, r.id.get())));
    }
    let limited = world.alife_graph_snapshot(None, 1).unwrap();
    assert_eq!(limited.agents.len(), 1);
    assert_eq!(limited.total, graph.total);
    for a in &graph.agents {
        if let Some(raw) = debug.agents.iter().find(|r| r.id == a.id) {
            if raw.goal.is_some() {
                assert!(
                    ["Пополнить запасы", "Восстановить силы"].contains(&a.names.goal.as_str()),
                    "unknown demo goal: {:?}",
                    a.names
                );
            }
            if raw.action.is_some() {
                assert!(
                    a.names.action.starts_with("Работать")
                        || a.names.action.starts_with("Отдыхать"),
                    "unknown demo action: {:?}",
                    a.names
                );
            }
            if raw.task.is_some() {
                assert!(
                    !a.names.task.contains("без названия"),
                    "unknown demo task: {:?}",
                    a.names
                );
            }
        }
    }
    println!("ALIFE_GLOBAL_GRAPH regions={} portals={} alive={} online={} moving={} waiting={} named_goals={} named_actions={}",
        graph.regions.len(),graph.portals.len(),graph.total,graph.online,
        graph.portals.iter().map(|p|p.moving).sum::<usize>(),
        graph.portals.iter().map(|p|p.waiting).sum::<usize>(),
        graph.agents.iter().filter(|a|a.names.goal!="—").count(),
        graph.agents.iter().filter(|a|a.names.action!="—").count());
}

fn check_nameplates(world: &World) {
    let snapshot = world.alife_debug_snapshot(None, 100).unwrap();
    check_graph(world);
    let plates = world.alife_nameplates(world.play_cam.pos, 1000., 256);
    let ids: std::collections::BTreeSet<_> = plates.iter().map(|p| p.agent).collect();
    assert_eq!(ids.len(), plates.len(), "duplicate NPC label");
    assert_eq!(
        plates.len(),
        snapshot.active_agents,
        "missing or stale NPC label"
    );
    for p in &plates {
        let agent = snapshot.agents.iter().find(|a| a.id == p.agent).unwrap();
        assert!(agent.lod.online());
        assert_eq!(world.alife_agent_for_entity(p.root), Some(p.agent));
        assert_eq!(p.health, agent.health);
        assert!(p.anchor.is_finite() && p.anchor.y > agent.position[1]);
    }
    assert!(world.alife_nameplates(world.play_cam.pos, 1000., 1).len() <= 1);
    assert!(world.alife_nameplates(Vec3::splat(1e6), 80., 64).is_empty());
    println!(
        "ALIFE_NAMEPLATES live={} unique={}",
        plates.len(),
        ids.len()
    );
}

fn visit(world: &mut World, x: f32, expected: u64) {
    // Load from an off-screen staging point, then turn toward the NPCs.
    world.play_cam.pos = Vec3::new(x, 7., 25.);
    world.play_cam.yaw = std::f32::consts::FRAC_PI_2;
    world.play_cam.pitch = 0.0;
    world.play_cam_manual = true;
    for _ in 0..300 {
        world.update(0.1);
        if state(world, expected) == ResidencyState::Loaded {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        state(world, expected),
        ResidencyState::Loaded,
        "region {expected} did not stream"
    );
    for _ in 0..40 {
        world.update(0.1);
    }
    let ready = world
        .alife_debug_snapshot(Some(region(expected)), 100)
        .unwrap();
    assert!(
        ready.agents.iter().any(|a| a.health > 0. && a.lod.online()),
        "region {expected}: no local online NPC; {:?}",
        world.alife_lod_diagnostics()
    );
    world.play_cam.pos = Vec3::new(x, 7., 8.);
    world.play_cam.yaw = -std::f32::consts::FRAC_PI_2;
    for _ in 0..10 {
        world.update(0.1);
    }
    world.alife_validate_residency().expect("valid ownership");
    check_nameplates(world);
    let s = world
        .alife_debug_snapshot(Some(region(expected)), 100)
        .unwrap();
    println!("ALIFE_VISIT region={expected} tick={} total={} active={} local={} agents={:?} diagnostics={:?}", s.tick.get(), s.total_agents, s.active_agents, s.agents.len(),s.agents.iter().map(|a|(a.id.get(),a.lod,a.position)).collect::<Vec<_>>(),world.alife_lod_diagnostics());
}
/// Exercise the same live world repeatedly. Do not reset IDs or caches between cycles.
fn scene_only_streaming(world: &mut World, assets: &AssetRegistry) {
    world.project.alife = Default::default();
    world.project_path = "artifacts/alife/no-world/project.gproj".into();
    world.start_play();
    assert!(!world.alife_gameplay_active());
    let scene =
        graphon_alife::AssetUid::new(assets.uid_of("scenes/locations/dark_valley.ges").unwrap())
            .unwrap();
    world.simulation_register_region(region(3), scene).unwrap();
    assert!(world.simulation_register_region(region(3), scene).is_err());
    let mut previous = None;
    for _ in 0..2 {
        world.simulation_request_region(region(3)).unwrap();
        for _ in 0..500 {
            world.update(0.1);
            if state(world, 3) == ResidencyState::Loaded {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(state(world, 3), ResidencyState::Loaded);
        let id = world.simulation_object_for_node(800403).unwrap();
        assert_eq!(*previous.get_or_insert(id), id);
        world.alife_validate_residency().unwrap();
        world.simulation_unload_region(region(3)).unwrap();
        let yaml = world
            .capture_save("scene streaming")
            .unwrap()
            .to_yaml()
            .unwrap();
        world
            .apply_save(&SaveFile::from_yaml(&yaml).unwrap())
            .unwrap();
        assert!(!world.alife_gameplay_active());
        assert_eq!(state(world, 3), ResidencyState::Unloaded);
    }
    world.stop_play();
    assert!(world.simulation_representation_epoch().is_none());
    println!("SCENE_ONLY_STREAMING PASS");
}

fn region_churn(world: &mut World) {
    use graphon_simulation::{PersistentEntity, RepresentationPhase};
    let mut samples = Vec::new();
    let mut expected = None;
    let mut last_generation = None;
    for cycle in 0..100 {
        for (x, target, phase) in [
            (96., ResidencyState::Loaded, RepresentationPhase::Attached),
            (-20., ResidencyState::Unloaded, RepresentationPhase::Absent),
        ] {
            let start = std::time::Instant::now();
            world.play_cam_manual = true;
            world.play_cam.pos = Vec3::new(x, 7., 8.);
            world.play_cam.yaw = std::f32::consts::PI;
            for _ in 0..300 {
                world.update(0.1);
                if state(world, 3) == target {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(state(world, 3), target, "cycle {cycle}");
            let elapsed = start.elapsed().as_micros();
            world.alife_validate_residency().expect("region ownership");
            let id = world
                .simulation_object_for_node(800403)
                .expect("persistent object");
            assert_eq!(*expected.get_or_insert(id), id);
            let record = world.simulation_object(id).unwrap();
            assert_eq!(record.lifecycle().representation(), phase);
            assert!(last_generation.is_none_or(|old| record.generation() > old));
            last_generation = Some(record.generation());
            let diagnostics = world.alife_residency_diagnostics().unwrap();
            let region = diagnostics
                .regions
                .iter()
                .find(|r| r.region == region(3))
                .unwrap();
            assert_eq!(region.entity_count == 0, target == ResidencyState::Unloaded);
            samples.push((
                cycle,
                target,
                elapsed,
                region.entity_count,
                diagnostics.owned_entities,
                record.generation(),
            ));
        }
    }
    let dir = Path::new("artifacts/alife");
    std::fs::create_dir_all(dir).unwrap();
    let mut csv = String::from("cycle,state,wall_us,region_entities,owned_entities,generation\n");
    for (cycle, state, elapsed, count, owned, generation) in samples {
        csv.push_str(&format!(
            "{cycle},{state:?},{elapsed},{count},{owned},{generation}\n"
        ));
    }
    std::fs::write(dir.join("region_churn.csv"), csv).unwrap();
    println!("SIMULATION_REGION_CHURN PASS cycles=100");
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if std::env::args().any(|a| a == "--bake") {
        bake();
    }
    let mut assets = AssetRegistry::scan_read_only(Path::new("assets"));
    let billboard_fixture = billboard_fixture::BillboardFixture::new(&mut assets);
    let project_path = Path::new("project.gproj");
    let (project, err) = ProjectSettings::load(project_path);
    assert!(err.is_none(), "test project: {err:?}");

    let path = "assets/scenes/locations/cordon.ges";
    let mut scene = SceneData::load(path, &assets).expect("load camp");
    // In-memory asset preload only: do not modify any authored scene.
    let showcase =
        SceneData::load("assets/scenes/test_showcase.ges", &assets).expect("showcase asset");
    let mut fox = showcase
        .objects
        .into_iter()
        .find(|o| o.mesh.contains("fox.glb"))
        .expect("fox mesh");
    fox.id = 900000001;
    fox.name = "animation preload".into();
    fox.pos = [-15., 1., -5.];
    fox.physics = None;
    fox.parent = None;
    let fox_uid = fox.id;
    scene.objects.push(fox);
    let mut world = World::from_scene_in(&scene, &assets);
    world.project = project;
    world.project_path = project_path.into();
    world.scene_path = path.into();
    assert!(world.navmesh.is_some(), "missing primary NavMesh");
    if std::env::args().any(|a| a == "--scene-only") {
        scene_only_streaming(&mut world, &assets);
        return;
    }
    assert!(world.project.alife.is_enabled());
    let preview = world.alife_graph_preview().expect("edit graph");
    assert!(!preview.live);
    assert_eq!(preview.regions.len(), 3);
    assert_eq!(preview.portals.len(), 4);
    assert_eq!(preview.total, 8);
    assert!(preview.regions.iter().all(|r| r.state.is_none()));
    println!("ALIFE_GRAPH_PREVIEW PASS");
    world.start_play();
    if std::env::args().any(|a| a == "--region-churn") {
        region_churn(&mut world);
        return;
    }
    let authored_primary = world
        .simulation_object_for_node(800201)
        .expect("primary authored object");
    assert_eq!(
        world
            .simulation_object(authored_primary)
            .unwrap()
            .payload()
            .region,
        region(1)
    );
    let initial = world
        .alife_debug_snapshot(None, 100)
        .expect("A-Life failed to initialize");
    assert_eq!(initial.total_agents, 8);
    assert!(initial.active_agents > 0, "no initial NPCs materialized");
    println!(
        "ALIFE_START agents={} active={}",
        initial.total_agents, initial.active_agents
    );
    check_nameplates(&world);
    visit(&mut world, 0., 1);
    visit(&mut world, 48., 2);
    visit(&mut world, 96., 3);
    let authored_streamed = world
        .simulation_object_for_node(800403)
        .expect("streamed authored object");
    assert_ne!(authored_primary, authored_streamed);
    assert_eq!(
        world
            .simulation_object(authored_streamed)
            .unwrap()
            .payload()
            .region,
        region(3)
    );
    let save_path = billboard_fixture.directory.join("roundtrip.gesave");
    let save = world
        .capture_save("A-Life acceptance smoke")
        .expect("capture save");
    save.save_to_file(&save_path).expect("write save");
    let before = world.alife_debug_snapshot(None, 100).unwrap();
    let saved = SaveFile::load(&save_path).expect("read save");
    let yaml = saved.to_yaml().expect("serialize canonical save");
    assert!(yaml.starts_with("version: 2\n"));
    assert!(yaml.contains("\n  simulation:\n    schema: 3\n"));
    let legacy_yaml = yaml.replacen("version: 2\n", "version: 1\n", 1).replacen(
        "\n  simulation:\n    schema: 3\n",
        "\n  alife:\n    schema: 2\n",
        1,
    );
    let migrated = SaveFile::from_yaml(&legacy_yaml).expect("migrate populated legacy save");
    assert_eq!(migrated.version, 2);
    assert_eq!(migrated.runtime.alife.as_ref().unwrap().schema, 3);
    assert_eq!(migrated.to_yaml().unwrap(), yaml);
    println!("SIMULATION_LEGACY_SAVE PASS");
    // Reject malformed ownership before touching the live world.
    let mut invalid = SaveFile::from_yaml(&yaml).expect("decode saved state");
    invalid.runtime.alife.as_mut().unwrap().bindings[0]
        .2
        .push(0);
    let state_before = world
        .capture_save("transaction probe")
        .unwrap()
        .to_yaml()
        .unwrap();
    assert!(
        world.apply_save(&invalid).is_err(),
        "invalid binding accepted"
    );
    let state_after = world
        .capture_save("transaction probe")
        .unwrap()
        .to_yaml()
        .unwrap();
    assert_eq!(
        state_before, state_after,
        "failed restore changed the live world"
    );
    world
        .alife_validate_residency()
        .expect("ownership after rejected load");
    println!("SIMULATION_REJECTED_SAVE_ATOMIC PASS");
    world.apply_save(&migrated).expect("restore migrated save");
    // Real mixed scene: persistent NPCs plus authored/explicitly registered
    // scene objects. The actual engine owns the physical representation.
    use graphon_simulation::{
        PersistentEntity, PersistentLife, RepresentationPhase, SimulationEntityKind,
        SimulationProfile,
    };
    let dynamic = world.spawn_gameplay_object(
        "registry dynamic probe",
        "cube",
        glam::Mat4::from_translation(Vec3::new(96., 8., 4.)),
        None,
    );
    let physical = world.spawn_gameplay_object(
        "registry physical probe",
        "cube",
        glam::Mat4::from_translation(Vec3::new(98., 8., 4.)),
        Some(graphon_physics::BodyParams {
            kind: graphon_physics::BodyKind::Dynamic,
            ..Default::default()
        }),
    );
    assert_ne!(dynamic, 0);
    assert_ne!(physical, 0);
    let a = world
        .simulation_register_entity(
            dynamic,
            SimulationEntityKind::Dynamic,
            SimulationProfile::default(),
        )
        .unwrap();
    let b = world
        .simulation_register_entity(
            physical,
            SimulationEntityKind::Physical,
            SimulationProfile::default(),
        )
        .unwrap();
    assert_ne!(a, b);
    assert!(world
        .simulation_register_entity(
            dynamic,
            SimulationEntityKind::Dynamic,
            SimulationProfile::default()
        )
        .is_err());
    let npc = world.alife_nameplates(world.play_cam.pos, 1000., 256)[0].root;
    assert!(world
        .simulation_register_entity(
            npc,
            SimulationEntityKind::Physical,
            SimulationProfile::default()
        )
        .is_err());
    for id in [a, b] {
        let record = world.simulation_object(id).unwrap();
        assert_eq!(record.payload().region, region(3));
        assert_eq!(
            record.lifecycle().representation(),
            RepresentationPhase::Attached
        );
        assert!(world
            .simulation_session
            .as_ref()
            .unwrap()
            .living
            .runtime()
            .registry()
            .get(id)
            .is_none());
    }
    // Optional real-backend audio integration; the normal smoke is headless.
    let mut audio_probe = if std::env::args().any(|a| a == "--audio-lod") {
        let mut backend = graphon_audio::AudioSystem::new_with_device(None);
        assert!(backend.is_available(), "audio backend unavailable");
        let emitter = 900000002;
        let name = "simulation-lod-loop-probe";
        assert!(world
            .emitters
            .iter()
            .all(|e| e.id != emitter && e.name != name));
        world.emitters.push(graphon_app::world::AudioEmitter {
            source: Default::default(),
            id: emitter,
            name: name.into(),
            tags: vec![],
            buffer: "procedural:ping".into(),
            bus: String::new(),
            parent: Some(dynamic),
            local: glam::Mat4::IDENTITY,
            transform: glam::Mat4::IDENTITY,
            gain: 0.,
            pitch: 1.,
            looping: true,
            reference_distance: 1.,
            max_distance: 100.,
            send_reverb: 0.,
            send_echo: 0.,
            occlusion: 0.,
        });
        world
            .simulation_session
            .as_mut()
            .unwrap()
            .living
            .system
            .residency
            .adopt_entities(region(3), &[emitter])
            .unwrap();
        world.recompute_hierarchy();
        backend.update(&world.audio_frame());
        let key = world.audio_source_voice_key(emitter);
        let name = key.as_str();
        assert_eq!(backend.emitter_playing(name), Ok(true));
        world.simulation_request_audio(a, false, 10).unwrap();
        assert!(world.simulation_audio_pending(a));
        world.update(0.);
        // World must leave audio queued until the backend boundary.
        assert!(world.simulation_audio_pending(a));
        assert!(!world
            .capture_save("pending audio")
            .unwrap()
            .runtime
            .alife
            .unwrap()
            .queued_representations
            .is_empty());
        world.simulation_process_audio(&mut backend);
        assert!(!world.simulation_audio_pending(a));
        assert!(world.simulation_audio_suspended(a));
        assert_eq!(backend.emitter_playing(name), Ok(false));
        assert!(world.audio_frame().emitters.iter().any(|e| e.name == name));
        let cursor = backend.voice_status(name).unwrap().sample_cursor;
        backend.update_with_delta(&world.audio_frame(), 0.025);
        let voice = backend.voice_status(name).unwrap();
        assert!(!voice.source_allocated);
        assert_ne!(cursor, voice.sample_cursor);
        world.simulation_capture_loop_clocks(&backend);
        assert!(world
            .extract(1.6, 60., 0.1, 1000.)
            .instances
            .iter()
            .any(|e| e.object_id == dynamic));
        Some((backend, emitter))
    } else {
        None
    };
    let mixed = world.capture_save("mixed loaded").unwrap();
    if let Some((backend, emitter)) = audio_probe.as_mut() {
        let key = world.audio_source_voice_key(*emitter);
        let name = key.as_str();
        let mut bad = SaveFile::from_yaml(&mixed.to_yaml().unwrap()).unwrap();
        bad.runtime
            .alife
            .as_mut()
            .unwrap()
            .suspended_loop_clocks
            .get_mut(&a)
            .unwrap()
            .rate = 0;
        let serial = world.scene_serial;
        assert!(world.apply_save(&bad).is_err());
        assert_eq!(serial, world.scene_serial);
        backend.forget_voice(name).unwrap();
    }
    world
        .apply_save(&SaveFile::from_yaml(&mixed.to_yaml().unwrap()).unwrap())
        .unwrap();
    if let Some((backend, emitter)) = audio_probe.as_mut() {
        let key = world.audio_source_voice_key(*emitter);
        let name = key.as_str();
        world.simulation_process_audio(backend);
        let clock = &mixed.runtime.alife.as_ref().unwrap().suspended_loop_clocks[&a];
        let (cursor, _, _) = backend.loop_progress(name, &clock.buffer).unwrap();
        assert!((cursor - clock.cursor).abs() < 1e-6);
        assert!(!backend.voice_status(name).unwrap().source_allocated);
        println!("SIMULATION_AUDIO_CURSOR_SAVE PASS");
    }
    let after = world.alife_debug_snapshot(None, 100).unwrap();
    assert_eq!(before.tick, after.tick);
    assert_eq!(before.total_agents, after.total_agents);
    world
        .alife_validate_residency()
        .expect("restored ownership");
    println!(
        "ALIFE_SAVE restored tick={} agents={}",
        after.tick.get(),
        after.total_agents
    );
    check_nameplates(&world);
    // Real scheduler detachment: a variable-driven graph and an OnStart/Delay loop.
    use graphon_app::behavior_graph::BgValue;
    world
        .attach_behavior(dynamic, "behaviors/rotate.geb")
        .unwrap();
    let speed = BgValue::Vec3([0., 37., 0.]);
    assert!(world.bg_set_var(dynamic, "speed", speed.clone()));
    let delay_node = world.spawn_gameplay_object(
        "Behavior delay probe",
        "cube",
        glam::Mat4::from_translation(Vec3::new(92., 8., 4.)),
        None,
    );
    assert_ne!(delay_node, 0);
    let delay_id = world
        .simulation_register_entity(
            delay_node,
            SimulationEntityKind::Dynamic,
            SimulationProfile::default(),
        )
        .unwrap();
    world
        .attach_behavior(delay_node, "behaviors/demo.geb")
        .unwrap();
    world.update(0.);
    let before_behavior = world.capture_save("before Behavior detach").unwrap();
    let delay_before = before_behavior
        .runtime
        .bg
        .iter()
        .find(|p| p.entity == delay_node)
        .unwrap();
    assert!(delay_before.rt.started);
    assert_eq!(delay_before.rt.pending.len(), 1);
    let remaining = delay_before.rt.pending[0].0 - before_behavior.runtime.play_time_s;
    assert!(remaining > 0.);
    let delay_pose = world.world_transform_of(delay_node).unwrap();
    let dynamic_pose = world.world_transform_of(dynamic).unwrap();
    world.simulation_request_behavior(a, false, 10).unwrap();
    world
        .simulation_request_behavior(delay_id, false, 10)
        .unwrap();
    assert!(world.simulation_behavior_pending(a));
    assert!(world
        .attach_behavior(dynamic, "behaviors/demo.geb")
        .is_err());
    assert!(!world
        .capture_save("pending Behavior")
        .unwrap()
        .runtime
        .alife
        .unwrap()
        .queued_representations
        .is_empty());
    world.update(0.);
    for (node, id) in [(dynamic, a), (delay_node, delay_id)] {
        assert!(world.simulation_behavior_suspended(id));
        assert!(!world.simulation_behavior_pending(id));
        assert!(!world.has_behavior(node));
    }
    assert!(world
        .extract(1.6, 60., 0.1, 1000.)
        .instances
        .iter()
        .any(|o| o.object_id == dynamic));
    world.update(0.02);
    assert_eq!(world.world_transform_of(delay_node), Some(delay_pose));
    assert_eq!(world.world_transform_of(dynamic), Some(dynamic_pose));
    // Refreshing component membership (e.g. toggling an unrelated component)
    // must not create a second runtime while A-Life owns the checkpoint.
    world.sync_object_components(dynamic);
    world.sync_object_components(delay_node);
    assert!(!world.has_behavior(dynamic) && !world.has_behavior(delay_node));
    let graph_uid=world.instances.iter().find(|o|o.id==dynamic).unwrap().behavior_graph[0];
    let path=world.behavior_graph_paths[&graph_uid].clone();
    world.load_behavior_graph(&path).unwrap();
    let mut incompatible=world.behavior_graphs[&graph_uid].clone();
    incompatible.name.push_str(" incompatible while suspended");
    assert!(world.store_behavior_graph(&path,&incompatible.to_geb_string().unwrap()).is_err());
    assert!(!world.has_behavior(dynamic));
    let detached_behavior = world.capture_save("detached Behavior").unwrap();
    assert!(detached_behavior
        .runtime
        .bg
        .iter()
        .all(|p| p.entity != dynamic && p.entity != delay_node));
    let mut invalid = SaveFile::from_yaml(&detached_behavior.to_yaml().unwrap()).unwrap();
    invalid
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .suspended_behavior
        .get_mut(&a)
        .unwrap()
        .graph_uid = 0;
    assert!(world.apply_save(&invalid).is_err());
    assert!(world.simulation_behavior_suspended(a));
    world
        .apply_save(&SaveFile::from_yaml(&detached_behavior.to_yaml().unwrap()).unwrap())
        .unwrap();
    assert!(world.simulation_behavior_suspended(a) && !world.has_behavior(dynamic));
    // Real local A* request lifecycle, separate from Behavior and global transit.
    use graphon_app::behavior_graph::{BgDetailedNavPathResult, BgHost, BgNavPathResult};
    let async_navigation = world.behavior_async_navigation;
    world.behavior_async_navigation = false;
    let nav_from = Vec3::new(96., 0., 0.);
    let nav_to = Vec3::new(100., 0., 0.);
    assert!(matches!(
        BgHost::nav_path_request(&mut world, physical, 901, 1, nav_from, nav_to),
        BgNavPathResult::Pending
    ));
    world.update(0.);
    assert!(
        matches!(BgHost::nav_path_request(&mut world,physical,901,1,nav_from,nav_to),BgNavPathResult::Ready(Some((points,_))) if !points.is_empty())
    );
    assert!(matches!(
        BgHost::nav_path_request(&mut world, physical, 901, 2, nav_from, nav_to),
        BgNavPathResult::Pending
    ));
    world.update(0.);
    assert!(matches!(
        BgHost::nav_path_request_detailed(&mut world, physical, 901, 3, nav_from, nav_to),
        BgDetailedNavPathResult::Pending
    ));
    assert_eq!(world.simulation_local_navigation_work(b), Some((1, 0, 1)));
    world.simulation_request_navigation(b, false, 10).unwrap();
    assert!(world.simulation_navigation_pending(b));
    world.update(0.);
    assert!(world.simulation_navigation_suspended(b));
    assert!(!world.simulation_navigation_pending(b));
    assert_eq!(world.simulation_local_navigation_work(b), Some((0, 0, 0)));
    for _ in 0..3 {
        assert!(matches!(
            BgHost::nav_path_request(&mut world, physical, 901, 2, nav_from, nav_to),
            BgNavPathResult::Pending
        ));
        assert!(matches!(
            BgHost::nav_path_request_detailed(&mut world, physical, 901, 3, nav_from, nav_to),
            BgDetailedNavPathResult::Pending
        ));
        world.update(0.);
        assert_eq!(world.simulation_local_navigation_work(b), Some((0, 0, 0)));
    }
    assert!(world.simulation_physics_body(b));
    world.behavior_async_navigation = async_navigation;
    // Exercise a real fixed-update FindTarget sensor without removing Behavior.
    let sensor_node = world.spawn_gameplay_object(
        "perception probe",
        "cube",
        glam::Mat4::from_translation(Vec3::new(102., 8., 8.)),
        None,
    );
    assert_ne!(sensor_node, 0);
    let sensor_id = world
        .simulation_register_entity(
            sensor_node,
            SimulationEntityKind::Dynamic,
            SimulationProfile::default(),
        )
        .unwrap();
    world
        .attach_behavior(sensor_node, "behaviors/ai_demo/guard.geb")
        .unwrap();
    world.update(0.05);
    let sensor_before = world.capture_save("active sensor").unwrap();
    let sensor_runtime = sensor_before
        .runtime
        .bg
        .iter()
        .find(|p| p.entity == sensor_node)
        .unwrap();
    assert!(sensor_runtime.rt.locals.iter().any(|l| l.node == 2));
    assert!(BgHost::perception_enabled(&world, sensor_node));
    world
        .simulation_request_perception(sensor_id, false, 10)
        .unwrap();
    assert!(world.simulation_perception_pending(sensor_id));
    world.update(0.05);
    assert!(world.simulation_perception_suspended(sensor_id));
    assert!(!world.simulation_perception_pending(sensor_id));
    assert!(!BgHost::perception_enabled(&world, sensor_node));
    assert!(world.has_behavior(sensor_node));
    assert!(world
        .extract(1.6, 60., 0.1, 1000.)
        .instances
        .iter()
        .any(|o| o.object_id == sensor_node));
    let sensor_detached = world.capture_save("detached sensor").unwrap();
    let sensor_runtime = sensor_detached
        .runtime
        .bg
        .iter()
        .find(|p| p.entity == sensor_node)
        .unwrap();
    assert!(!sensor_runtime.rt.locals.iter().any(|l| l.node == 2));
    let mut invalid = SaveFile::from_yaml(&sensor_detached.to_yaml().unwrap()).unwrap();
    invalid
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .suspended_perception
        .insert(sensor_id, physical);
    assert!(world.apply_save(&invalid).is_err());
    assert!(world.simulation_perception_suspended(sensor_id));
    world
        .apply_save(&SaveFile::from_yaml(&sensor_detached.to_yaml().unwrap()).unwrap())
        .unwrap();
    assert!(!BgHost::perception_enabled(&world, sensor_node));
    // Real physics resource removal, with node and persistent ID intact.
    // Render detachment does not disable gameplay or remove the physics body.
    let render_before = world.extract(1.6, 60., 0.1, 1000.);
    let draw = render_before
        .instances
        .iter()
        .find(|o| o.object_id == physical)
        .unwrap();
    let saved_lod = draw.lod_override;
    let saved_shadows = draw.cast_shadows;
    let saved_transparency = draw.transparent;
    assert!(world.simulation_physics_body(b));
    world.simulation_request_rendering(b, false, 10).unwrap();
    assert!(world.simulation_rendering_pending(b));
    assert!(world.simulation_request_rendering(b, true, 10).is_err());
    let pending = world
        .capture_save("pending render")
        .unwrap()
        .to_yaml()
        .unwrap();
    let mut stale = SaveFile::from_yaml(&pending).unwrap();
    stale.runtime.alife.as_mut().unwrap().queued_representations[0].generation ^= 1;
    let serial = world.scene_serial;
    assert!(world.apply_save(&stale).is_err());
    assert_eq!(world.scene_serial, serial);
    assert!(world.simulation_rendering_pending(b));
    let mut failed = SaveFile::from_yaml(&pending).unwrap();
    let failed_state = failed.runtime.alife.as_mut().unwrap();
    let request = &failed_state.queued_representations[0];
    failed_state
        .failed_representations
        .push(graphon_simulation::RepresentationFailure {
            entity: request.entity,
            channel: request.channel,
            generation: request.generation,
            operation: graphon_simulation::SubsystemOperation::Detach,
            reason: "render adapter busy".into(),
        });
    assert!(
        world.apply_save(&failed).is_err(),
        "pending and failed conflict"
    );
    assert_eq!(world.scene_serial, serial);
    failed
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .queued_representations
        .clear();
    world
        .apply_save(&SaveFile::from_yaml(&failed.to_yaml().unwrap()).unwrap())
        .unwrap();
    world.update(0.);
    assert!(!world.simulation_rendering_pending(b));
    assert!(!world.simulation_rendering_suspended(b));
    assert!(matches!(
        world.simulation_representation_transition(
            b,
            graphon_simulation::SimulationChannel::Rendering
        ),
        Some(graphon_simulation::RepresentationTransition::Failed {
            operation: graphon_simulation::SubsystemOperation::Detach,
            reason: "render adapter busy"
        })
    ));
    assert_eq!(
        world
            .capture_save("failed render")
            .unwrap()
            .runtime
            .alife
            .unwrap()
            .failed_representations,
        failed.runtime.alife.unwrap().failed_representations
    );
    println!("SIMULATION_FAILED_TRANSITION_SAVE PASS");
    world
        .apply_save(&SaveFile::from_yaml(&pending).unwrap())
        .unwrap();
    assert_ne!(world.scene_serial, serial);
    assert!(world.simulation_rendering_pending(b));
    println!("SIMULATION_PENDING_QUEUE_SAVE PASS");
    world.update(0.);
    assert!(world.simulation_rendering_suspended(b));
    assert!(!world.simulation_rendering_pending(b));
    assert!(world.simulation_physics_body(b));
    assert!(
        world
            .instances
            .iter()
            .find(|o| o.id == physical)
            .unwrap()
            .enabled
    );
    assert!(!world
        .extract(1.6, 60., 0.1, 1000.)
        .instances
        .iter()
        .any(|o| o.object_id == physical));
    let physical_pose = world.world_transform_of(physical).unwrap();
    let body_before = world.capture_save("before suspension").unwrap();
    let before_body = body_before
        .runtime
        .physics
        .iter()
        .find(|p| p.entity == physical)
        .unwrap();
    let body_count = world.physics_body_count();
    assert!(world.simulation_physics_body(b));
    world.simulation_request_physics(b, false, 10).unwrap();
    assert!(world.simulation_physics_pending(b));
    assert!(world.simulation_request_physics(b, false, 10).is_err());
    assert!(!world
        .capture_save("pending physics")
        .unwrap()
        .runtime
        .alife
        .unwrap()
        .queued_representations
        .is_empty());
    world.update(0.0);
    assert!(!world.simulation_physics_pending(b));
    assert!(world.simulation_physics_suspended(b));
    assert!(!world.simulation_physics_body(b));
    assert_eq!(world.physics_body_count() + 1, body_count);
    assert_eq!(world.world_transform_of(physical), Some(physical_pose));
    assert!(
        world
            .instances
            .iter()
            .find(|o| o.id == physical)
            .unwrap()
            .enabled
    );
    assert_eq!(
        world
            .simulation_object(b)
            .unwrap()
            .lifecycle()
            .representation(),
        RepresentationPhase::Attached
    );
    // Register a second actual skin in region 3, using the preloaded mesh.
    let source = world
        .instances
        .iter()
        .find(|o| o.id == fox_uid)
        .unwrap()
        .instance
        .mesh;
    let mesh = world.meshes.name_of(source).to_string();
    let fox_node = world.spawn_gameplay_object(
        "animation probe",
        &mesh,
        glam::Mat4::from_scale_rotation_translation(
            Vec3::splat(0.01),
            glam::Quat::IDENTITY,
            Vec3::new(95., 1., 8.),
        ),
        None,
    );
    assert_ne!(fox_node, 0);
    let fox_id = world
        .simulation_register_entity(
            fox_node,
            SimulationEntityKind::Dynamic,
            SimulationProfile::default(),
        )
        .unwrap();
    let fox_index = world
        .instances
        .iter()
        .position(|o| o.id == fox_node)
        .unwrap();
    let clip = world
        .meshes
        .skin_of(source)
        .unwrap()
        .clips
        .iter()
        .position(|c| c.name == "Run")
        .unwrap();
    let controller = &mut world
        .animators
        .iter_mut()
        .find(|a| a.instance == fox_index)
        .unwrap()
        .controller;
    controller.stop_all(0.);
    controller.play_on(0, clip, 0.);
    controller
        .layer_mut(0)
        .unwrap()
        .controller
        .set_time(clip, 0.2);
    world.update(0.);
    let fox_transform = world.world_transform_of(fox_node).unwrap();
    let snapshot = world.extract(1.6, 60., 0.1, 1000.);
    let draw = snapshot
        .instances
        .iter()
        .find(|o| o.object_id == fox_node)
        .expect("animated draw");
    let count = world.meshes.skin_of(source).unwrap().skeleton.num_joints();
    let base = draw.skin_base as usize;
    let animated_palette = snapshot.skin_palette[base..base + count].to_vec();
    world
        .simulation_request_animation(fox_id, false, 10)
        .unwrap();
    assert!(world.simulation_animation_pending(fox_id));
    world.update(0.);
    assert!(world.simulation_animation_suspended(fox_id));
    assert!(!world.simulation_animation_pending(fox_id));
    assert!(world.animators.iter().all(|a| a.instance != fox_index));
    let detached = world.capture_save("detached physics").unwrap();
    let frozen = detached
        .runtime
        .alife
        .as_ref()
        .unwrap()
        .suspended_animation
        .get(&fox_id)
        .unwrap()
        .clone();
    assert_eq!(frozen.palette.len(), count);
    assert_eq!(frozen.time, 0.2);
    assert_eq!(world.world_transform_of(fox_node), Some(fox_transform));
    let frozen_snapshot = world.extract(1.6, 60., 0.1, 1000.);
    let draw = frozen_snapshot
        .instances
        .iter()
        .find(|o| o.object_id == fox_node)
        .expect("frozen draw");
    let base = draw.skin_base as usize;
    assert_eq!(
        frozen_snapshot.skin_palette[base..base + count],
        animated_palette
    );
    assert!(!detached
        .runtime
        .physics
        .iter()
        .any(|p| p.entity == physical));
    let detached_yaml = detached.to_yaml().unwrap();
    let mut invalid = SaveFile::from_yaml(&detached_yaml).unwrap();
    invalid
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .suspended_rendering
        .insert(b, dynamic);
    assert!(world.apply_save(&invalid).is_err());
    assert!(world.simulation_rendering_suspended(b));
    let mut invalid = SaveFile::from_yaml(&detached_yaml).unwrap();
    invalid
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .suspended_physics
        .get_mut(&b)
        .unwrap()
        .mass = -1.;
    assert!(world.apply_save(&invalid).is_err());
    assert!(world.simulation_physics_suspended(b) && !world.simulation_physics_body(b));
    world
        .apply_save(&SaveFile::from_yaml(&detached_yaml).unwrap())
        .unwrap();
    assert!(world.simulation_physics_suspended(b) && !world.simulation_physics_body(b));
    visit(&mut world, 0., 1);
    world.play_cam.pos = Vec3::new(-20., 7., 8.);
    world.play_cam.yaw = std::f32::consts::PI;
    for _ in 0..100 {
        world.update(0.1);
    }
    world.alife_validate_residency().unwrap();
    println!(
        "ALIFE_RETURN region2={:?} region3={:?}",
        state(&world, 2),
        state(&world, 3)
    );
    assert_eq!(
        state(&world, 3),
        ResidencyState::Unloaded,
        "factory failed to unload"
    );
    assert_eq!(
        state(&world, 2),
        ResidencyState::Unloaded,
        "market failed to unload"
    );
    check_nameplates(&world);
    assert!(world
        .alife_nameplates(world.play_cam.pos, 1000., 256)
        .iter()
        .all(|p| p.region == region(1)));
    for id in [a, b] {
        assert_eq!(
            world
                .simulation_object(id)
                .unwrap()
                .lifecycle()
                .representation(),
            RepresentationPhase::Absent
        );
    }
    assert!(world.world_transform_of(dynamic).is_none());
    assert!(world.world_transform_of(physical).is_none());
    if let Some((backend, emitter)) = audio_probe.as_mut() {
        let key = world.audio_source_voice_key(*emitter);
        let name = key.as_str();
        world.simulation_process_audio(backend);
        backend.update_with_delta(&world.audio_frame(), 0.25);
        assert!(backend.voice_status(name).is_none());
    }
    assert!(!world.remove_gameplay_object(physical));
    assert_eq!(world.simulation_object_for_node(physical), Some(b));
    // Round-trip the dormant mixed region, then use the real streaming loader.
    let dormant = world.capture_save("mixed dormant").unwrap();
    world
        .apply_save(&SaveFile::from_yaml(&dormant.to_yaml().unwrap()).unwrap())
        .unwrap();
    visit(&mut world, 96., 3);
    assert_eq!(
        world.simulation_object_for_node(800201),
        Some(authored_primary)
    );
    assert_eq!(
        world.simulation_object_for_node(800403),
        Some(authored_streamed)
    );
    assert_eq!(
        world
            .simulation_object(authored_streamed)
            .unwrap()
            .lifecycle()
            .representation(),
        RepresentationPhase::Attached
    );
    println!("SIMULATION_AUTHORED_REGISTRY PASS");
    assert_eq!(world.simulation_object_for_node(fox_node), Some(fox_id));
    assert!(world.simulation_animation_suspended(fox_id));
    let index = world
        .instances
        .iter()
        .position(|o| o.id == fox_node)
        .unwrap();
    assert!(world.animators.iter().all(|a| a.instance != index));
    let snapshot = world.extract(1.6, 60., 0.1, 1000.);
    let draw = snapshot
        .instances
        .iter()
        .find(|o| o.object_id == fox_node)
        .unwrap();
    let base = draw.skin_base as usize;
    assert_eq!(snapshot.skin_palette[base..base + count], animated_palette);
    world
        .simulation_request_animation(fox_id, true, 10)
        .unwrap();
    world.update(0.);
    assert!(!world.simulation_animation_suspended(fox_id));
    let animator = world
        .animators
        .iter()
        .find(|a| a.instance == index)
        .unwrap();
    assert_eq!(
        animator.controller.layers()[0].controller.active_clips()[0].time,
        frozen.time
    );
    assert!(world.remove_gameplay_object(fox_node));
    println!("SIMULATION_INDEPENDENT_ANIMATION PASS");
    assert!(world.simulation_rendering_suspended(b));
    assert!(!world
        .extract(1.6, 60., 0.1, 1000.)
        .instances
        .iter()
        .any(|o| o.object_id == physical));
    assert!(
        world
            .instances
            .iter()
            .find(|o| o.id == physical)
            .unwrap()
            .enabled
    );
    world.simulation_request_rendering(b, true, 10).unwrap();
    world.update(0.);
    assert!(!world.simulation_rendering_suspended(b));
    assert!(!world.simulation_rendering_pending(b));
    assert!(world.simulation_physics_suspended(b) && !world.simulation_physics_body(b));
    let render_after = world.extract(1.6, 60., 0.1, 1000.);
    let draw = render_after
        .instances
        .iter()
        .find(|o| o.object_id == physical)
        .expect("reattached draw");
    assert_eq!(draw.lod_override, saved_lod);
    assert_eq!(draw.cast_shadows, saved_shadows);
    assert_eq!(draw.transparent, saved_transparency);
    println!("SIMULATION_INDEPENDENT_RENDERING PASS");
    assert!(world.simulation_physics_suspended(b) && !world.simulation_physics_body(b));
    assert_eq!(world.simulation_object_for_node(physical), Some(b));
    world.simulation_request_physics(b, true, 10).unwrap();
    world.update(0.0);
    assert!(!world.simulation_physics_pending(b));
    assert!(!world.simulation_physics_suspended(b) && world.simulation_physics_body(b));
    let resumed = world.capture_save("resumed physics").unwrap();
    let resumed_body = resumed
        .runtime
        .physics
        .iter()
        .find(|p| p.entity == physical)
        .unwrap();
    assert_eq!(resumed_body.lin, before_body.lin);
    assert_eq!(resumed_body.ang, before_body.ang);
    assert!(world
        .instances
        .iter()
        .find(|o| o.id == physical)
        .unwrap()
        .physics
        .is_some());
    println!("SIMULATION_INDEPENDENT_PHYSICS PASS");
    // Neither graph ticks while its region is dormant or immediately reloaded.
    assert!(world.simulation_behavior_suspended(a) && !world.has_behavior(dynamic));
    assert!(world.simulation_behavior_suspended(delay_id) && !world.has_behavior(delay_node));
    assert_eq!(world.world_transform_of(delay_node), Some(delay_pose));
    assert_eq!(world.world_transform_of(dynamic), Some(dynamic_pose));
    world.simulation_request_behavior(a, true, 10).unwrap();
    world
        .simulation_request_behavior(delay_id, true, 10)
        .unwrap();
    world.update(0.);
    assert!(world.has_behavior(dynamic) && !world.simulation_behavior_suspended(a));
    assert!(world.has_behavior(delay_node) && !world.simulation_behavior_suspended(delay_id));
    assert_eq!(world.bg_var(dynamic, "speed"), Some(speed));
    let resumed_behavior = world.capture_save("resumed Behavior").unwrap();
    let delay_after = resumed_behavior
        .runtime
        .bg
        .iter()
        .find(|p| p.entity == delay_node)
        .unwrap();
    assert!(delay_after.rt.started);
    assert_eq!(delay_after.rt.pending.len(), 1);
    assert!(
        (delay_after.rt.pending[0].0 - resumed_behavior.runtime.play_time_s - remaining).abs()
            < 0.0001
    );
    assert_eq!(world.world_transform_of(delay_node), Some(delay_pose));
    world.update(0.02);
    assert_ne!(world.world_transform_of(delay_node), Some(delay_pose));
    assert_ne!(world.world_transform_of(dynamic), Some(dynamic_pose));
    assert!(world.remove_gameplay_object(delay_node));
    println!("SIMULATION_INDEPENDENT_BEHAVIOR PASS");
    assert!(world.simulation_navigation_suspended(b));
    assert_eq!(world.simulation_local_navigation_work(b), Some((0, 0, 0)));
    let mut invalid = world.capture_save("invalid navigation").unwrap();
    invalid
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .suspended_navigation
        .insert(b, dynamic);
    assert!(world.apply_save(&invalid).is_err());
    assert!(world.simulation_navigation_suspended(b));
    world.behavior_async_navigation = false;
    assert!(matches!(
        BgHost::nav_path_request(&mut world, physical, 901, 2, nav_from, nav_to),
        BgNavPathResult::Pending
    ));
    assert_eq!(world.simulation_local_navigation_work(b), Some((0, 0, 0)));
    world.simulation_request_navigation(b, true, 10).unwrap();
    world.update(0.);
    assert!(!world.simulation_navigation_suspended(b));
    assert!(!world.simulation_navigation_pending(b));
    assert!(matches!(
        BgHost::nav_path_request_detailed(&mut world, physical, 901, 3, nav_from, nav_to),
        BgDetailedNavPathResult::Pending
    ));
    assert_eq!(world.simulation_local_navigation_work(b), Some((1, 0, 0)));
    world.update(0.);
    assert!(
        matches!(BgHost::nav_path_request_detailed(&mut world,physical,901,3,nav_from,nav_to),BgDetailedNavPathResult::Ready(Some(path)) if !path.points.is_empty())
    );
    world.behavior_async_navigation = async_navigation;
    println!("SIMULATION_INDEPENDENT_NAVIGATION PASS");
    assert_eq!(
        world.simulation_object_for_node(sensor_node),
        Some(sensor_id)
    );
    assert!(world.simulation_perception_suspended(sensor_id));
    assert!(!BgHost::perception_enabled(&world, sensor_node));
    assert!(world.has_behavior(sensor_node));
    let sensor_dormant = world.capture_save("reloaded sensor").unwrap();
    assert!(!sensor_dormant
        .runtime
        .bg
        .iter()
        .find(|p| p.entity == sensor_node)
        .unwrap()
        .rt
        .locals
        .iter()
        .any(|l| l.node == 2));
    world
        .simulation_request_perception(sensor_id, true, 10)
        .unwrap();
    world.update(0.05);
    assert!(!world.simulation_perception_suspended(sensor_id));
    assert!(!world.simulation_perception_pending(sensor_id));
    assert!(BgHost::perception_enabled(&world, sensor_node));
    let sensor_resumed = world.capture_save("resumed sensor").unwrap();
    assert!(sensor_resumed
        .runtime
        .bg
        .iter()
        .find(|p| p.entity == sensor_node)
        .unwrap()
        .rt
        .locals
        .iter()
        .any(|l| l.node == 2));
    assert!(world.remove_gameplay_object(sensor_node));
    println!("SIMULATION_INDEPENDENT_PERCEPTION PASS");
    if let Some((backend, emitter)) = audio_probe.as_mut() {
        let key = world.audio_source_voice_key(*emitter);
        let name = key.as_str();
        assert_eq!(world.simulation_object_for_node(dynamic), Some(a));
        assert!(world.simulation_audio_suspended(a));
        assert!(world
            .emitters
            .iter()
            .any(|e| e.id == *emitter && e.parent == Some(dynamic)));
        assert!(world.audio_frame().emitters.iter().any(|e| e.name == name));
        let mut invalid = world.capture_save("invalid audio probe").unwrap();
        invalid
            .runtime
            .alife
            .as_mut()
            .unwrap()
            .suspended_audio
            .insert(a, 0);
        assert!(world.apply_save(&invalid).is_err());
        assert!(world.simulation_audio_suspended(a));
        world.simulation_request_audio(a, true, 10).unwrap();
        world.update(0.);
        world.simulation_process_audio(backend);
        assert!(!world.simulation_audio_suspended(a));
        assert!(!world.simulation_audio_pending(a));
        let expected = &mixed.runtime.alife.as_ref().unwrap().suspended_loop_clocks[&a];
        let (actual, _, _) = backend.loop_progress(name, &expected.buffer).unwrap();
        assert!((actual - expected.cursor).abs() < 1e-6);
        println!("SIMULATION_AUDIO_REGION_CURSOR PASS");
        assert_eq!(backend.emitter_playing(name), Ok(true));
        assert!(world.audio_frame().emitters.iter().any(|e| e.name == name));
        backend.update(&world.audio_frame());
        assert_eq!(backend.emitter_playing(name), Ok(true));
        backend.detach_emitter(name).unwrap();
        println!("SIMULATION_INDEPENDENT_AUDIO PASS");
    }
    for (node, id) in [(dynamic, a), (physical, b)] {
        assert_eq!(world.simulation_object_for_node(node), Some(id));
        assert_eq!(
            world
                .simulation_object(id)
                .unwrap()
                .lifecycle()
                .representation(),
            RepresentationPhase::Attached
        );
        assert!(world.world_transform_of(node).is_some());
        assert!(world.remove_gameplay_object(node));
        assert_eq!(
            world.simulation_object(id).unwrap().lifecycle().existence(),
            PersistentLife::Removed
        );
        assert_eq!(world.simulation_object_for_node(node), None);
    }
    println!("SIMULATION_MIXED_REGISTRY PASS");
    // Exercise the existing player/vehicle portal path with two real nodes.
    // Use the fixture portal geometry, not runtime hard-coded IDs.
    let portal = graphon_alife::PortalId::new(11).unwrap();
    world.play_cam.pos = Vec3::new(20., 7., 8.);
    visit(&mut world, 48., 2);
    let vehicle = world.spawn_gameplay_object(
        "portal vehicle probe",
        "cube",
        glam::Mat4::from_translation(Vec3::new(20., 1., 0.)),
        None,
    );
    assert_ne!(vehicle, 0);
    let vehicle_id = world
        .simulation_register_entity(
            vehicle,
            SimulationEntityKind::Vehicle,
            SimulationProfile::default(),
        )
        .unwrap();
    let cargo = world.spawn_gameplay_object(
        "portal cargo probe",
        "cube",
        glam::Mat4::from_translation(Vec3::new(20., 2.5, 0.)),
        None,
    );
    assert_ne!(cargo, 0);
    let cargo_index = world.instances.iter().position(|o| o.id == cargo).unwrap();
    world.set_parent(cargo_index, Some(vehicle)).unwrap();
    let cargo_id = world
        .simulation_register_entity(
            cargo,
            SimulationEntityKind::Physical,
            SimulationProfile::default(),
        )
        .unwrap();
    let cargo_generation = world.simulation_object(cargo_id).unwrap().generation();
    let before = world.simulation_object(vehicle_id).unwrap().generation();
    assert_eq!(
        world
            .simulation_object(vehicle_id)
            .unwrap()
            .payload()
            .region,
        region(1)
    );
    world
        .alife_transition_player(portal, vehicle, 0, 1., 0.2, 0.2)
        .expect("registered vehicle portal transfer");
    let moved = world.simulation_object(vehicle_id).unwrap();
    assert_eq!(moved.payload().region, region(2));
    assert_eq!(moved.generation(), before + 1);
    assert_eq!(
        moved.lifecycle().representation(),
        RepresentationPhase::Attached
    );
    assert_eq!(world.simulation_object_for_node(vehicle), Some(vehicle_id));
    let pose = world.world_transform_of(vehicle).unwrap();
    assert!(pose.w_axis.truncate().distance(Vec3::new(28., 1., 0.)) < 2.);
    assert_eq!(moved.payload().transform, pose.to_cols_array());
    let child = world.simulation_object(cargo_id).unwrap();
    assert_eq!(child.payload().region, region(2));
    assert_eq!(child.generation(), cargo_generation + 1);
    assert_eq!(
        child.payload().transform,
        world.world_transform_of(cargo).unwrap().to_cols_array()
    );
    world.alife_validate_residency().unwrap();
    let saved = world.capture_save("portal transfer").unwrap();
    world
        .apply_save(&SaveFile::from_yaml(&saved.to_yaml().unwrap()).unwrap())
        .unwrap();
    assert_eq!(world.simulation_object_for_node(vehicle), Some(vehicle_id));
    assert_eq!(
        world
            .simulation_object(vehicle_id)
            .unwrap()
            .payload()
            .region,
        region(2)
    );
    assert_eq!(world.simulation_object_for_node(cargo), Some(cargo_id));
    assert_eq!(
        world.simulation_object(cargo_id).unwrap().payload().region,
        region(2)
    );
    world.alife_validate_residency().unwrap();
    println!("SIMULATION_PORTAL_REGISTRY PASS");
    // Synthetic authored levels on the fixture mesh, in memory only.
    // Run after the serialized portal test: do not persist synthetic geometry.
    use graphon_render::mesh::MeshLod;
    let mesh_index = world
        .instances
        .iter()
        .position(|o| o.id == vehicle)
        .unwrap();
    let mesh = world.instances[mesh_index].instance.mesh;
    let base = world.meshes.asset(mesh).cpu.clone();
    assert!(base.indices.len() >= 12);
    assert!(world
        .simulation_set_mesh_quality(vehicle_id, graphon_simulation::SimulationLod::Reduced)
        .is_err());
    let mut reduced = base.clone();
    reduced.indices.truncate(6);
    let mut abstract_mesh = base.clone();
    abstract_mesh.indices.truncate(3);
    assert!(std::sync::Arc::make_mut(&mut world.meshes).replace_full(
        mesh,
        base.clone(),
        None,
        None,
        None,
        Vec::new(),
        vec![
            MeshLod {
                name: "probe_lod1".into(),
                cpu: reduced,
                surfaces: Vec::new()
            },
            MeshLod {
                name: "probe_lod2".into(),
                cpu: abstract_mesh,
                surfaces: Vec::new()
            }
        ],
        Vec::new()
    ));
    world.instances[mesh_index].instance.lod_override = Some(0);
    world
        .simulation_set_mesh_quality(vehicle_id, graphon_simulation::SimulationLod::Reduced)
        .unwrap();
    assert_eq!(
        world
            .extract(1.6, 60., 0.1, 1000.)
            .instances
            .iter()
            .find(|o| o.object_id == vehicle)
            .unwrap()
            .lod_override,
        Some(1)
    );
    world
        .simulation_set_mesh_quality(vehicle_id, graphon_simulation::SimulationLod::Abstract)
        .unwrap();
    assert_eq!(
        world
            .extract(1.6, 60., 0.1, 1000.)
            .instances
            .iter()
            .find(|o| o.object_id == vehicle)
            .unwrap()
            .lod_override,
        Some(2)
    );
    assert_eq!(world.instances[mesh_index].instance.lod_override, Some(0));
    assert_eq!(
        world
            .extract(1.6, 60., 0.1, 1000.)
            .instances
            .iter()
            .find(|o| o.object_id == cargo)
            .unwrap()
            .lod_override,
        None
    );
    world
        .simulation_set_mesh_quality(vehicle_id, graphon_simulation::SimulationLod::Full)
        .unwrap();
    assert_eq!(
        world
            .extract(1.6, 60., 0.1, 1000.)
            .instances
            .iter()
            .find(|o| o.object_id == vehicle)
            .unwrap()
            .lod_override,
        Some(0)
    );
    world
        .simulation_set_mesh_quality(vehicle_id, graphon_simulation::SimulationLod::Reduced)
        .unwrap();
    assert!(std::sync::Arc::make_mut(&mut world.meshes).replace_full(
        mesh,
        base,
        None,
        None,
        None,
        Vec::new(),
        Vec::new(),
        Vec::new()
    ));
    assert_eq!(
        world
            .extract(1.6, 60., 0.1, 1000.)
            .instances
            .iter()
            .find(|o| o.object_id == vehicle)
            .unwrap()
            .lod_override,
        Some(0)
    );
    world
        .simulation_set_mesh_quality(vehicle_id, graphon_simulation::SimulationLod::Full)
        .unwrap();
    println!("SIMULATION_MESH_QUALITY PASS");
    // Opt-in camera policy uses the same geometry and independent submission gate.
    use graphon_simulation::SimulationLod as RenderLod;
    let base = world.meshes.asset(mesh).cpu.clone();
    let mut reduced = base.clone();
    reduced.indices.truncate(6);
    let mut coarse = base.clone();
    coarse.indices.truncate(3);
    assert!(std::sync::Arc::make_mut(&mut world.meshes).replace_full(
        mesh,
        base,
        None,
        None,
        None,
        Vec::new(),
        vec![
            MeshLod {
                name: "auto_lod1".into(),
                cpu: reduced,
                surfaces: Vec::new()
            },
            MeshLod {
                name: "auto_lod2".into(),
                cpu: coarse,
                surfaces: Vec::new()
            }
        ],
        Vec::new()
    ));
    world
        .simulation_set_auto_rendering(vehicle_id, true)
        .unwrap();
    let origin = world.world_transform_of(vehicle).unwrap().w_axis.truncate();
    world.play_cam_manual = true;
    for (distance, level, pin) in [
        (0.5, RenderLod::Full, Some(0)),
        (3.5, RenderLod::Reduced, Some(1)),
        (7., RenderLod::Abstract, Some(2)),
        (12., RenderLod::Strategic, None),
    ] {
        for _ in 0..5 {
            world.play_cam.pos = origin + Vec3::X * distance;
            world.update(0.1);
        }
        assert_eq!(
            world.simulation_auto_rendering_level(vehicle_id),
            Some(level),
            "auto distance {distance}"
        );
        let snapshot = world.extract(1.6, 60., 0.1, 1000.);
        let draw = snapshot.instances.iter().find(|o| o.object_id == vehicle);
        if level == RenderLod::Strategic {
            assert!(draw.is_none());
            assert!(world.simulation_rendering_suspended(vehicle_id));
        } else {
            assert_eq!(draw.unwrap().lod_override, pin);
        }
        assert!(snapshot.instances.iter().any(|o| o.object_id == cargo));
        assert_eq!(world.simulation_auto_rendering_level(cargo_id), None);
    }
    // Persist the real submission state, not the synthetic geometry.
    let saved = world.capture_save("auto strategic").unwrap();
    let yaml = saved.to_yaml().unwrap();
    let mut invalid = SaveFile::from_yaml(&yaml).unwrap();
    invalid
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .auto_rendering
        .insert(graphon_alife::AgentId::new(101).unwrap());
    assert!(world.apply_save(&invalid).is_err());
    assert!(world.simulation_rendering_suspended(vehicle_id));
    world
        .apply_save(&SaveFile::from_yaml(&yaml).unwrap())
        .unwrap();
    assert_eq!(
        world.simulation_auto_rendering_level(vehicle_id),
        Some(RenderLod::Strategic)
    );
    assert!(world.simulation_rendering_suspended(vehicle_id));
    for _ in 0..5 {
        world.play_cam.pos = origin + Vec3::X * 0.5;
        world.update(0.1);
    }
    assert_eq!(
        world.simulation_auto_rendering_level(vehicle_id),
        Some(RenderLod::Full)
    );
    assert!(!world.simulation_rendering_suspended(vehicle_id));
    assert!(world
        .extract(1.6, 60., 0.1, 1000.)
        .instances
        .iter()
        .any(|o| o.object_id == vehicle));
    // Reloaded cube has no authored lower levels. Never confirm a fake reduction.
    for _ in 0..5 {
        world.play_cam.pos = origin + Vec3::X * 3.5;
        world.update(0.1);
    }
    assert_eq!(
        world.simulation_auto_rendering_level(vehicle_id),
        Some(RenderLod::Full)
    );
    world
        .simulation_set_mesh_quality(vehicle_id, RenderLod::Full)
        .unwrap();
    assert_eq!(world.simulation_auto_rendering_level(vehicle_id), None);
    for _ in 0..5 {
        world.play_cam.pos = origin + Vec3::X * 12.;
        world.update(0.1);
    }
    assert!(!world.simulation_rendering_suspended(vehicle_id));
    println!("SIMULATION_AUTO_RENDERING PASS");
    // Authored single-view alpha-tested material, not a generated impostor.
    let proxy_uid = billboard_fixture.material_uid;
    let source_mesh = world
        .instances
        .iter()
        .find(|o| o.id == vehicle)
        .unwrap()
        .instance
        .mesh;
    let original_mat = world
        .instances
        .iter()
        .find(|o| o.id == vehicle)
        .unwrap()
        .instance
        .material_asset;
    assert!(world
        .simulation_set_billboard_material(vehicle_id, Some(0))
        .is_err());
    world
        .simulation_set_billboard_material(vehicle_id, Some(proxy_uid))
        .unwrap();
    world
        .simulation_set_mesh_quality(vehicle_id, RenderLod::Abstract)
        .unwrap();
    let origin = world.world_transform_of(vehicle).unwrap().w_axis.truncate();
    world.play_cam_manual = true;
    for offset in [Vec3::X * 7., Vec3::Z * 7., Vec3::Y * 7.] {
        world.play_cam.pos = origin + offset;
        let snapshot = world.extract(1.6, 60., 0.1, 1000.);
        let draw = snapshot
            .instances
            .iter()
            .find(|o| o.object_id == vehicle)
            .unwrap();
        assert_ne!(draw.mesh, source_mesh);
        assert_eq!(snapshot.meshes.asset(draw.mesh).cpu.indices.len(), 6);
        assert_eq!(draw.material.material_asset, proxy_uid);
        assert!(draw.material.texture > 1 && draw.material.alpha_cutoff > 0.);
        assert!(!draw.cast_shadows);
        let direction = (world.play_cam.pos - draw.model.w_axis.truncate()).normalize();
        assert!(draw.model.y_axis.truncate().normalize().dot(direction) > 0.999);
        assert_eq!(
            world
                .instances
                .iter()
                .find(|o| o.id == vehicle)
                .unwrap()
                .instance
                .mesh,
            source_mesh
        );
        assert_eq!(
            world
                .instances
                .iter()
                .find(|o| o.id == vehicle)
                .unwrap()
                .instance
                .material_asset,
            original_mat
        );
        assert_eq!(
            snapshot
                .instances
                .iter()
                .find(|o| o.object_id == cargo)
                .unwrap()
                .mesh,
            source_mesh
        );
    }
    let saved = world.capture_save("abstract billboard").unwrap();
    let yaml = saved.to_yaml().unwrap();
    let mut invalid = SaveFile::from_yaml(&yaml).unwrap();
    invalid
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .billboard_materials
        .insert(vehicle_id, 0);
    assert!(world.apply_save(&invalid).is_err());
    assert_eq!(
        world.simulation_billboard_material(vehicle_id),
        Some(proxy_uid)
    );
    world
        .apply_save(&SaveFile::from_yaml(&yaml).unwrap())
        .unwrap();
    assert_eq!(
        world.simulation_billboard_material(vehicle_id),
        Some(proxy_uid)
    );
    assert_eq!(
        world.simulation_mesh_quality(vehicle_id),
        Some(RenderLod::Abstract)
    );
    let snapshot = world.extract(1.6, 60., 0.1, 1000.);
    let draw = snapshot
        .instances
        .iter()
        .find(|o| o.object_id == vehicle)
        .unwrap();
    assert_eq!(snapshot.meshes.asset(draw.mesh).cpu.indices.len(), 6);
    assert_eq!(draw.material.material_asset, proxy_uid);
    world
        .simulation_set_mesh_quality(vehicle_id, RenderLod::Full)
        .unwrap();
    let source_mesh = world
        .instances
        .iter()
        .find(|o| o.id == vehicle)
        .unwrap()
        .instance
        .mesh;
    assert_eq!(
        world
            .extract(1.6, 60., 0.1, 1000.)
            .instances
            .iter()
            .find(|o| o.object_id == vehicle)
            .unwrap()
            .mesh,
        source_mesh
    );
    world
        .simulation_set_auto_rendering(vehicle_id, true)
        .unwrap();
    for _ in 0..5 {
        world.play_cam_manual = true;
        world.play_cam.pos = origin + Vec3::X * 7.;
        world.update(0.1);
    }
    assert_eq!(
        world.simulation_auto_rendering_level(vehicle_id),
        Some(RenderLod::Abstract)
    );
    let snapshot = world.extract(1.6, 60., 0.1, 1000.);
    assert_eq!(
        snapshot
            .meshes
            .asset(
                snapshot
                    .instances
                    .iter()
                    .find(|o| o.object_id == vehicle)
                    .unwrap()
                    .mesh
            )
            .cpu
            .indices
            .len(),
        6
    );
    world
        .simulation_set_billboard_material(vehicle_id, None)
        .unwrap();
    assert_eq!(world.simulation_billboard_material(vehicle_id), None);
    assert_eq!(
        world
            .extract(1.6, 60., 0.1, 1000.)
            .instances
            .iter()
            .find(|o| o.object_id == vehicle)
            .unwrap()
            .mesh,
        source_mesh
    );
    println!("SIMULATION_BILLBOARD PASS");
    let audio_budget = graphon_simulation::SubsystemBudget {
        max_pending: 8,
        max_in_flight: 2,
        max_attaches_per_frame: 1,
        max_detaches_per_frame: 2,
    };
    world
        .simulation_set_representation_budget(
            graphon_simulation::SimulationChannel::Audio,
            audio_budget,
        )
        .unwrap();
    let budget_save = world.capture_save("subsystem budgets").unwrap();
    let budget_yaml = budget_save.to_yaml().unwrap();
    let mut invalid_budget_save = SaveFile::from_yaml(&budget_yaml).unwrap();
    invalid_budget_save
        .runtime
        .alife
        .as_mut()
        .unwrap()
        .subsystem_budgets
        .get_mut(&graphon_simulation::SimulationChannel::Audio)
        .unwrap()
        .max_in_flight = 0;
    let epoch = world.simulation_representation_epoch().unwrap();
    assert!(world.apply_save(&invalid_budget_save).is_err());
    assert_eq!(world.simulation_representation_epoch(), Some(epoch));
    assert_eq!(
        world.simulation_representation_budget(graphon_simulation::SimulationChannel::Audio),
        Some(audio_budget)
    );
    world
        .apply_save(&SaveFile::from_yaml(&budget_yaml).unwrap())
        .unwrap();
    assert_eq!(
        world.simulation_representation_budget(graphon_simulation::SimulationChannel::Audio),
        Some(audio_budget)
    );
    assert_ne!(world.simulation_representation_epoch(), Some(epoch));
    println!("SIMULATION_REPRESENTATION_BUDGET_SAVE PASS");
    println!("ALIFE_SCENE_SMOKE PASS");
}
