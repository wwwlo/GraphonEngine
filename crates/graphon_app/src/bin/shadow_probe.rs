//! Диагностика теней: облёт сцены камерой с замером яркости в фиксированных
//! мировых точках тени глиняного куба. Тень статики не должна зависеть от
//! позы камеры; межпозовая вариация = «тень уезжает/пропадает».
//! Запуск: `cargo run -p graphon_app --bin shadow_probe` (PNG — в artifacts/).

use std::sync::mpsc;

use glam::{vec2, vec3, Mat4, Vec3};
use graphon_app::world::World;
use graphon_render::mesh::MeshId;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Кадров прогрева на позу: истории TAA/теневого TAA сходятся (0.85^40 < 0.1%).
const SETTLE_FRAMES: usize = 40;

/// Точки пробы — верх плашек-приёмников вдоль тени куба (солнце 10:00 ≈
/// (0.500, 0.487, 0.716), высота ~29°; кончик тени куба ~d≈3.9 от центра —
/// с учётом вылета углов верхней грани, повёрнутой на 0.6 рад).
const POINTS: [(&str, Vec3); 3] = [
    ("плашка в тени  d=1.5", vec3(-0.859, 0.02, -1.230)),
    ("плашка в тени  d=2.0", vec3(-1.146, 0.02, -1.640)),
    ("контроль свет  d=4.6", vec3(-2.636, 0.02, -3.772)),
];

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("shadow probe device"),
        // Лимиты — desktop_limits() (5-MRT GBuffer + текстуры композита).
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("probe target"),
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
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probe readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("не удалось создать artifacts/");

    let taa_on = std::env::var("GRAPHON_TAA").as_deref() != Ok("0");

    // GRAPHON_TOPDOWN=1 — референс-сценарий «Blender»: камера вертикально
    // над кубом, солнце 45°, тень должна лечь вплотную тёмным квадратом.
    let poses: Vec<(Vec3, Vec3)> = if std::env::var("GRAPHON_TOPDOWN").as_deref() == Ok("1") {
        vec![(vec3(-0.14, 8.0, 0.0), vec3(0.0, 0.0, 0.0))]
    } else {
        (0..12)
            .map(|i| {
                let a = i as f32 / 12.0 * std::f32::consts::TAU;
                (vec3(a.cos() * 9.5, 4.4, a.sin() * 9.5), vec3(0.0, 0.9, 0.0))
            })
            .collect()
    };

    let aspect = WIDTH as f32 / HEIGHT as f32;
    let mut samples: Vec<[f32; POINTS.len()]> = Vec::new();

    for (pi, (pos, look_at)) in poses.iter().enumerate() {
        let mut world = World::new();
        // Статичная сцена: фиксированный момент без дальнейшего update() —
        // прыгающий куб и огни заморожены, любая вариация = артефакт камеры.
        world.set_demo_time(1.15);
        world.update(1.0 / 60.0);
        world.taa_enabled = taa_on;
        world.fog_enabled = false;
        // Смоук-ручки теней (A/B между запусками): дальность, число каскадов,
        // размер источника PCSS (панель «Освещение» в редакторе).
        if let Some(d) = std::env::var("GRAPHON_SHADOW_MAX_DIST")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
        {
            world.shadows.max_distance = d;
        }
        if let Some(n) = std::env::var("GRAPHON_CASCADES")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
        {
            world.shadows.cascades = n.clamp(1, graphon_render::draw_list::SHADOW_CASCADES as u32);
        }
        if let Some(sz) = std::env::var("GRAPHON_SUN_SIZE")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
        {
            world.sun.sun_size = sz;
        }
        if std::env::var("GRAPHON_SHADOW_BLUR").as_deref() == Ok("0") {
            world.shadows.blur_enabled = false;
        }
        if let Some(r) = std::env::var("GRAPHON_SHADOW_BLUR_R")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
        {
            world.shadows.blur_radius = r;
        }
        // Чистый вердикт: экранные эффекты загружают debug-выход цветом.
        if std::env::var("GRAPHON_SHADOW_DEBUG").as_deref() == Ok("1") {
            world.gi_mode = graphon_app::world::GiMode::Off;
            world.ssr_enabled = false;
            world.cas_enabled = false;
        }
        // Плашки-приёмники в зоне тени куба: тонкие кубики 0.3×0.01×0.3,
        // видимые из всех поз (замерный луч бьёт в их верх без перекрытий).
        // d=1.5 и 2.0 — внутри тени куба (кончик ~3.9), d=4.6 — свет.
        let scene_instance_count = world.instances.len();
        {
            let dir = vec3(-0.573, 0.0, -0.820);
            for d in [1.5f32, 2.0, 4.6] {
                let c = vec3(0.0, 0.8, 0.0) + dir * d;
                let m = Mat4::from_translation(vec3(c.x, 0.005, c.z))
                    * Mat4::from_scale(vec3(0.3, 0.01, 0.3));
                world.instances.push(graphon_app::world::WorldObject {
                    component_metadata: Default::default(),
                    gameplay: Default::default(),
                    nav_source: false,
                    sound_surfaces: Default::default(),
                    footsteps: None,
                    interactable: None,
                    grass: None,
                    scatter: None,
                    id: graphon_app::scene::new_scene_id(),
                    name: format!("Плашка {d}"),
                    parent: None,
                    tags: Vec::new(),
                    layer: 0,
                    local: m,
                    physics: None,
                    ragdoll: false,
                    script_params: std::collections::BTreeMap::new(),
                    behavior_graph: Vec::new(),
                    enabled: true,
                    instance: graphon_app::world::MeshInstance {
                        reflection_probes: Default::default(),
                        reflection_probe_anchor: 0,
                        lod_override: None,
                        mesh: MeshId::CUBE,
                        transform: m,
                        prev_transform: m,
                        material: graphon_render::snapshot::MaterialSnapshot {
                            albedo: vec3(0.2, 0.2, 0.2),
                            roughness: 0.9,
                            metalness: 0.0,
                            emissive_intensity: 0.0,
                            checker: false,
                            transmission: 0.0,
                            sss_gain: 1.0,
                            ior: 1.5,
                            glass_depth: true,
                            cull: Default::default(),
                            texture: 0,
                            texture_normal: 0,
                            texture_mr: 0,
                            texture_emissive: 0,
                            texture_height: 0,
                            tess: None,
                            alpha_cutoff: 0.0,
                            forward: false,
                            alpha_hashed: false,
                            fade_distance: 0.0,
                            shader: 0,
                            sg_params_key: 0,
                            sg_statics_key: 0,
                            material_asset: 0,
                            planar_plane_id: None,
                            base_pass: true,
                        },
                        transparent: false,
                        cast_shadows: true,
                        surface_mats: std::collections::BTreeMap::new(),
                        surface_params: std::collections::BTreeMap::new(),
                        morph_weights: Vec::new(),
                        sg_params: std::collections::BTreeMap::new(),
                        material_params: std::collections::BTreeMap::new(),
                        material_asset: 0,
                    },

                    canvas: None,
                });
            }
        }
        // По умолчанию — финальная картинка; GRAPHON_SHADOW_DEBUG=1 включает
        // чистый теневой вердикт light.wgsl (misc.w: 1 видимость, 2 z, 3 uv).
        if std::env::var("GRAPHON_SHADOW_DEBUG").as_deref() == Ok("1") {
            world.shadow_debug = true;
            world.shadow_debug_level = std::env::var("GRAPHON_SHADOW_LEVEL")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(1.0);
        }
        world.set_free_camera(*pos, *look_at);

        for _ in 0..SETTLE_FRAMES {
            let snapshot = world.extract(aspect, FOV_DEG, NEAR, FAR);
            let commands = renderer.render(
                &device,
                &queue,
                &snapshot,
                &target_view,
                (WIDTH, HEIGHT),
                false,
            );
            queue.submit([commands]);
        }
        let snapshot = world.extract(aspect, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );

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
        queue.submit([commands, encoder.finish()]);
        let (tx, rx) = mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").expect("map failed");
        let data = readback.slice(..).get_mapped_range().expect("map failed");

        let mut frame_samples = [0.0f32; POINTS.len()];
        for (si, (_, world_point)) in POINTS.iter().enumerate() {
            // Луч замера может быть перекрыт геометрией сцены (плашки с
            // подветренной стороны): в пиксель попадает чужая грань, а не
            // плашка — такое измерение помечается NaN и вердикт не участвует.
            if segment_blocked(&world, scene_instance_count, *pos, *world_point) {
                frame_samples[si] = f32::NAN;
                continue;
            }
            let clip = snapshot.camera.view_proj * world_point.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
            let px = (
                ((uv.x * WIDTH as f32) as i32).clamp(0, WIDTH as i32 - 1) as u32,
                ((uv.y * HEIGHT as f32) as i32).clamp(0, HEIGHT as i32 - 1) as u32,
            );
            let off = ((px.1 * WIDTH + px.0) * 4) as usize;
            // BGRA → яркость максимумом по каналам.
            frame_samples[si] = data[off].max(data[off + 1]).max(data[off + 2]) as f32 / 255.0;
        }
        samples.push(frame_samples);

        save_png(
            &out_dir.join(format!("shadow_probe_pose_{pi:02}.png")),
            &data,
        );
        drop(data);
        readback.unmap();

        // Атлас — для пары контрастных поз (сломанная 03, рабочая 09):
        // дамп + CPU-реплей математики марша.
        if pi == 0 || pi == 3 || pi == 9 {
            let (atlas_size, atlas) = dump_atlas(&device, &queue, &renderer, out_dir, pi);
            cpu_replay(&world, &snapshot, &atlas, atlas_size, pi);
        }

        log::info!(
            "поза {pi:02} yaw {:+.2}: {}",
            (look_at - *pos).z.atan2((look_at - *pos).x),
            POINTS
                .iter()
                .zip(frame_samples)
                .map(|((name, _), b)| if b.is_nan() {
                    format!("{name}=перекрыт")
                } else {
                    format!("{name}={b:.3}")
                })
                .collect::<Vec<_>>()
                .join("  ")
        );
    }

    // Вердикт: у стабильной тени межпозовая вариация мала (перекрытые
    // измерения NaN не участвуют).
    log::info!(
        "=== вердикт (taa={}) ===",
        if taa_on { "on" } else { "off" }
    );
    for (si, (name, _)) in POINTS.iter().enumerate() {
        let col: Vec<f32> = samples
            .iter()
            .map(|s| s[si])
            .filter(|v| v.is_finite())
            .collect();
        if col.is_empty() {
            log::info!("{name}: все позы перекрыты — точки не видны с орбиты");
            continue;
        }
        let mn = col.iter().cloned().fold(f32::MAX, f32::min);
        let mx = col.iter().cloned().fold(f32::MIN, f32::max);
        let spread = if mx > 1e-4 { (mx - mn) / mx } else { 0.0 };
        log::info!(
            "{name}: min {mn:.3} max {mx:.3} разброс {:.0}% (поз {})",
            spread * 100.0,
            col.len()
        );
    }
}

