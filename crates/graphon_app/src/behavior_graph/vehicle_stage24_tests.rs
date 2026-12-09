//! Stage 23/24 end-to-end checks for the authored proving ground and the
//! real Jolt + Behavior FixedPre step, independent of render-frame cadence.

use super::{bg_registry, BehaviorGraph, BgHost, BgSchedule};
use crate::asset_ids::AssetRegistry;
use crate::input_map::{InputManager, InputMapAsset};
use crate::scene::{GesDocument, SceneData};
use crate::world::World;
use glam::Vec3;
use winit::keyboard::KeyCode;

const VEHICLE: u64 = 40;
const VEHICLE_GRAPH: u64 = 8100465171032472;

fn assets() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets")
}

fn load_course() -> SceneData {
    let source = std::fs::read_to_string(assets().join("scenes/vehicle_character_test.ges"))
        .expect("vehicle proving ground");
    SceneData::from_ges_str(&source, &AssetRegistry::empty())
        .expect("proving-ground scene must deserialize")
}

#[test]
fn stage23_vehicle_proving_ground_contains_all_drive_zones() {
    let scene_source =
        std::fs::read_to_string(assets().join("scenes/vehicle_character_test.ges")).unwrap();
    let scene: GesDocument = serde_yaml_ng::from_str(&scene_source).unwrap();
    let names: Vec<_> = scene.nodes.iter().map(|n| n.name.as_str()).collect();
    for label in [
        "Слалом 1",
        "Лежачий полицейский 1",
        "Пандус автомобильный",
        "Торможение — старт 40 м",
        "Торможение — стоп-линия",
        "Покрытие — сухой асфальт mu 0.95",
        "Покрытие — гравий mu 0.48",
        "Покрытие — мокрое mu 0.16",
        "Неровность — малая 0.15 м",
        "Неровность — большая 0.27 м",
        "Бордюр левый 0.30 м",
        "Бордюр правый 0.30 м",
        "Трамплин — короткий вылет",
        "Крутой подъём — 15 градусов",
        "Вывешивание — только левая колея",
        "Вывешивание — восстановление 4 контактов",
        "Поворот с виражом — поперечный уклон",
        "Высокая скорость — ровная прямая 145 м",
    ] {
        assert!(
            names.contains(&label),
            "missing proving-ground section: {label}"
        );
    }
    let addon: Vec<_> = scene
        .nodes
        .iter()
        .filter(|node| (200..=231).contains(&node.id))
        .collect();
    assert_eq!(addon.len(), 32, "stage 23 objects must have unique IDs");
    assert_eq!(
        addon.iter().filter(|n| n.physics.is_some()).count(),
        21,
        "drivable zones require static physical colliders, markers must not block tires"
    );
    for (name, friction) in [
        ("Покрытие — сухой асфальт mu 0.95", 0.95_f32),
        ("Покрытие — гравий mu 0.48", 0.48),
        ("Покрытие — мокрое mu 0.16", 0.16),
    ] {
        let surface = scene.nodes.iter().find(|node| node.name == name).unwrap();
        let authored = surface.physics.as_ref().unwrap();
        assert_eq!(authored.friction, Some(friction));
    }
    // Preserve Character ↔ Vehicle possession and their existing cameras.
    let car = scene.nodes.iter().find(|n| n.id == VEHICLE).unwrap();
    assert!(car
        .behavior_graph
        .iter()
        .any(|b| b.path == "behaviors/vehicle_possession.geb"));
    assert_eq!(
        car.children
            .iter()
            .filter(
                |n| n.mesh.is_some() && n.tags.iter().any(|tag| tag.starts_with("vehicle.wheel."))
            )
            .count(),
        4,
        "four tagged wheel meshes; equipment meshes are not wheels"
    );
    let character = scene.nodes.iter().find(|n| n.id == 10).unwrap();
    assert!(character
        .behavior_graph
        .iter()
        .any(|b| b.path == "behaviors/fps_controller.geb"));
    assert!(character
        .children
        .iter()
        .any(|child| child.camera.as_ref().is_some_and(|cam| cam.active)));
    assert!(car
        .children
        .iter()
        .any(|n| n.id == 1001 && n.camera.is_some()));
    assert!(scene.nodes.iter().any(|n| n.id == 1000));
}

