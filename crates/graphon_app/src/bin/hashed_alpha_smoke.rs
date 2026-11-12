//! Headless-смоук hashed alpha testing: комбинация «deferred + hashed»
//! (ранее UI её запрещал, а mesh.wgsl резал только жёстким порогом).
//! Стейдж: assets/test_opasity/tree.blend обычным объектом, материал
//! листвы с alpha_hashed на отложенном пути.
//!
//! Проверки:
//! (а) статичная камера — мировой хэш детерминирован, TAA сходится:
//!     межкадровая дельта ~0 (нет мерцания);
//! (б) покрытие hashed близко к покрытию cutoff (средняя альфа сохраняется,
//!     крона не «взрывается» и не аннигилируется);
//! (в) hashed-кадр отличается и от cutoff, и от «срез выключен» — обе
//!     ветки среза реально работают;
//! (г) крона отбрасывает заметную тень (ShadowVis — силуэт тени существует).
//!
//! Прогон: `cargo run -p graphon_app --bin hashed_alpha_smoke` из корня репо
//! (CWD важен: текстуры и .blend резолвятся относительно него).

use std::path::Path;

use graphon_app::gltf::{mesh_materials, resolve_asset_path};
use graphon_app::scene::{new_scene_id, SceneData, SceneMaterial, SceneObject};
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

/// Статичная поза камеры: крона 14-метрового дерева заполняет кадр.
fn pose(world: &mut World) {
    world.set_free_camera(glam::vec3(13.0, 9.0, 17.0), glam::vec3(0.0, 6.0, 0.0));
}