/// Перекрыт ли отрезок камера→точка геометрией сцены до `base_count`
/// инстансов (плашки-приёмники и земля-плоскость не считаются): кубы —
/// слагб-тест в локальном пространстве инстанса, сферы — квадратика.
/// Файловые меши (этап 7) — как сферы по описывающему радиусу: приёмник —
/// диагностический инструмент, консервативная аппроксимация допустима.
fn segment_blocked(world: &World, base_count: usize, eye: Vec3, point: Vec3) -> bool {
    world.instances[..base_count]
        .iter()
        .enumerate()
        .any(|(i, obj)| {
            if i == 0 || obj.instance.mesh == MeshId::PLANE {
                return false; // горизонтальная земля отрезок сверху не ловит
            }
            let inv = obj.instance.transform.inverse();
            let a = inv.transform_point3(eye);
            let d = inv.transform_point3(point) - a;
            if obj.instance.mesh == MeshId::CUBE {
                let (mut t_min, mut t_max) = (0.0f32, 1.0f32);
                for ax in 0..3 {
                    let (o, dir) = (a[ax], d[ax]);
                    if dir.abs() < 1e-9 {
                        if o.abs() > 0.5 {
                            return false;
                        }
                    } else {
                        let (t0, t1) = ((-0.5 - o) / dir, (0.5 - o) / dir);
                        t_min = t_min.max(t0.min(t1));
                        t_max = t_max.min(t0.max(t1));
                    }
                }
                return t_min <= t_max;
            }
            // Сферы и файловые меши: квадратика по юнит-сфере.
            let dd = d.dot(d);
            let b = a.dot(d);
            let c = a.dot(a) - 1.0; // юнит-сфера
            let disc = b * b - dd * c;
            if disc < 0.0 {
                return false;
            }
            let sq = disc.sqrt();
            let (t0, t1) = ((-b - sq) / dd, (-b + sq) / dd);
            t1 >= 0.0 && t0 <= 1.0
        })
}

