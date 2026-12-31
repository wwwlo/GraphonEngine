//! Headless-смоук расселения (Э7): материал сажаемого меша подтягивается
//! из источника (паритет спавна), кадры при движении камеры не шумят.
//! Стейдж: assets/test_opasity/tree.blend (кора + листва с альфа-вырезом)
//! расселяется сеткой по плоскости-хосту; материал слоя в .ges НЕ задан —
//! резолв обязан произойти в load.rs (реальный пайплайн загрузки сцены).
//!
//! Прогон: `cargo run -p graphon_app --bin scatter_camera_smoke` из корня
//! репо (CWD важен: текстуры и .blend резолвятся относительно него).

use std::path::Path;

use graphon_app::gltf::{mesh_materials, resolve_asset_path};
use graphon_app::scene::{
    new_scene_id, GesGrassPoint, GesScatterLayer, GesScatterTile, SceneData, SceneMaterial,
    SceneObject, SceneScatterHost, SceneScatterType, SceneScatterVariant,
};
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

/// Сдвинуть камеру: круговой облёт цели (для детерминизма — явный yaw).
fn pose(world: &mut World, yaw: f32, dist: f32, height: f32) {
    let t = glam::vec3(0.0, 2.0, 0.0);
    let eye = t + glam::vec3(yaw.sin() * dist, height, yaw.cos() * dist);
    world.set_free_camera(eye, t);
}

fn render_rgba(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    target: &wgpu::Texture,
    lod: bool,
) -> Vec<u8> {
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    snapshot.lod_enabled = lod;
    snapshot_rgba(&snapshot, device, queue, renderer, view, target)
}