fn render_rgba(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    target: &wgpu::Texture,
) -> Vec<u8> {
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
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
    let commands = renderer.render(device, queue, snapshot, view, (WIDTH, HEIGHT));
    queue.submit([commands]);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hashed_alpha readback"),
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
        wgpu::Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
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

/// Число пикселей, заметно отличающихся между кадрами (область среза).
fn diff_pixels(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(x, y)| {
            (x[0] as i32 - y[0] as i32).unsigned_abs()
                + (x[1] as i32 - y[1] as i32).unsigned_abs()
                + (x[2] as i32 - y[2] as i32).unsigned_abs()
                > 72
        })
        .count()
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let dir = std::path::Path::new("artifacts/hashed_alpha");
    std::fs::create_dir_all(dir).expect("artifacts/hashed_alpha");

    // ── Шаг 1: дерево с альфа-вырезом (реальный .blend → ensure_glb). ──
    let blend = resolve_asset_path("assets/test_opasity/tree.blend");
    let glb = graphon_app::blend::ensure_glb(&blend).expect("конверсия tree.blend");
    let mats = mesh_materials(&glb, "tree");
    assert!(!mats.is_empty(), "tree.blend: меши с материалами не найдены");
    for m in &mats {
        log::info!(
            "меш «{}»: albedo={:?} rough={:.2} cutoff={:.2} tex={:?}",
            m.mesh,
            m.albedo,
            m.roughness,
            m.alpha_cutoff,
            m.texture.as_ref().map(|(k, _)| k)
        );
    }
    // Листва — отдельная ПОВЕРХНОСТЬ меша (bark на всех верхнеуровневых
    // полях). Ищем поверхность с текстурой листвы; порог в источнике может
    // быть не задан (Opaque) — фикстура выставляет сама, hashed vs cutoff
    // сравниваем при ОДНОМ пороге.
    let src = &mats[0];
    for (si, s) in src.surfaces.iter().enumerate() {
        log::info!(
            "поверхность #{si} «{}»: cutoff={:.2} tex={:?}",
            s.name,
            s.alpha_cutoff,
            s.texture.as_ref().map(|(k, _)| k)
        );
    }
    let leaf = src
        .surfaces
        .iter()
        .position(|s| {
            s.texture
                .as_ref()
                .map(|(k, _)| k.to_lowercase())
                .is_some_and(|k| k.contains("leaves") || k.contains("leaf"))
        })
        .expect("поверхность листвы (текстура leaves)");
    let leaf_mat = &src.surfaces[leaf];
    assert!(leaf_mat.texture.is_some(), "листва с текстурой");
    let cutoff = if leaf_mat.alpha_cutoff > 0.0 { leaf_mat.alpha_cutoff } else { 0.5 };
    let mesh_ref = format!("file:assets/test_opasity/tree.blend#{}", src.mesh);
    let mesh_ref = mesh_ref.strip_suffix("_LOD0").unwrap_or(&mesh_ref).to_string();
    log::info!("сажаем «{mesh_ref}», листва = поверхность #{leaf} (порог {cutoff})");

    // ── Шаг 2: сцена — ОДНО дерево, deferred + hashed (ранее невозможно). ──
    // Объекты демо (плоскость-земля — приёмник тени) сохраняем; убираем
    // только декали/частицы/инстансы-группы.
    let mut scene = SceneData::demo();
    scene.name = "hashed_alpha".into();
    scene.decals.clear();
    scene.particles.clear();
    scene.instances.clear();
    scene.objects.push(SceneObject {
        grass: None,
        scatter: None,
        id: new_scene_id(),
        name: "дерево".into(),
        mesh: mesh_ref,
        pos: [0.0, 0.0, 0.0],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.0; 3],
        material: SceneMaterial {
            albedo: src.surfaces[0].albedo,
            roughness: src.surfaces[0].roughness,
            texture: src.surfaces[0].texture.as_ref().map(|(k, _)| k.clone()),
            ..Default::default()
        },
        transparent: false,
        physics: None,
        ragdoll: false,
        behavior_graph: None,
        script_params: Default::default(),
        enabled: true,
        cast_shadows: true,
        lod_override: None,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        parent: None,
        tags: Vec::new(),
        health: None,
        // Оверрайд листвы: deferred + hashed (ранеше невозможная комбинация).
        surfaces: vec![graphon_app::scene::SceneSurface {
            index: leaf as u32,
            name: leaf_mat.name.clone(),
            material: SceneMaterial {
                albedo: leaf_mat.albedo,
                roughness: leaf_mat.roughness,
                alpha_cutoff: cutoff,
                forward: false,
                alpha_hashed: true,
                texture: leaf_mat.texture.as_ref().map(|(k, _)| k.clone()),
                texture_mr: leaf_mat.texture_mr.as_ref().map(|(k, _)| k.clone()),
                ..Default::default()
            },
            params: Default::default(),
        }],
        layer: 0,
    });

    // ── Шаг 3: реальный пайплайн загрузки — флаги доезжают до мира. ──
    let mut world = World::from_scene(&scene);
    let idx = world
        .instances
        .iter()
        .position(|o| o.name == "дерево")
        .expect("дерево в мире");
    {
        let m = &world.instances[idx]
            .instance
            .surface_mats
            .get(&(leaf as u32))
            .expect("оверрайд листвы в мире")
            .material;
        assert_eq!(m.alpha_cutoff, cutoff, "порог фикстуры");
        assert!(!m.forward, "отложенный путь");
        assert!(m.alpha_hashed, "hashed-флаг пережил from_scene (to_material)");
        assert_ne!(m.texture, 0, "текстура листвы подтянулась");
    }

    // Мутация режима листвы между сериями (world → extract читает снимок).
    fn set_leaf(world: &mut World, idx: usize, leaf: usize, hashed: bool, cut: f32, forward: bool) {
        let sm = world.instances[idx]
            .instance
            .surface_mats
            .get_mut(&(leaf as u32))
            .expect("оверрайд листвы");
        sm.material.alpha_hashed = hashed;
        sm.material.alpha_cutoff = cut;
        sm.material.forward = forward;
        world.touch();
    }

    // ── Шаг 4: рендер-харнесс. ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("hashed_alpha device"),
        required_limits: graphon_gfx::desktop_limits(),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hashed_alpha target"),
        size: wgpu::Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());

    // (а) серия с неподвижной камерой: прогрев TAA (холодная история не
    // мерцание сцены — пропускаем первые кадры), затем межкадровая дельта.
    pose(&mut world);
    let mut prev: Option<Vec<u8>> = None;
    let mut flicker_worst = 0.0f32;
    let mut hashed_frame: Option<Vec<u8>> = None;
    for i in 0..14 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i >= 6 {
            if let Some(p) = &prev {
                flicker_worst = flicker_worst.max(frame_diff(p, &rgba));
            }
        }
        prev = Some(rgba.clone());
        if i == 13 {
            save_png(&dir.join("hashed.png"), &rgba);
            hashed_frame = Some(rgba);
        }
    }
    let hashed_frame = hashed_frame.expect("hashed-кадр снят");
    log::info!("(а) статика: худшая межкадровая дельта {flicker_worst:.3}/255");

    // (б) та же поза, жёсткий порог: сравнение покрытия.
    set_leaf(&mut world, idx, leaf, false, cutoff, false);
    pose(&mut world);
    let mut cutoff_frame: Option<Vec<u8>> = None;
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("cutoff.png"), &rgba);
            cutoff_frame = Some(rgba);
        }
    }
    let cutoff_frame = cutoff_frame.expect("cutoff-кадр снят");

    // (в) срез выключен совсем: контроль, что срез активен.
    set_leaf(&mut world, idx, leaf, false, 0.0, false);
    pose(&mut world);
    let mut noclip_frame: Option<Vec<u8>> = None;
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("noclip.png"), &rgba);
            noclip_frame = Some(rgba);
        }
    }
    let noclip_frame = noclip_frame.expect("noclip-кадр снят");

    // (д) ДИСТАНЦИОННАЯ серия — главный аргумент scaled-варианта: мип
    // усредняет альфу листвы до доли покрытия; жёсткий порог 0.5 выше неё
    // аннигилирует крону целиком, hashed сохраняет долю покрытия. Ракурс —
    // ~55 м (~4+ mip по текстуре листвы).
    world.set_free_camera(glam::vec3(32.0, 12.0, 42.0), glam::vec3(0.0, 6.0, 0.0));
    let mut far_cutoff_frame: Option<Vec<u8>> = None;
    set_leaf(&mut world, idx, leaf, false, cutoff, false);
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("far_cutoff.png"), &rgba);
            far_cutoff_frame = Some(rgba);
        }
    }
    let mut far_hashed_frame: Option<Vec<u8>> = None;
    set_leaf(&mut world, idx, leaf, true, cutoff, false);
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("far_hashed.png"), &rgba);
            far_hashed_frame = Some(rgba);
        }
    }
    let mut far_noclip_frame: Option<Vec<u8>> = None;
    set_leaf(&mut world, idx, leaf, false, 0.0, false);
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            far_noclip_frame = Some(rgba);
        }
    }
    let far_cutoff_frame = far_cutoff_frame.expect("far cutoff-кадр снят");
    let far_hashed_frame = far_hashed_frame.expect("far hashed-кадр снят");
    let far_noclip_frame = far_noclip_frame.expect("far noclip-кадр снят");

    // (е) паритет рендер-путей: та же близкая поза, но forward+hashed —
    // кадр обязан быть близок к deferred+hashed (общий shading-стек).
    set_leaf(&mut world, idx, leaf, true, cutoff, true);
    pose(&mut world);
    let mut forward_frame: Option<Vec<u8>> = None;
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("forward_hashed.png"), &rgba);
            forward_frame = Some(rgba);
        }
    }
    let forward_frame = forward_frame.expect("forward-кадр снят");

    // (г) hashed обратно (deferred) + ShadowVis: крона отбрасывает тень.
    // Ракурс — сверху вниз на зону приземления тени (за деревом по
    // горизонтали против солнца), а не на саму крону.
    set_leaf(&mut world, idx, leaf, true, cutoff, false);
    world.set_free_camera(glam::vec3(6.0, 24.0, 16.0), glam::vec3(-6.0, 0.0, -8.0));
    let mut shadow_frame: Option<Vec<u8>> = None;
    for i in 0..8 {
        world.update(1.0 / 60.0);
        if i == 7 {
            let mut snapshot =
                world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
            snapshot.debug_view = graphon_render::DebugView::ShadowVis;
            let rgba =
                snapshot_rgba(&snapshot, &device, &queue, &mut renderer, &view, &target);
            save_png(&dir.join("shadow_vis.png"), &rgba);
            shadow_frame = Some(rgba);
        } else {
            let _ = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        }
    }
    let shadow_frame = shadow_frame.expect("shadow-кадр снят");
    device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");

    // ── Шаг 5: метрики. Покрытие — через область среза: пиксели, которых
    // нет относительно «срез выключен». Паритет hashed/cutoff — те же
    // тексели листвы, тот же порог; пространственный паттерн разный. ──
    assert!(
        flicker_worst < 1.0,
        "неподвижная камера: межкадровое мерцание {flicker_worst:.3}/255 ≥ 1"
    );
    let removed_cutoff = diff_pixels(&cutoff_frame, &noclip_frame);
    let removed_hashed = diff_pixels(&hashed_frame, &noclip_frame);
    let d_hashed_cutoff = frame_diff(&hashed_frame, &cutoff_frame);
    log::info!(
        "срез: cutoff убрал {removed_cutoff} px, hashed убрал {removed_hashed} px; diff(h,c)={d_hashed_cutoff:.2}"
    );
    assert!(
        removed_cutoff > 1_000,
        "жёсткий срез ничего не убрал ({removed_cutoff} px) — фикстура без альфы?"
    );
    assert!(
        removed_hashed > removed_cutoff / 2 && removed_hashed < removed_cutoff.saturating_mul(2),
        "покрытие hashed ({removed_hashed}) разошлось с cutoff ({removed_cutoff}) — крона «взорвалась» или аннигилировала?"
    );
    assert!(
        d_hashed_cutoff > 0.3,
        "hashed-кадр == cutoff-кадру ({d_hashed_cutoff:.3}) — hashed-ветка не работает?"
    );
    // (г) ShadowVis: тёмные пиксели = пиксели в тени; крона обязана дать
    // заметную теневую площадь (толерантно: доля от среза листвы).
    let shadow_dark = shadow_frame
        .chunks_exact(4)
        .filter(|px| (px[0] as u32) + (px[1] as u32) + (px[2] as u32) < 300)
        .count();
    assert!(
        shadow_dark > removed_hashed / 8,
        "тень кроны не читается в ShadowVis: тёмных {shadow_dark} при срезе листвы {removed_hashed}"
    );
    // (д) дистанция: мип усреднил альфу кроны ниже порога 0.5 — жёсткий
    // срез убирает крону ПОЧТИ ЦЕЛИКОМ, hashed сохраняет долю покрытия
    // (именно за этим scaled-вариант и ставился).
    let removed_far_cutoff = diff_pixels(&far_cutoff_frame, &far_noclip_frame);
    let removed_far_hashed = diff_pixels(&far_hashed_frame, &far_noclip_frame);
    log::info!(
        "дистанция: cutoff убрал {removed_far_cutoff} px, hashed убрал {removed_far_hashed} px"
    );
    assert!(
        removed_far_cutoff > 500,
        "дальний cutoff ничего не убрал ({removed_far_cutoff} px) — ракурс мимо кроны?"
    );
    assert!(
        removed_far_hashed < removed_far_cutoff * 85 / 100
            && removed_far_hashed > removed_far_cutoff / 7,
        "scaled-аннигиляция на дистанции: hashed убрал {removed_far_hashed} vs cutoff {removed_far_cutoff} (ожидалось заметно МЕНЬШЕ, но не пусто)"
    );
    // (е) паритет рендер-путей: forward+hashed ≈ deferred+hashed.
    let d_paths = frame_diff(&forward_frame, &hashed_frame);
    log::info!("diff(deferred, forward) = {d_paths:.2}/255");
    assert!(
        d_paths < 4.0,
        "рендер-пути разошлись: diff(deferred, forward) = {d_paths:.2}/255 ≥ 4"
    );
    log::info!(
        "шаг 5 ок: мерцание {flicker_worst:.3}/255, срез {removed_hashed}/{removed_cutoff} px, дистанция {removed_far_hashed}/{removed_far_cutoff} px, shadowvis тёмных {shadow_dark} px; PNG в {dir:?}"
    );
}