/// Дамп теневого атласа (depth → серое по min/max, 1.0 = пусто) + возврат
/// глубин для CPU-реплея.
fn dump_atlas(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &Renderer,
    out_dir: &std::path::Path,
    pose: usize,
) -> (usize, Vec<f32>) {
    // Фактический размер атласа рендера (cascade_size настраиваемый с
    // aca3faa, атлас = 2×карта; частичный copy по Depth32Float wgpu 30
    // не разрешает — копируем ровно целиком).
    let atlas_tex = renderer.shadow_atlas();
    let size = atlas_tex.width();
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("atlas readback"),
        size: (size * size * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: renderer.shadow_atlas(),
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::DepthOnly,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::channel();
    let slice = buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = slice.get_mapped_range().expect("map failed");
    let mut mins = f32::MAX;
    let mut maxs = f32::MIN;
    let depths: Vec<f32> = data
        .chunks_exact(4)
        .map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
        .inspect(|&d| {
            if d < mins {
                mins = d;
            }
            if d > maxs {
                maxs = d;
            }
        })
        .collect();
    let range = (maxs - mins).max(1e-6);
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    for (px, &d) in rgba.chunks_exact_mut(4).zip(depths.iter()) {
        let v = (((d - mins) / range) * 255.0) as u8;
        px[0] = v;
        px[1] = v;
        px[2] = v;
        px[3] = 255;
    }
    drop(data);
    buf.unmap();
    let path = out_dir.join(format!("shadow_atlas_pose_{pose:02}.png"));
    let file = std::fs::File::create(&path).expect("создать атлас");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size, size);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .expect("png header")
        .write_image_data(&rgba)
        .expect("png данные");
    log::info!(
        "атлас позы {pose}: depth {mins:.3}..{maxs:.3} → {}",
        path.display()
    );
    (size as usize, depths)
}

