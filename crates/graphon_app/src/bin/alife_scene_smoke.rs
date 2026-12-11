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
const SCENES: [(&str, f32); 3] = [
    ("alife_demo", 0.0),
    ("alife_demo_market", 48.0),
    ("alife_demo_factory", 96.0),
];
fn region(n: u64) -> RegionId {
    RegionId::new(n).unwrap()
}
fn bake() {
    let assets = AssetRegistry::scan(Path::new("assets"));
    for (name, x) in SCENES {
        let path = format!("assets/scenes/{name}.ges");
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
        let path = format!("assets/nav/{name}.genav");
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
fn check_nameplates(world: &World) {
    let snapshot = world.alife_debug_snapshot(None, 100).unwrap();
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
fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if std::env::args().any(|a| a == "--bake") {
        bake();
    }
    let assets = AssetRegistry::scan(Path::new("assets"));
    let project_path = Path::new("examples/alife_demo/project.gproj");
    let (project, err) = ProjectSettings::load(project_path);
    assert!(err.is_none(), "test project: {err:?}");
    assert!(project.alife.is_enabled());
    let path = "assets/scenes/alife_demo.ges";
    let scene = SceneData::load(path, &assets).expect("load camp");
    let mut world = World::from_scene_in(&scene, &assets);
    world.project = project;
    world.project_path = project_path.into();
    world.scene_path = path.into();
    assert!(world.navmesh.is_some(), "missing primary NavMesh");
    world.start_play();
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
    let save_path = Path::new("logs/builds/alife_scene_smoke.gesave");
    std::fs::create_dir_all(save_path.parent().unwrap()).expect("log directory");
    let save = world
        .capture_save("A-Life acceptance smoke")
        .expect("capture save");
    save.save_to_file(save_path).expect("write save");
    let before = world.alife_debug_snapshot(None, 100).unwrap();
    world
        .apply_save(&SaveFile::load(save_path).expect("read save"))
        .expect("restore save");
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
    println!("ALIFE_SCENE_SMOKE PASS");
}
