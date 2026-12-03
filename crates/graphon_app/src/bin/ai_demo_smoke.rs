//! Сквозная проверка карты `assets/scenes/ai_demo.ges`: канонические графы,
//! сохранённый навмеш и несколько секунд Play с измеримым поведением ИИ.
//!
//! Прогон: `cargo run -p graphon_app --bin ai_demo_smoke` из корня репо.
//! Перезапись только ассетов этой демонстрации: `-- --bake`.

use std::path::{Path, PathBuf};

use glam::Vec3;
use graphon_app::asset_ids::{ensure_uid, AssetRegistry, MetaKind};
use graphon_app::behavior_graph::{bg_registry, load_geb_str};
use graphon_app::nav::NavBakeConfig;
use graphon_app::scene::SceneData;
use graphon_app::world::World;

const GRAPHS: &[&str] = &[
    "behaviors/ai_demo/player_health.geb",
    "behaviors/ai_demo/patrol.geb",
    "behaviors/ai_demo/guard.geb",
    "behaviors/ai_demo/chaser.geb",
    "behaviors/ai_demo/squad_leader.geb",
    "behaviors/ai_demo/squad_member.geb",
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("корень репозитория")
}

fn position(world: &World, id: u64) -> Vec3 {
    world
        .instances
        .iter()
        .find(|o| o.id == id)
        .map(|o| o.instance.transform.w_axis.truncate())
        .unwrap_or_else(|| panic!("сущность {id} остаётся в мире"))
}