/// Глубина ближайшего текселя для исходной мировой точки. Зазор в метрах
/// помогает найти пустой атлас. Фильтр видимости и смещения приёмника
/// оцениваются отдельно в GPU-проходе.
fn cpu_replay(
    _world: &World,
    snapshot: &graphon_render::RenderSnapshot,
    atlas: &[f32],
    atlas_size: usize,
    pose: usize,
) {
    use graphon_render::csm::fit_cascades;
    let cam = &snapshot.camera;
    let sun = snapshot.sun.unwrap().dir_to_light;
    let sh = snapshot.shadows.validated();
    let far_shadow = FAR.min(sh.max_distance.max(NEAR + 1.0));
    let splits = sh.split_distances_for(far_shadow);
    let csm = fit_cascades(&cam, sun, &splits, sh.near_pad, sh.tile_size());
    let sample = |uv_tile: glam::Vec2| -> f32 {
        let x = ((uv_tile.x * atlas_size as f32) as usize).clamp(0, atlas_size - 1);
        let y = ((uv_tile.y * atlas_size as f32) as usize).clamp(0, atlas_size - 1);
        atlas[y * atlas_size + x]
    };
    let probe = |name: &str, p: Vec3| {
        let view_dist = -(cam.view * p.extend(1.0)).z;
        let Some(k) = csm.iter().position(|c| view_dist <= c.split_far) else {
            log::info!("реплей позы {pose} {name}: вне дальности теней");
            return;
        };
        let vp = csm[k].view_proj;
        let c4 = vp * p.extend(1.0);
        let z = c4.z;
        let ndc = c4.truncate() / c4.w;
        let uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        let uv_tile = uv * 0.5 + vec2((k % 2) as f32, (k / 2) as f32) * 0.5;
        let d_atlas = sample(uv_tile);
        let depth_per_meter = vec3(vp.x_axis.z, vp.y_axis.z, vp.z_axis.z).length();
        let gap = (d_atlas - z) / depth_per_meter;
        // Экранный uv (для сверки с PNG-пикселем debug-выхода).
        let sc = snapshot.camera.view_proj * p.extend(1.0);
        let sndc = sc.truncate() / sc.w;
        let suv = vec2(sndc.x * 0.5 + 0.5, 0.5 - sndc.y * 0.5);
        log::info!(
            "реплей позы {pose} {name}: k={k} vd={view_dist:.1} z={z:.4} uv=({:.2},{:.2}) d_атл={d_atlas:.4} зазор={gap:+.3} экран=({:.3},{:.3})",
            uv.x,
            uv.y,
            suv.x,
            suv.y
        );
    };
    log::info!(
        "реплей позы {pose}: радиусы {:?} сплиты {:?}",
        csm.iter()
            .map(|c| (c.radius * 100.0).round() / 100.0)
            .collect::<Vec<_>>(),
        csm.iter()
            .map(|c| (c.split_far * 100.0).round() / 100.0)
            .collect::<Vec<_>>(),
    );
    probe("плашка d=1.5  ", vec3(-0.859, 0.02, -1.230));
    probe("плашка d=2.0  ", vec3(-1.146, 0.02, -1.640));
    probe("контроль d=4.6", vec3(-2.636, 0.02, -3.772));
}

fn save_png(path: &std::path::Path, rgba_bgra: &[u8]) {
    let mut rgba = rgba_bgra.to_vec();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let file = std::fs::File::create(path).expect("создать файл");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(&rgba).expect("png данные");
}