#[test]
fn proving_ground_has_four_distinct_drivable_vehicles() {
    use graphon_behavior::{vehicle_config::VehicleConfig, BgParamValue, BgValue};
    use std::collections::HashSet;

    let root = assets();
    let scene_source =
        std::fs::read_to_string(root.join("scenes/vehicle_character_test.ges")).unwrap();
    let scene: GesDocument = serde_yaml_ng::from_str(&scene_source).unwrap();

    fn collect_ids(node: &crate::scene::GesNode, seen: &mut HashSet<u64>) {
        assert!(seen.insert(node.id), "duplicate scene entity {}", node.id);
        for child in &node.children {
            collect_ids(child, seen);
        }
    }

    let mut ids = HashSet::new();
    for node in &scene.nodes {
        collect_ids(node, &mut ids);
    }

    let vehicles: Vec<_> = scene
        .nodes
        .iter()
        .filter(|node| node.tags.iter().any(|tag| tag == "vehicle"))
        .collect();
    assert_eq!(
        vehicles.len(),
        4,
        "test track should contain four usable cars"
    );

    for (id, asset, mass, drive) in [
        (40, "vehicle_test.gevc", 25.0_f32, 2.0_f32),
        (300, "vehicle_sport.gevc", 38.0, 2.0),
        (301, "vehicle_offroad.gevc", 60.0, 2.0),
        (302, "vehicle_compact.gevc", 18.0, 0.0),
    ] {
        let car = vehicles.iter().find(|car| car.id == id).unwrap();
        assert!(car.physics.is_some(), "car {id} needs a chassis collider");
        for behavior in ["vehicle_controller.geb", "vehicle_possession.geb"] {
            assert!(car
                .behavior_graph
                .iter()
                .any(|graph| graph.path.ends_with(behavior)));
        }
        let expected_path = format!("vehicle_configs/{asset}");
        if id != 40 {
            assert!(matches!(
                car.script_params.get("vehicle_config"),
                Some(BgValue::Str(value)) if value == &expected_path
            ));
        }
        for wheel_tag in [
            "vehicle.wheel.lf",
            "vehicle.wheel.rf",
            "vehicle.wheel.lr",
            "vehicle.wheel.rr",
        ] {
            assert_eq!(
                car.children
                    .iter()
                    .filter(|child| child.tags.iter().any(|tag| tag == wheel_tag))
                    .count(),
                1,
                "car {id}: missing or duplicate {wheel_tag}"
            );
        }
        assert_eq!(
            car.children
                .iter()
                .filter(|child| child.camera.is_some()
                    && child.tags.iter().any(|tag| tag == "vehicle.camera"))
                .count(),
            1,
            "car {id} must have its own chase camera"
        );

        let source = std::fs::read_to_string(root.join("vehicle_configs").join(asset)).unwrap();
        let config = VehicleConfig::parse(&source).unwrap();
        assert_eq!(config.mass_kg, mass, "car {id} mass mismatch");
        assert!(matches!(
            config.parameters.get("drivetrain.layout"),
            Some(BgParamValue::F32(layout)) if (layout - drive).abs() < 0.01
        ));
        let mounts = std::array::from_fn(|index| {
            let suffix = ["lf", "rf", "lr", "rr"][index];
            match config
                .parameters
                .get(&format!("wheel_{suffix}.local_position"))
            {
                Some(BgParamValue::Vec3(pos)) => *pos,
                _ => panic!("missing wheel_{suffix}.local_position for car {id}"),
            }
        });
        config.check_wheel_geometry(mounts).unwrap();
    }
}

fn run_vehicle_for_render_fps(render_fps: u32) -> (Vec3, Vec3) {
    let scene = load_course();
    let source =
        std::fs::read_to_string(assets().join("behaviors/vehicle_controller.geb")).unwrap();
    let graph = BehaviorGraph::from_geb_str(&source).unwrap();
    assert_eq!(
        graph.compile(&bg_registry()).unwrap().schedule,
        BgSchedule::FixedPre
    );
    let map_source = std::fs::read_to_string(assets().join("input/vehicle_test.geim")).unwrap();
    let mut input = InputManager::new(InputMapAsset::from_geim_str(&map_source).unwrap());
    input.set_key(KeyCode::ArrowUp, true);
    let mut world = World::from_scene(&scene);
    world.behavior_graphs.insert(VEHICLE_GRAPH, graph);
    let vehicle = world
        .instances
        .iter_mut()
        .find(|entity| entity.id == VEHICLE)
        .unwrap();
    vehicle.behavior_graph.clear();
    vehicle.behavior_graph.push(VEHICLE_GRAPH);
    world.start_play();
    assert!(world.add_tag(VEHICLE, "vehicle.occupied"));
    let starting = BgHost::physics_body_state(&world, VEHICLE)
        .unwrap()
        .position;

    // 1.5 simulated seconds at 30, 60 and 120 render FPS, with the same
    // 1/60 s physics timestep. FixedPre input remains continuously held.
    let frame_dt = 1.0 / render_fps as f32;
    for _ in 0..(render_fps * 3 / 2) {
        world.play_update(input.state(), frame_dt);
        world.update(frame_dt);
        input.end_frame();
    }
    let body = BgHost::physics_body_state(&world, VEHICLE).unwrap();
    assert!(body.position.is_finite() && body.linear_velocity.is_finite());
    assert!(
        body.position.z < starting.z - 0.25,
        "vehicle failed to move forward"
    );
    let result = (body.position, body.linear_velocity);
    world.stop_play();
    result
}