fn id(world: &World, name: &str) -> u64 {
    world
        .instances
        .iter()
        .find(|o| o.name == name)
        .unwrap_or_else(|| panic!("в сцене есть «{name}»"))
        .id
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let bake = std::env::args().any(|arg| arg == "--bake");
    let root = repo_root();
    // В отличие от тестов это отдельный процесс: фиксируем CWD, чтобы
    // World загружал .geb/.genav по тем же путям, что и редактор.
    std::env::set_current_dir(&root).expect("CWD репозитория");
    let assets = root.join("assets");
    let scene_path = assets.join("scenes/ai_demo.ges");
    let scene_path_str = scene_path.to_string_lossy().into_owned();
    let mut scene =
        SceneData::load(&scene_path_str, &AssetRegistry::empty()).expect("загрузка ai_demo");
    assert!(scene.warnings.is_empty(), "{:?}", scene.warnings);
    let (project, project_error) =
        graphon_app::project::ProjectSettings::load(&root.join("project.gproj"));
    assert!(project_error.is_none(), "{project_error:?}");
    let unknown = graphon_app::project::unknown_scene_tags(&scene, &project);
    assert!(unknown.is_empty(), "теги вне словаря: {unknown:?}");

    let mut referenced_graphs = std::collections::BTreeSet::new();
    for path in scene
        .objects
        .iter()
        .flat_map(|o| o.behavior_graph.iter())
        .chain(scene.cameras.iter().flat_map(|c| c.behavior_graph.iter()))
    {
        referenced_graphs.insert(
            path.strip_prefix("assets/")
                .unwrap_or(path.as_str())
                .to_string(),
        );
    }
    for expected in GRAPHS {
        assert!(
            referenced_graphs.contains(*expected),
            "сцена потеряла ссылку на {expected}"
        );
    }
    for rel in referenced_graphs {
        let path = assets.join(&rel);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{rel}: {e}"));
        let graph = load_geb_str(&text).unwrap_or_else(|e| panic!("{rel}: {e}"));
        graph
            .compile(&bg_registry())
            .unwrap_or_else(|e| panic!("{rel}: компиляция: {e}"));
        if rel == "behaviors/ai_demo/patrol.geb" {
            for (constant, get, move_to, entity) in [
                (25, 26, 13, 70),
                (27, 28, 14, 71),
                (29, 30, 15, 72),
                (31, 32, 16, 73),
            ] {
                let node = graph
                    .nodes
                    .iter()
                    .find(|node| node.id == constant)
                    .unwrap_or_else(|| panic!("patrol: нет constant-entity {constant}"));
                assert_eq!(node.kind, "constant-entity");
                assert_eq!(node.param_i64("value", 0), entity);
                for (from, to, to_port) in [(constant, get, 0), (get, move_to, 1)] {
                    assert!(
                        graph.edges.iter().any(|edge| {
                            edge.from_node == from
                                && edge.from_port == 0
                                && edge.to_node == to
                                && edge.to_port == to_port
                        }),
                        "patrol: нет связи {from} → {to}:{to_port}"
                    );
                }
            }
        }
        let canonical = graph.to_geb_string().expect("сериализация .geb");
        if bake && GRAPHS.contains(&rel.as_str()) {
            if canonical != text {
                std::fs::write(&path, canonical).unwrap_or_else(|e| panic!("{rel}: {e}"));
            }
        } else {
            assert_eq!(canonical, text, "{rel}: файл не в канонической форме");
        }
    }

    let mut world = World::from_scene(&scene);
    world.project = project;
    for (waypoint_id, name, expected) in [
        (70, "Waypoint A", [-12.0, 0.0, 8.0]),
        (71, "Waypoint B", [8.0, 0.0, -7.0]),
        (72, "Waypoint C", [-12.0, 0.0, 0.0]),
        (73, "Waypoint D", [-4.0, 0.0, 8.0]),
    ] {
        let waypoint = world
            .groups
            .iter()
            .find(|group| group.id == waypoint_id)
            .unwrap_or_else(|| panic!("сцена потеряла {name}"));
        assert_eq!(waypoint.name, name);
        assert_eq!(
            waypoint.transform.w_axis.truncate(),
            Vec3::from_array(expected)
        );
    }

    if bake {
        let triangles = world.collect_static_triangles();
        assert!(!triangles.is_empty(), "статика арены собрана");
        let config = NavBakeConfig {
            radius: 0.45,
            height: 1.8,
            ..Default::default()
        };
        let nav = graphon_app::nav::bake_with_links(
            &triangles,
            &config,
            world
                .navmesh
                .as_ref()
                .map(|nav| nav.links.as_slice())
                .unwrap_or_default(),
        )
        .expect("запекание ai_demo");
        assert!(nav.walkable_cells() > 1_000, "достаточная площадь сетки");
        let nav_path = assets.join("nav/ai_demo.genav");
        let text = nav
            .to_asset()
            .to_genav_string()
            .expect("сериализация .genav");
        std::fs::write(&nav_path, text).expect("запись ai_demo.genav");
        world.set_navmesh(nav, "nav/ai_demo.genav".into());
        scene.navmesh_rel = world.navmesh_rel.clone();
        scene
            .save_ges(&scene_path_str, None)
            .expect("каноническая .ges");
        for rel in GRAPHS {
            ensure_uid(&assets.join(rel), MetaKind::BehaviorGraph).expect("UID AI-графа");
        }
        ensure_uid(&scene_path, MetaKind::Scene).expect("UID сцены");
        ensure_uid(&nav_path, MetaKind::NavMesh).expect("UID навмеша");
    }

    assert_eq!(scene.navmesh_rel.as_deref(), Some("nav/ai_demo.genav"));
    assert!(
        world.navmesh.is_some(),
        "навмеш загружен из settings.navmesh; для пересборки используйте --bake"
    );
    let nav = world.navmesh.as_ref().expect("навмеш");
    assert_eq!(nav.links.len(), 2, "демо-навмеш хранит две off-mesh связи");
    let jump = graphon_app::nav::find_path_detailed(
        nav,
        glam::vec3(2.2, 0.0, -7.0),
        glam::vec3(5.8, 0.0, -7.0),
        &mut graphon_app::nav::NavPathScratch::default(),
    )
    .expect("путь через стену LOS");
    assert_eq!(
        jump.traversals.len(),
        1,
        "путь через стену использует off-mesh прыжок"
    );
    let patrol_jump = graphon_app::nav::find_path_detailed(
        nav,
        glam::vec3(-12.0, 0.0, 8.0),
        glam::vec3(8.0, 0.0, -7.0),
        &mut graphon_app::nav::NavPathScratch::default(),
    )
    .expect("путь патруля через стену");
    assert_eq!(
        patrol_jump.traversals.len(),
        1,
        "патруль использует off-mesh прыжок"
    );
    let patrol_path = world.nav_find_path(glam::vec3(-12.0, 0.0, 8.0), glam::vec3(-4.0, 0.0, 0.0));
    assert!(
        patrol_path.as_ref().is_some_and(|path| path.len() > 2),
        "маршрут патруля огибает центральное препятствие"
    );

    let player = id(&world, "Игрок — WASD, Space, ЛКМ");
    assert_eq!(
        world.find_by_tag("player.combat", false),
        vec![player],
        "AI видит тело игрока, но не viewmodel"
    );
    let patrol = id(&world, "AI — патруль по четырём точкам");
    let guard = id(&world, "AI — страж со зрением и памятью");
    let chasers = [
        id(&world, "AI — преследователь 1"),
        id(&world, "AI — преследователь 2"),
    ];
    let squad = [
        id(&world, "AI — лидер отряда, общая цель"),
        id(&world, "AI — боец отряда 1, слот вокруг цели"),
        id(&world, "AI — боец отряда 2, слот вокруг цели"),
    ];
    let patrol_start = position(&world, patrol);
    let patrol_waypoints = [70, 71, 72, 73].map(|waypoint_id| {
        world
            .groups
            .iter()
            .find(|group| group.id == waypoint_id)
            .unwrap()
            .transform
            .w_axis
            .truncate()
    });
    let mut waypoint_min_distance = [f32::INFINITY; 4];
    let mut previous_patrol = patrol_start;
    let mut patrol_distance = 0.0_f32;
    let guard_start = position(&world, guard);

    world.start_play();
    assert_eq!(
        world.bg_var_f32(player, "hp"),
        Some(100.0),
        "боевой граф игрока доступен хосту первым в списке"
    );
    let mut player_hp_min = 100.0_f32;
    let mut previous_chasers = chasers.map(|agent| position(&world, agent));
    let mut max_chaser_step = 0.0_f32;
    let frames = std::env::var("GRAPHON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(3000);
    for _ in 0..frames {
        world.update(1.0 / 60.0);
        let current_patrol = position(&world, patrol);
        patrol_distance += current_patrol.distance(previous_patrol);
        previous_patrol = current_patrol;
        for (index, waypoint) in patrol_waypoints.iter().enumerate() {
            let distance =
                glam::Vec2::new(current_patrol.x - waypoint.x, current_patrol.z - waypoint.z)
                    .length();
            waypoint_min_distance[index] = waypoint_min_distance[index].min(distance);
        }
        for (index, agent) in chasers.iter().enumerate() {
            let current = position(&world, *agent);
            let previous = previous_chasers[index];
            let step = glam::Vec2::new(current.x - previous.x, current.z - previous.z).length();
            max_chaser_step = max_chaser_step.max(step);
            previous_chasers[index] = current;
        }
        if let Some(hp) = world.bg_var_f32(player, "hp") {
            player_hp_min = player_hp_min.min(hp);
        }
    }

    assert!(
        player_hp_min < 100.0,
        "атаки ИИ уменьшают HP тела, а не viewmodel"
    );
    assert!(
        max_chaser_step <= 2.0 / 60.0 + 1e-4,
        "fixed-движение без LOD-рывков: максимум {max_chaser_step:.4} м/кадр"
    );
    let player_pos = position(&world, player);
    let guard_pos = position(&world, guard);
    let patrol_moved = patrol_distance;
    let guard_moved = guard_pos.distance(guard_start);
    assert!(patrol_moved > 3.0, "патруль прошёл {patrol_moved:.2} м");
    for (index, distance) in waypoint_min_distance.iter().enumerate() {
        let name = (b'A' + index as u8) as char;
        assert!(
            *distance <= 0.36,
            "патруль не посетил Waypoint {name}: ближайшая дистанция {distance:.2} м"
        );
    }
    assert!(guard_moved > 2.0, "страж среагировал: {guard_moved:.2} м");
    for chaser in chasers {
        let distance = position(&world, chaser).distance(player_pos);
        assert!(
            distance < 3.0,
            "преследователь {chaser} сблизился: {distance:.2} м"
        );
    }
    for agent in squad {
        let distance = position(&world, agent).distance(player_pos);
        assert!(
            (1.5..4.0).contains(&distance),
            "боец отряда {agent} занял кольцо: {distance:.2} м от цели"
        );
    }
    for (index, a) in squad.iter().enumerate() {
        for b in &squad[index + 1..] {
            let distance = position(&world, *a).distance(position(&world, *b));
            assert!(distance > 1.2, "слоты {a}/{b} разведены: {distance:.2} м");
        }
    }
    world.stop_play();
    if std::env::args().any(|arg| arg == "--screenshot") {
        render_preview(&mut world, &root);
    }

    println!(
        "ai_demo ok: патруль {patrol_moved:.2} м, страж {guard_moved:.2} м, мин. HP {player_hp_min:.0}, макс. шаг {max_chaser_step:.4} м, отряд в отдельных слотах"
    );
}

/// Финальный кадр арены без сканирования остальных ассетов и их `.meta`.
fn render_preview(world: &mut World, root: &Path) {
    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 720;

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ai_demo_smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = graphon_render::Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ai_demo_smoke target"),
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, 50.0, 0.1, 100.0);
    let commands = renderer.render(
        &device,
        &queue,
        &snapshot,
        &target_view,
        (WIDTH, HEIGHT),
        false,
    );
    queue.submit([commands]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ai_demo_smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(WIDTH * 4),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");
    let mut rgba = data.to_vec();
    drop(data);
    readback.unmap();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let lit = rgba
        .chunks_exact(4)
        .filter(|px| px[0] as u32 + px[1] as u32 + px[2] as u32 > 60)
        .count();
    assert!(lit > 10_000, "кадр не пустой: освещённых пикселей {lit}");

    let out_dir = root.join("artifacts");
    std::fs::create_dir_all(&out_dir).expect("artifacts/");
    let path = out_dir.join("ai_demo.png");
    let file = std::fs::File::create(&path).expect("создать ai_demo.png");
    let mut png = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()
        .expect("png header")
        .write_image_data(&rgba)
        .expect("png данные");
    println!("saved {}", path.display());
}