/// Рендер готового снапшота + readback (BGRA→RGBA).
fn snapshot_rgba(
    snapshot: &graphon_render::snapshot::RenderSnapshot,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    target: &wgpu::Texture,
) -> Vec<u8> {
    let commands = renderer.render(device, queue, snapshot, view, (WIDTH, HEIGHT), false);
    queue.submit([commands]);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scatter_camera readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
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
    rx.recv().expect("map callback").expect("map");
    let mapped = readback.slice(..).get_mapped_range().expect("range");
    let mut out = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    for (dst, src) in out.chunks_exact_mut(4).zip(mapped.chunks_exact(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    out
}

fn save_png(path: &Path, rgba: &[u8]) {
    use png::Encoder;
    let file = std::fs::File::create(path).expect("png create");
    let mut enc = Encoder::new(file, WIDTH, HEIGHT);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(rgba).expect("png data");
}

/// Средняя абсолютная разница по каналам RGB, шкала 0..255.
fn frame_diff(a: &[u8], b: &[u8]) -> f32 {
    let sum: u64 = a
        .chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(x, y)| {
            (x[0] as i32 - y[0] as i32).unsigned_abs() as u64
                + (x[1] as i32 - y[1] as i32).unsigned_abs() as u64
                + (x[2] as i32 - y[2] as i32).unsigned_abs() as u64
        })
        .sum();
    sum as f32 / (WIDTH * HEIGHT) as f32 / 3.0
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let dir = std::path::Path::new("artifacts/scatter_camera");
    std::fs::create_dir_all(dir).expect("artifacts/scatter_camera");

    // ── Шаг 1: материалы источника дерева (реальный .blend → ensure_glb). ──
    let blend = resolve_asset_path("assets/test_opasity/tree.blend");
    let glb = graphon_app::blend::ensure_glb(&blend).expect("конверсия tree.blend");
    let mats = mesh_materials(&glb, "tree");
    assert!(
        !mats.is_empty(),
        "tree.blend: меши с материалами не найдены"
    );
    for m in &mats {
        log::info!(
            "меш «{}»: albedo={:?} rough={:.2} cutoff={:.2} forward={} tex={:?}",
            m.mesh,
            m.albedo,
            m.roughness,
            m.alpha_cutoff,
            m.forward,
            m.texture.as_ref().map(|(k, _)| k)
        );
    }
    // Цель — листва (текстура + альфа-вырез) либо первый меш с текстурой.
    let pick = mats
        .iter()
        .position(|m| m.texture.is_some() && m.alpha_cutoff > 0.0)
        .or_else(|| mats.iter().position(|m| m.texture.is_some()))
        .unwrap_or(0);
    // Дерево сажаем по БАЗОВОМУ ключу группы (без «_LODk»): так пикер
    // браузера отдаёт LOD-группу, авто-LOD выбирает уровень по дистанции.
    let mesh_ref = format!("file:assets/test_opasity/tree.blend#{}", mats[pick].mesh);
    let mesh_ref = mesh_ref
        .strip_suffix("_LOD0")
        .unwrap_or(&mesh_ref)
        .to_string();
    log::info!("сажаем «{mesh_ref}»");

    // ── Шаг 2: сцена — плоскость-хост + слой расселения (материал НЕ задан). ──
    let mut scene = SceneData::demo();
    scene.name = "scatter_camera".into();
    scene.objects.clear();
    scene.decals.clear();
    scene.particles.clear();
    scene.instances.clear();
    let host_id = new_scene_id();
    let mut host = SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: host_id,
        name: "поле".into(),
        mesh: "plane".into(),
        pos: [0.0, 0.0, 0.0],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        // GRAPHON_SCATTER_HOST_SCALE=1 — хост без масштаба (дебаг ×40).
        scale: if std::env::var("GRAPHON_SCATTER_HOST_SCALE").ok().as_deref() == Some("1") {
            [1.0; 3]
        } else {
            [40.0, 1.0, 40.0]
        },
        // Чистый материал без текстур: клон демо нёс шахматку/битый слой.
        material: SceneMaterial {
            albedo: [0.42, 0.47, 0.32],
            roughness: 0.95,
            ..Default::default()
        },
        transparent: false,
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: Default::default(),
        enabled: true,
        cast_shadows: true,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        parent: None,
        tags: Vec::new(),
        surfaces: Vec::new(),
        layer: 0,

        canvas: None,
    };
    let mut points = Vec::new();
    for iz in -1..=1 {
        for ix in -1..=1 {
            // Точки в ЛОКАЛЬНОМ пространстве хоста: шаг 0.6 при scale 40 =
            // 24 м в мире (Anomaly ~14 м высотой: гуще — камера окажется
            // внутри леса). GRAPHON_SCATTER_HOST_SCALE=1 — шаг 24 м как есть.
            let step = if std::env::var("GRAPHON_SCATTER_HOST_SCALE").ok().as_deref() == Some("1") {
                24.0
            } else {
                0.6
            };
            points.push(GesGrassPoint {
                pos: [ix as f32 * step, 0.0, iz as f32 * step],
                normal: [0.0, 1.0, 0.0],
                scale: 0.0,
                variant: 0,
            });
        }
    }
    // A/B: то же дерево обычным объектом рядом — геометрия рассеянного
    // инстанса и объекта должна совпадать (тот же меш, тот же масштаб).
    // GRAPHON_SCATTER_AB=0 (default) — без объекта: чистое поле рассеяния.
    if std::env::var("GRAPHON_SCATTER_AB").ok().as_deref() == Some("1") {
        scene.objects.push(SceneObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id: new_scene_id(),
            name: "дерево-объект".into(),
            mesh: mesh_ref.clone(),
            // Рядом с рассеянным деревом (24, 0, 0) — для A/B кадра.
            pos: [26.5, 0.0, 2.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: SceneMaterial {
                albedo: [0.6, 0.5, 0.4],
                roughness: 0.9,
                ..Default::default()
            },
            transparent: false,
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            enabled: true,
            cast_shadows: true,
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
            animation: None,
            animation_nla: None,
            animation_machine: None,
            skeleton: None,
            parent: None,
            tags: Vec::new(),
            surfaces: Vec::new(),
            layer: 0,

            canvas: None,
        });
    }
    host.scatter = Some(SceneScatterHost {
        types: vec![SceneScatterType {
            variants: vec![SceneScatterVariant {
                mesh: Some(mesh_ref),
                material: None, // автоподтягивание из источника (load.rs)
            }],
            variant_weights: Vec::new(),
            density: 1.0,
            spacing: 0.5,
            slope_max_deg: 90.0,
            slope_min_deg: 0.0,
            scale_min: 0.8,
            scale_max: 1.2,
            rot_init: [0.0; 3],
            rot_range: [0.0, 180.0, 0.0],
            align_to_normal: true,
            brush_center_scale: 1.0,
            brush_edge_scale: 1.0,
            brush_scale_exp: 1.0,
            rand_scale_offset: 0.0,
            noise_texture: None,
            noise_min: 1.0,
            noise_max: 1.0,
            noise_tile: 25.0,
            z_offset_min: 0.0,
            z_offset_max: 0.0,
        }],
        layers: vec![GesScatterLayer {
            procedural_tiles: Vec::new(),
            type_index: 0,
            points,
        }],
    });
    scene.objects.push(host);

    // ── Шаг 3: реальный пайплайн загрузки — материал должен подтянуться. ──
    let mut world = World::from_scene(&scene);
    // Диагностика окружения: с чем сравниваем контроль.
    log::info!(
        "сцена: sun={:?} ambient_sky={:?} lights={} exposure={:.2}",
        world.sun,
        world.ambient_sky,
        world.lights.len(),
        world.exposure
    );
    // Хост — по имени (в сцене также объектное дерево A/B).
    let host_idx = world
        .scatter_sources()
        .find_map(|(key, o)| (o.name == "поле" && o.scatter.is_some()).then_some(key))
        .expect("поле расселения сцены");
    let ty = &world
        .scatter_carrier(host_idx)
        .unwrap()
        .scatter
        .as_ref()
        .unwrap()
        .types[0];
    let tree_mesh = ty.variants[0].mesh;
    log::info!(
        "tree MeshId={tree_mesh:?} key={}",
        world.meshes.name_of(tree_mesh)
    );
    {
        let a = world.meshes.asset(tree_mesh);
        let (mut mn, mut mx) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in &a.cpu.vertices {
            for k in 0..3 {
                mn[k] = mn[k].min(v[k]);
                mx[k] = mx[k].max(v[k]);
            }
        }
        log::info!(
            "tree bounds: min={mn:?} max={mx:?} lods={} obb_k={} surfaces={}",
            a.lods.len(),
            a.obb_k.len(),
            a.surface_count()
        );
        for (li, lod) in a.lods.iter().enumerate() {
            let (mut lmn, mut lmx) = ([f32::MAX; 3], [f32::MIN; 3]);
            for v in &lod.cpu.vertices {
                for k in 0..3 {
                    lmn[k] = lmn[k].min(v[k]);
                    lmx[k] = lmx[k].max(v[k]);
                }
            }
            log::info!(
                "LOD{} «{}»: min={lmn:?} max={lmx:?} verts={}",
                li + 1,
                lod.name,
                lod.cpu.vertices.len()
            );
        }
    }
    let resolved = ty.variants[0]
        .material
        .clone()
        .expect("материал сажаемого меша подтянулся из источника");
    log::info!(
        "resolved: albedo={:?} rough={:.2} cutoff={:.2} forward={} tex={} nrm={}",
        resolved.albedo,
        resolved.roughness,
        resolved.alpha_cutoff,
        resolved.forward,
        resolved.texture,
        resolved.texture_normal
    );
    assert!(
        (resolved.albedo
            - glam::vec3(
                mats[pick].albedo[0],
                mats[pick].albedo[1],
                mats[pick].albedo[2]
            ))
        .length()
            < 1e-4,
        "альбедо снимка = альбедо источника"
    );
    assert_eq!(
        resolved.alpha_cutoff, mats[pick].alpha_cutoff,
        "порог альфы снимка = порогу источника"
    );
    // Общий extract-.gmat подтянулся (правка материала — на всех
    // пользователей разом, как в Unity/Unreal).
    let uid = ty.variants[0].material_asset;
    assert!(
        uid != 0,
        "extract-.gmat рядом с мешем подтянулся в тип слоя"
    );
    log::info!(
        "material_asset uid={uid} path={:?}",
        world.material_paths.get(&uid)
    );
    // Диагностика кадра: инстансы дерева попадают в снапшот и кадр.
    {
        let snap = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let trees = snap
            .instances
            .iter()
            .filter(|i| i.mesh == tree_mesh)
            .count();
        log::info!(
            "снапшот: инстансов всего {}, деревьев {}",
            snap.instances.len(),
            trees
        );
        assert!(trees >= 9, "9 рассеянных деревьев в кадре (факт {trees})");
        let p = snap
            .instances
            .iter()
            .find(|i| i.mesh == tree_mesh)
            .map(|i| i.model.w_axis.truncate());
        log::info!("первая позиция дерева: {p:?}");
        // Матрицы рассеянных инстансов: позиция должна быть (±24, 0, ±24),
        // масштаб осей — ~1 (scale типа 0.8–1.2), НЕ масштаб хоста (40).
        for (k, i) in snap
            .instances
            .iter()
            .filter(|i| i.mesh == tree_mesh)
            .take(3)
            .enumerate()
        {
            let sx = i.model.x_axis.truncate().length();
            let sy = i.model.y_axis.truncate().length();
            let sz = i.model.z_axis.truncate().length();
            log::info!(
                "дерево#{k}: pos={:?} scale=({sx:.3}, {sy:.3}, {sz:.3})",
                i.model.w_axis.truncate()
            );
        }
    }

    // ── Шаг 4: рендер. (а) серия с НЕПОДВИЖНОЙ камерой — детектор
    // мерцания (hashed-альфа без TAA-конвергенции/поппинг даёт межкадровый
    // шум); (б) плавный облёт маленькими шагами — как реальная камера. ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("scatter_camera device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scatter_camera target"),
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
    let view = target.create_view(&Default::default());

    // Explicit GPU-only smoke: the authored legacy points are discarded from
    // this in-memory fixture, so the active renderer has NO per-blade CPU
    // InstanceSnapshots. The existing camera smoke remains unchanged by default.
    if std::env::var("GRAPHON_SCATTER_GPU_SMOKE").as_deref() == Ok("1") {
        let gpu_dir = Path::new("artifacts/scatter_gpu_camera");
        std::fs::create_dir_all(gpu_dir).expect("GPU scatter capture directory");
        let tile = GesScatterTile {
            id: 17001,
            seed: 24681357,
            generation: 1,
            candidate_count: 512,
            density: 1.0,
            bounds_min: [-18.0, 0.0, -18.0],
            bounds_max: [18.0, 0.0, 18.0],
            slope_min_deg: 0.0,
            slope_max_deg: 90.0,
            ..Default::default()
        };
        {
            let layer = &mut world
                .scatter_carrier_mut(host_idx)
                .unwrap()
                .scatter
                .as_mut()
                .unwrap()
                .layers[0];
            layer.points.clear();
            layer.procedural_tiles.push(tile);
        }
        let mut csv = String::from(
            "variant,frame,candidate_count,scatter_tile_count,scatter_generated_instances,scatter_cpu_instance_count,scatter_cpu_update_ms,scatter_gpu_resident_bytes,scatter_dirty_tiles,scatter_regenerated_tiles,scatter_overflow_count,scatter_generation_dispatches,render_wall_ms\\n",
        );
        for (factor, count) in [(1u32, 512), (4, 2048), (16, 8192)] {
            {
                let tile = &mut world
                    .scatter_carrier_mut(host_idx)
                    .unwrap()
                    .scatter
                    .as_mut()
                    .unwrap()
                    .layers[0]
                    .procedural_tiles[0];
                tile.candidate_count = count;
                tile.generation += 1;
            }
            pose(&mut world, 0.6, 32.0, 10.0);
            for frame in 0..4 {
                world.update(1.0 / 60.0);
                let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
                let scene = snapshot
                    .foliage
                    .procedural_scatter(&snapshot.instances)
                    .expect("procedural scatter snapshot is attached");
                assert_eq!(scene.candidate_count(), u64::from(count));
                assert_eq!(
                    snapshot
                        .instances
                        .iter()
                        .filter(|instance| instance.mesh == tree_mesh)
                        .count(),
                    0,
                    "GPU mode must not produce per-tree CPU InstanceSnapshots",
                );
                let start = std::time::Instant::now();
                let rgba = snapshot_rgba(&snapshot, &device, &queue, &mut renderer, &view, &target);
                let render_wall_ms = start.elapsed().as_secs_f32() * 1000.0;
                let m = renderer.procedural_scatter_metrics();
                assert_eq!(m.scatter_generated_instances, count);
                assert_eq!(m.scatter_cpu_instance_count, 0);
                assert_eq!(m.scatter_overflow_count, 0);
                if frame > 0 {
                    assert_eq!(
                        m.scatter_dirty_tiles, 0,
                        "stationary GPU scatter regenerated tiles"
                    );
                }
                csv.push_str(&format!(
                    "x{factor},{frame},{count},{},{},{},{:.5},{},{},{},{},{},{:.4}\\n",
                    m.scatter_tile_count,
                    m.scatter_generated_instances,
                    m.scatter_cpu_instance_count,
                    m.scatter_cpu_update_ms,
                    m.scatter_gpu_resident_bytes,
                    m.scatter_dirty_tiles,
                    m.scatter_regenerated_tiles,
                    m.scatter_overflow_count,
                    m.scatter_generation_dispatches,
                    render_wall_ms,
                ));
                if frame == 3 {
                    save_png(&gpu_dir.join(format!("density_x{factor}.png")), &rgba);
                }
            }
        }
        // Camera motion cannot change the tile IDs or dispatch generation.
        pose(&mut world, 1.0, 29.0, 10.0);
        world.update(1.0 / 60.0);
        let rgba = render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            true,
        );
        assert_eq!(renderer.procedural_scatter_metrics().scatter_dirty_tiles, 0);
        save_png(&gpu_dir.join("camera_motion.png"), &rgba);
        // Editing one tile while rendering must not perform global regeneration.
        {
            let tile = &mut world
                .scatter_carrier_mut(host_idx)
                .unwrap()
                .scatter
                .as_mut()
                .unwrap()
                .layers[0]
                .procedural_tiles[0];
            tile.density = 0.35;
            tile.generation += 1;
        }
        let rgba = render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            true,
        );
        assert_eq!(
            renderer
                .procedural_scatter_metrics()
                .scatter_regenerated_tiles,
            1
        );
        save_png(&gpu_dir.join("edited_density.png"), &rgba);
        std::fs::write(gpu_dir.join("scatter_gpu_ab.csv"), csv).expect("GPU scatter metrics CSV");
        log::info!("GPU procedural scatter A/B frames and CSV: {:?}", gpu_dir);
        return;
    }

    // ── Шаг 0 (контроль): чистая демо-сцена тем же харнессом. Если и она
    // тёмная/цветная — артефакт стейджа/окружения, а не расселения. ──
    let mut control = World::from_scene(&SceneData::demo());
    log::info!(
        "контроль: sun={:?} ambient_sky={:?} lights={} exposure={:.2}",
        control.sun,
        control.ambient_sky,
        control.lights.len(),
        control.exposure
    );
    pose(&mut control, 0.6, 14.0, 4.0);
    for _ in 0..8 {
        control.update(1.0 / 60.0);
        let _ = render_rgba(
            &mut control,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            true,
        );
    }
    let rgba = render_rgba(
        &mut control,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        true,
    );
    save_png(&dir.join("control_demo.png"), &rgba);
    log::info!("контроль demo сохранён");
    drop(control);

    let mut shots: Vec<(String, Vec<u8>)> = Vec::new();
    let mut prev: Option<Vec<u8>> = None;
    let mut flicker_worst = 0.0f32;

    // (а) 14 кадров одной позы: прогрев TAA, затем межкадровая дельта.
    // Первые пары трогаем мимо метрики — холодный старт (компиляция
    // пайплайнов, пустая TAA-история) не мерцание сцены.
    pose(&mut world, 0.6, 45.0, 12.0);
    for i in 0..14 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            true,
        );
        if i == 3 {
            // Ранний кадр: LOD-буферы дальних деревьев ещё холодные —
            // если здесь гигантские карты, а в static_last (прогрет) нет —
            // это ленивая заливка LOD (мусор первого использования).
            save_png(&dir.join("static_early.png"), &rgba);
        }
        if i >= 6 {
            if let Some(p) = &prev {
                let d = frame_diff(p, &rgba);
                flicker_worst = flicker_worst.max(d);
            }
        }
        prev = Some(rgba.clone());
        if i == 13 {
            save_png(&dir.join("static_last.png"), &rgba);
            shots.push(("static".into(), rgba));
            log::info!(
                "статика: худшая межкадровая дельта {:.3}/255",
                flicker_worst
            );
        }
    }

    // (б) плавный облёт: 40 кадров, yaw 0.6 → 1.2 (0.015 рад/кадр),
    // дистанция дышит; возврат на A. Сохраняем 4 точки маршрута.
    let stops = [(8usize, "m1"), (18, "m2"), (28, "m3"), (39, "m4")];
    for i in 0..40 {
        let k = i as f32 / 39.0;
        let yaw = 0.6 + 0.6 * k;
        let dist = 45.0 - 4.0 * (k * std::f32::consts::PI).sin();
        pose(&mut world, yaw, dist, 4.0);
        world.update(1.0 / 60.0);
        let rgba = render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            true,
        );
        if let Some((si, tag)) = stops.iter().find(|(si, _)| *si == i) {
            save_png(&dir.join(format!("orbit_{tag}.png")), &rgba);
            log::info!("orbit кадр {tag} (i={si}) сохранён");
            shots.push((tag.to_string(), rgba));
        }
    }
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    // ── Шаг 4б: A/B крупный план — рассеянное дерево (24,0,0) против
    // объектного (26.5,0,2): геометрия и материал должны читаться
    // одинаково (у рассеянного — материал источника, у объекта — серый). ──
    world.set_free_camera(glam::vec3(25.0, 9.0, 30.0), glam::vec3(25.3, 6.0, 1.0));
    for _ in 0..6 {
        world.update(1.0 / 60.0);
        let _ = render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            true,
        );
    }
    let rgba = render_rgba(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        true,
    );
    save_png(&dir.join("ab_compare.png"), &rgba);
    log::info!("A/B кадр сохранён");

    // Крупный план точки рассеяния (24,0,0): какого размера рассеянное
    // дерево на самом деле (объектное — эталон 14 м).
    world.set_free_camera(glam::vec3(30.0, 5.0, 8.0), glam::vec3(24.0, 4.0, 0.0));
    for _ in 0..6 {
        world.update(1.0 / 60.0);
        let _ = render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            true,
        );
    }
    let rgba = render_rgba(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        true,
    );
    save_png(&dir.join("scatter_closeup.png"), &rgba);
    log::info!("крупный план рассеянного дерева сохранён");

    // Диагностика LOD: тот же ракурс статики, но все инстансы на LOD0.
    // Если «пропавшие» деревья появляются — авто-LOD выбирал уровень не
    // по своей дистанции (у всех инстансов слоя общий object_id хоста).
    pose(&mut world, 0.6, 45.0, 12.0);
    for _ in 0..4 {
        world.update(1.0 / 60.0);
        let _ = render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            false,
        );
    }
    let rgba = render_rgba(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        false,
    );
    save_png(&dir.join("diag_lod0.png"), &rgba);
    log::info!("диагностический кадр LOD0 сохранён");

    // Диагностика материала: тот же ракурс, но у рассеянных инстансов
    // материал заменён плоским (без текстуры/альфы). Кроны остались без
    // карт — проблема в геометрии/куллинге; появились — в материале
    // источника (альфа-тест карт на дальности).
    {
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let flat = graphon_render::snapshot::MaterialSnapshot {
            albedo: glam::vec3(0.45, 0.55, 0.4),
            roughness: 0.9,
            ..Default::default()
        };
        for i in &mut snapshot.instances {
            if i.mesh == tree_mesh {
                i.material = flat;
            }
        }
        let rgba = snapshot_rgba(&snapshot, &device, &queue, &mut renderer, &view, &target);
        save_png(&dir.join("diag_flatmat.png"), &rgba);
        log::info!("диагностический кадр с плоским материалом сохранён");
    }

    // Диагностика угла: строго сверху на рассеянное дерево (24,0,0).
    // Крона сверху есть — проблема в угле/отсечении граней; нет — в
    // дистанции/состоянии пайплайна.
    world.set_free_camera(glam::vec3(24.0, 30.0, 0.001), glam::vec3(24.0, 0.0, 0.0));
    for _ in 0..4 {
        world.update(1.0 / 60.0);
        let _ = render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
            true,
        );
    }
    let rgba = render_rgba(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        true,
    );
    save_png(&dir.join("diag_topdown.png"), &rgba);
    log::info!("диагностический кадр сверху сохранён");

    // Unlit: кроны в безсветном режиме есть — умирает шейдинг; нет —
    // геометрия/куллинг.
    {
        pose(&mut world, 0.6, 45.0, 12.0);
        world.update(1.0 / 60.0);
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        snapshot.debug_view = graphon_render::DebugView::Unlit;
        let rgba = snapshot_rgba(&snapshot, &device, &queue, &mut renderer, &view, &target);
        save_png(&dir.join("diag_unlit.png"), &rgba);
        log::info!("диагностический кадр unlit сохранён");
    }

    // Принудительный LOD0 через пин: если кроны везде нормальные — виноват
    // GPU-сайд выбор LOD/отсев инстансов на дистанции.
    {
        pose(&mut world, 0.6, 45.0, 12.0);
        world.update(1.0 / 60.0);
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        for i in &mut snapshot.instances {
            if i.mesh == tree_mesh {
                i.lod_override = Some(0);
            }
        }
        let rgba = snapshot_rgba(&snapshot, &device, &queue, &mut renderer, &view, &target);
        save_png(&dir.join("diag_pinlod0.png"), &rgba);
        log::info!("диагностический кадр с пином LOD0 сохранён");
    }

    // WorldPos: цвет = fract(мировой позиции пикселя) — по нему точные
    // координаты гигантских карт (где они в мире).
    {
        pose(&mut world, 0.6, 45.0, 12.0);
        world.update(1.0 / 60.0);
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        snapshot.debug_view = graphon_render::DebugView::WorldPos;
        let rgba = snapshot_rgba(&snapshot, &device, &queue, &mut renderer, &view, &target);
        save_png(&dir.join("diag_worldpos.png"), &rgba);
        log::info!("диагностический кадр WorldPos сохранён");
    }

    // Без деревьев вообще: карты остались — они не от рассеяния.
    {
        pose(&mut world, 0.6, 45.0, 12.0);
        world.update(1.0 / 60.0);
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        snapshot.instances.retain(|i| i.mesh != tree_mesh);
        let rgba = snapshot_rgba(&snapshot, &device, &queue, &mut renderer, &view, &target);
        save_png(&dir.join("diag_notrees.png"), &rgba);
        log::info!("диагностический кадр без деревьев сохранён");
    }

    // ── Шаг 5: метрики. Кадр не пустой; статика сходится. ──
    let lit = shots[0]
        .1
        .chunks_exact(4)
        .filter(|px| px[0] as u32 + px[1] as u32 + px[2] as u32 > 60)
        .count();
    assert!(lit > 10_000, "кадр не пустой: освещённых пикселей {lit}");
    assert!(
        flicker_worst < 1.0,
        "неподвижная камера: межкадровое мерцание {flicker_worst:.3}/255 ≥ 1"
    );
    for (tag, rgba) in &shots[1..] {
        let d = frame_diff(&shots[0].1, rgba);
        log::info!("diff(static, {tag}) = {d:.2}/255");
    }
    log::info!(
        "шаг 5 ок: {lit} освещённых пикселей, статика худшая дельта {flicker_worst:.3}/255; PNG в {dir:?}"
    );
}