#[test]
fn stage24_real_play_fixed_physics_matches_30_60_120_render_fps() {
    let reference = run_vehicle_for_render_fps(60);
    let repeated = run_vehicle_for_render_fps(60);
    assert!((reference.0 - repeated.0).length() < 0.001);
    assert!((reference.1 - repeated.1).length() < 0.001);
    for fps in [30, 120] {
        let actual = run_vehicle_for_render_fps(fps);
        assert!(
            (actual.0 - reference.0).length() < 0.15,
            "render {fps} FPS changed vehicle position: reference={:?} actual={:?}",
            reference.0,
            actual.0,
        );
        assert!(
            (actual.1 - reference.1).length() < 0.20,
            "render {fps} FPS changed vehicle velocity: reference={:?} actual={:?}",
            reference.1,
            actual.1,
        );
    }
}

#[test]
fn vehicle_chase_camera_accepts_mouse_after_possession() {
    let root = assets();
    let registry = AssetRegistry::scan(&root);
    let source = std::fs::read_to_string(root.join("scenes/vehicle_character_test.ges")).unwrap();
    let mut scene = SceneData::from_ges_str(&source, &registry).unwrap();
    // Cargo tests run from the crate directory. Resolve the authored graph
    // references against the repository assets without changing process CWD.
    for path in scene
        .objects
        .iter_mut()
        .flat_map(|object| &mut object.behavior_graph)
        .chain(
            scene
                .cameras
                .iter_mut()
                .flat_map(|camera| &mut camera.behavior_graph),
        )
    {
        *path = root
            .join(path.strip_prefix("assets/").unwrap_or(path))
            .to_string_lossy()
            .into_owned();
    }
    let mut world = World::from_scene(&scene);
    let player = world
        .instances
        .iter_mut()
        .find(|object| object.id == 10)
        .unwrap();
    player.local.w_axis = Vec3::new(-7.0, 1.2, 24.0).extend(1.0);
    player.instance.transform = player.local;
    world.recompute_hierarchy();
    world.start_play();

    let map = std::fs::read_to_string(root.join("input/vehicle_test.geim")).unwrap();
    let mut input = InputManager::new(InputMapAsset::from_geim_str(&map).unwrap());
    let tick = |world: &mut World, input: &mut InputManager| {
        let dt = 1.0 / 60.0;
        world.play_update(input.state(), dt);
        world.update(dt);
        input.end_frame();
    };
    for _ in 0..105 {
        tick(&mut world, &mut input);
    }
    input.set_key(KeyCode::KeyE, true);
    tick(&mut world, &mut input);
    input.set_key(KeyCode::KeyE, false);

    const CHASE_CAMERA: u64 = 1001;
    assert_eq!(BgHost::active_camera(&world), CHASE_CAMERA);
    assert_eq!(BgHost::entity_parent(&world, CHASE_CAMERA), Some(VEHICLE));
    let eye = |world: &World| BgHost::camera_pose(world, CHASE_CAMERA).unwrap().0;
    let initial_eye = eye(&world);
    input.state_mut().look = (180.0, -60.0);
    tick(&mut world, &mut input);
    for _ in 0..30 {
        tick(&mut world, &mut input);
    }
    let orbited_eye = eye(&world);
    assert!(
        orbited_eye.is_finite() && orbited_eye.x < initial_eye.x - 0.5,
        "inverted horizontal orbit should move the chase camera left"
    );

    for _ in 0..150 {
        tick(&mut world, &mut input);
    }
    let held_eye = eye(&world);
    assert!(held_eye.distance(orbited_eye) < 0.3);
    let initial_car = BgHost::physics_body_state(&world, VEHICLE)
        .unwrap()
        .position;
    let delta = Vec3::new(0.0, 5.0, 0.0);
    assert!(BgHost::teleport(
        &mut world,
        VEHICLE,
        initial_car + delta,
        true
    ));
    for _ in 0..3 {
        tick(&mut world, &mut input);
    }
    let car_delta = BgHost::physics_body_state(&world, VEHICLE)
        .unwrap()
        .position
        - initial_car;
    assert!((eye(&world) - held_eye).abs_diff_eq(car_delta, 0.4));
}
