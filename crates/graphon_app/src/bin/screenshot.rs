//! Offscreen-рендер тест-сцены в PNG для каждого debug view — визуальная
//! проверка конвейера без окна (CI/отладка): `cargo run -p graphon_app --bin screenshot`.

use std::sync::mpsc;

use graphon_app::world::{GiMode, World};
use graphon_render::{DebugView, Renderer};

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let info = adapter.get_info();
    let hardware = info.device_type != wgpu::DeviceType::Cpu;
    log::info!(
        "screenshot hardware_gpu={hardware} adapter={} type={:?} backend={:?} driver={} ({})",
        info.name,
        info.device_type,
        info.backend,
        info.driver,
        info.driver_info
    );
    if std::env::var("GRAPHON_REQUIRE_HARDWARE").as_deref() == Ok("1") {
        assert!(hardware, "hardware screenshot required; got {info:?}");
    }
    // Test harness opt-in: match the native editor HDR path without changing
    // the default screenshot format or any editor/project setting.
    let mut required_features = graphon_gfx::hybrid_refraction_features(&adapter);
    if std::env::var("GRAPHON_SCREENSHOT_NATIVE_HDR").as_deref() == Ok("1") {
        let hdr_format = graphon_gfx::pick_light_buffer_format(&adapter);
        graphon_render::passes::gbuffer::init_light_buffer_format(hdr_format);
        required_features |= adapter.features() & wgpu::Features::RG11B10UFLOAT_RENDERABLE;
        log::info!("screenshot native HDR format={hdr_format:?}");
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("screenshot device"),
        required_features,
        // 5-MRT GBuffer — см. комментарий в graphon_gfx::Gfx::new.
        // Лимиты — desktop_limits() (5-MRT GBuffer + текстуры композита).
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let render_scale = std::env::var("GRAPHON_SCALE")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(1.0);
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), render_scale);
    // Test harness only: stress the allocator without changing project/editor settings.
    if let Some(bytes) = std::env::var("GRAPHON_SCREENSHOT_HYBRID_BUDGET_BYTES")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        renderer.set_hybrid_refraction_budget(bytes);
    }

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("screenshot target"),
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
        label: Some("screenshot readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("не удалось создать artifacts/");

    // Path tracer: сколько кадров копить перед дампом (сходимость).
    let pt_frames = std::env::var("GRAPHON_PT_FRAMES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(256);

    // Прогрев temporal-цепочек (TAA, теневая история) до стеди-стейта:
    // GRAPHON_WARMUP=N кадров тем же видом перед снимком (по умолчанию 2).
    let warmup_frames = std::env::var("GRAPHON_WARMUP")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(2);

    let make_world = |view: DebugView| {
        let mut world = World::new();
        // Смоук-хук 23b: GRAPHON_SCENE=path.ges — загрузить сцену из файла
        // (behavior_smoke и пр.: поведения/скрипты едут из .ges).
        if let Ok(path) = std::env::var("GRAPHON_SCENE") {
            let reg = graphon_app::asset_ids::AssetRegistry::scan(std::path::Path::new(
                graphon_app::asset_ids::ASSETS_ROOT,
            ));
            let scene = graphon_app::scene::SceneData::load(
                &graphon_app::gltf::resolve_asset_path(&path).to_string_lossy(),
                &reg,
            );
            match scene {
                Ok(s) => world = World::from_scene_in(&s, &reg),
                Err(e) => log::warn!("GRAPHON_SCENE: {e} — демо-сцена"),
            }
        }
        // Стресс-тест фазы 5: GRAPHON_ROCKS=N — поле из N «камней».
        if let Ok(n) = std::env::var("GRAPHON_ROCKS") {
            if let Ok(n) = n.parse::<usize>() {
                world.populate_rocks(n);
            }
        }
        // Фиксированный момент: орбита камеры в хорошем ракурсе, тёплый свет сбоку.
        // GRAPHON_TIME=N — другой момент орбиты (другая поза) для A/B-сравнений.
        world.set_demo_time(
            std::env::var("GRAPHON_TIME")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(1.15),
        );
        world.update(1.0 / 60.0);
        // Секвенсор (.geseq): GRAPHON_SEQ_TIME=N — поза сцены на N секунд
        // таймлайна (A/B-снимки камеры/света/поста без Play).
        if let Ok(t) = std::env::var("GRAPHON_SEQ_TIME") {
            match t.parse::<f32>() {
                Ok(t) => world.sequence_seek(t),
                Err(_) => log::warn!("GRAPHON_SEQ_TIME: ожидалось число секунд"),
            }
        }
        // Play mode (этап 21/22): GRAPHON_PLAY=1 — рендер из игровой камеры
        // + физическая симуляция (тела .ges падают в сеттле). Хук ДО
        // GRAPHON_SETTLE: куб успевает упасть до снимка.
        if std::env::var("GRAPHON_PLAY").as_deref() == Ok("1") {
            world.start_play();
            let mut input = graphon_app::input::InputState::default();
            input.move_forward = 0.5;
            world.play_update(&input, 1.0 / 60.0);
        }
        // GRAPHON_EYE=x,y,z (+ GRAPHON_LOOK=x,y,z, дефолт 0,0,0) —
        // произвольная камера для диагностических ракурсов.
        if let Ok(eye) = std::env::var("GRAPHON_EYE") {
            let parse = |s: &str| -> Option<[f32; 3]> {
                let mut it = s.split(',').filter_map(|v| v.trim().parse::<f32>().ok());
                Some([it.next()?, it.next()?, it.next()?])
            };
            let look = std::env::var("GRAPHON_LOOK").unwrap_or_else(|_| "0,0,0".into());
            match (parse(&eye), parse(&look)) {
                (Some(p), Some(t)) => {
                    world.set_free_camera(p.into(), t.into());
                }
                _ => log::warn!("GRAPHON_EYE/GRAPHON_LOOK: ожидался формат x,y,z"),
            }
        }
        // GRAPHON_SETTLE=N — N дополнительных тиков мира перед накоплением:
        // камера от времени отвязана (set_demo_time), а огни/прыгун — нет.
        // Так эталон «сошедшийся кадр финального состояния свипа» снимается
        // тем же ракурсом, что и сам свип (GRAPHON_SETTLE=127 для 128 кадров).
        if let Ok(n) = std::env::var("GRAPHON_SETTLE") {
            if let Ok(n) = n.parse::<usize>() {
                for _ in 0..n {
                    world.update(1.0 / 60.0);
                }
            }
        }
        // Детерминированная скин-поза (этап 13d): GRAPHON_ANIM_TIME=N —
        // ПОСЛЕДНИЙ тик перед extract (update сдвинул клипы на 1/60 — seek
        // возвращает точное время). GRAPHON_ANIM_CLIP выбирает клип в new().
        if let Ok(t) = std::env::var("GRAPHON_ANIM_TIME") {
            if let Ok(t) = t.parse::<f32>() {
                world.seek_anim(t);
            }
        }
        world.debug_view = view;
        // Диагностический режим: GRAPHON_SUN=0 — рендер без солнца (проверка теней).
        if std::env::var("GRAPHON_SUN").as_deref() == Ok("0") {
            world.sun.intensity = 0.0;
        }
        // Диагностический режим: GRAPHON_TAA=0 — отключить TAA (A/B-сравнение).
        if std::env::var("GRAPHON_TAA").as_deref() == Ok("0") {
            world.taa_enabled = false;
        }
        // Диагностика LOD (49c): GRAPHON_LOD=0 — выключить выбор уровня;
        // GRAPHON_LOD_BIAS=N — смещение порогов (отрицательное — грубее).
        if std::env::var("GRAPHON_LOD").as_deref() == Ok("0") {
            world.lod_enabled = false;
        }
        if let Ok(b) = std::env::var("GRAPHON_LOD_BIAS") {
            if let Ok(b) = b.parse::<f32>() {
                world.lod_bias = b;
            }
        }
        // HDRI-небо: GRAPHON_SKY=textures/...exr — equirect в sky-пасс
        // (A/B с процедурным градиентом; GRAPHON_SKY_INTENSITY — яркость).
        if let Ok(rel) = std::env::var("GRAPHON_SKY") {
            if let Err(e) = world.select_sky_hdri(rel) {
                log::warn!("GRAPHON_SKY: {e}");
            }
        }
        if let Ok(v) = std::env::var("GRAPHON_SKY_INTENSITY") {
            world.sky_env_intensity = v.parse::<f32>().unwrap_or(1.0);
        }
        // GRAPHON_FOG=0 / GRAPHON_DECALS=0 — A/B тумана и декалей.
        // GRAPHON_PARTICLES=0 — A/B частиц (этап 17).
        if std::env::var("GRAPHON_PARTICLES").as_deref() == Ok("0") {
            world.particles_enabled = false;
        }
        if std::env::var("GRAPHON_FOG").as_deref() == Ok("0") {
            world.fog_enabled = false;
        }
        if std::env::var("GRAPHON_DECALS").as_deref() == Ok("0") {
            world.decals.clear();
        }
        if std::env::var("GRAPHON_SSR").as_deref() == Ok("0") {
            world.ssr_enabled = false;
        }
        // A/B порога трассировки: 0.5 — дефолт, 1.0 — все roughness.
        if let Ok(v) = std::env::var("GRAPHON_SSR_ROUGHNESS") {
            if let Ok(v) = v.parse::<f32>() {
                if v.is_finite() {
                    world.ssr_roughness_threshold = v.clamp(0.0, 1.0);
                }
            }
        }
        // A/B темпорального накопителя SSR (Этап 3 плана «аналог HDRP»).
        if std::env::var("GRAPHON_SSR_TEMPORAL").as_deref() == Ok("0") {
            world.ssr_temporal_enabled = false;
        }
        // A/B reflection-проб (Этап 4 плана «аналог HDRP»): дефолт ВЫКЛ —
        // включение через =1; позиция/радиус сцены проб задаются
        // GRAPHON_PROBE=x,y,z,radius (несколько — через точку с запятой).
        if std::env::var("GRAPHON_REFLECTION_PROBES").as_deref() == Ok("1") {
            world.reflection_probes_enabled = true;
        }
        if let Ok(v) = std::env::var("GRAPHON_PROBE") {
            for spec in v.split(';') {
                let nums: Vec<f32> = spec
                    .split(',')
                    .filter_map(|s| s.trim().parse::<f32>().ok())
                    .collect();
                if nums.len() >= 3 {
                    // Пробы — ноды иерархии (план «отражения объектами
                    // сцены»): A/B-спек заводится корневой нодой.
                    let local = glam::Mat4::from_translation(glam::vec3(nums[0], nums[1], nums[2]));
                    world
                        .reflection_probe_nodes
                        .push(graphon_app::world::ReflectionProbeNode {
                            id: 9_000_000 + world.reflection_probe_nodes.len() as u64,
                            name: "Проба A/B".into(),
                            local,
                            transform: local,
                            radius: nums.get(3).copied().unwrap_or(10.0),
                            blend_distance: nums.get(4).copied().unwrap_or(1.0),
                            intensity: nums.get(5).copied().unwrap_or(1.0),
                            ..Default::default()
                        });
                    world.recompute_hierarchy();
                }
            }
        }
        if std::env::var("GRAPHON_ENV_SPEC").as_deref() == Ok("0") {
            world.env_spec_enabled = false;
        }
        if std::env::var("GRAPHON_PLANAR").as_deref() == Ok("1") {
            world.planar_reflections_enabled = true;
        }
        // Тени солнца внутри отражения (Э4): A/B — GRAPHON_PLANAR_SHADOWS=1.
        if std::env::var("GRAPHON_PLANAR_SHADOWS").as_deref() == Ok("1") {
            world.planar_shadows_enabled = true;
        }
        // Доля кадра под таргет зеркала (Э2 плана снятия ограничений):
        // A/B качества planar — GRAPHON_PLANAR_SCALE=0.25…1.0.
        if let Ok(offset) = std::env::var("GRAPHON_PLANAR_OFFSET") {
            if let Ok(offset) = offset.parse::<f32>() {
                if offset.is_finite() {
                    world.planar_plane_y = offset;
                }
            }
        }
        if let Ok(v) = std::env::var("GRAPHON_PLANAR_SCALE") {
            if let Ok(scale) = v.parse::<f32>() {
                world.planar_reflection_scale = scale;
            }
        }
        // Нормаль плоскости зеркала (Э3): «x,y,z» — A/B произвольной
        // ориентации (стена/наклон). Мусор — игнор (дефолт вверх).
        if let Ok(v) = std::env::var("GRAPHON_PLANAR_NORMAL") {
            let parts: Vec<f32> = v
                .split(',')
                .filter_map(|s| s.trim().parse::<f32>().ok())
                .collect();
            if parts.len() == 3 && parts.iter().all(|f| f.is_finite()) {
                world.planar_plane_normal = glam::vec3(parts[0], parts[1], parts[2]);
            }
        }
        if std::env::var("GRAPHON_CAS").as_deref() == Ok("0") {
            world.cas_enabled = false;
        }
        // GRAPHON_DLAA=1/0 — вкл/выкл DLAA (A/B пост-стека);
        // GRAPHON_DLAA_DEBUG=1 — жёлтая маска сработавших рёбер.
        if std::env::var("GRAPHON_DLAA").as_deref() == Ok("1") {
            world.dlaa_enabled = true;
        }
        if std::env::var("GRAPHON_DLAA").as_deref() == Ok("0") {
            world.dlaa_enabled = false;
        }
        if std::env::var("GRAPHON_DLAA_DEBUG").as_deref() == Ok("1") {
            world.dlaa_enabled = true;
            world.dlaa_debug = true;
        }
        // GRAPHON_DLAA_STRENGTH=N — сила DLAA 0..1 (вкл. автоматически).
        if let Ok(v) = std::env::var("GRAPHON_DLAA_STRENGTH") {
            world.dlaa_enabled = true;
            world.post.dlaa_strength = v.parse::<f32>().unwrap_or(1.0);
        }
        // GRAPHON_SMAA=1/0 — вкл/выкл SMAA (A/B пост-стека);
        // GRAPHON_SMAA_DEBUG=1 — визуализация весов бленда;
        // GRAPHON_SMAA_THRESHOLD=N — порог детекции рёбер (вкл. автоматически);
        // GRAPHON_SMAA_STRENGTH=N — сила бленда 0..2 (вкл. автоматически).
        if std::env::var("GRAPHON_SMAA").as_deref() == Ok("1") {
            world.smaa_enabled = true;
        }
        if std::env::var("GRAPHON_SMAA").as_deref() == Ok("0") {
            world.smaa_enabled = false;
        }
        if std::env::var("GRAPHON_SMAA_DEBUG").as_deref() == Ok("1") {
            world.smaa_enabled = true;
            world.smaa_debug = true;
        }
        if let Ok(v) = std::env::var("GRAPHON_SMAA_THRESHOLD") {
            world.smaa_enabled = true;
            world.post.smaa_threshold = v.parse::<f32>().unwrap_or(0.05);
        }
        if let Ok(v) = std::env::var("GRAPHON_SMAA_STRENGTH") {
            world.smaa_enabled = true;
            world.post.smaa_strength = v.parse::<f32>().unwrap_or(1.0);
        }
        // GRAPHON_DOF=N — макс. CoC в пикселях (0 = выкл), GRAPHON_DOF_FOCUS
        // — дистанция фокуса в мировых единицах.
        if let Ok(v) = std::env::var("GRAPHON_DOF") {
            world.post.dof_max_coc = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_DOF_FOCUS") {
            world.post.dof_focus_dist = v.parse::<f32>().unwrap_or(8.0);
        }
        // GRAPHON_VOLUMES=0 — убрать локальные туманные объёмы (A/B).
        if std::env::var("GRAPHON_VOLUMES").as_deref() == Ok("0") {
            world.fog_volume_nodes.clear();
        }
        // GRAPHON_GODRAYS=N — множитель солнечного инскаттера тумана
        // (0 = выкл, 1 = физичный дефолт; >1 — усиленные шахты).
        if let Ok(v) = std::env::var("GRAPHON_GODRAYS") {
            world.post.godrays_strength = v.parse::<f32>().unwrap_or(1.0);
        }
        // GRAPHON_FLARES=N — сила sun lens flares; GRAPHON_ANAMORPHIC=N —
        // сила горизонтального стрейча.
        if let Ok(v) = std::env::var("GRAPHON_FLARES") {
            world.post.flare_intensity = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_ANAMORPHIC") {
            world.post.anamorphic_intensity = v.parse::<f32>().unwrap_or(0.0);
        }
        // GRAPHON_AUTOEXPOSURE=1 — автоэкспозиция (0 = ручная, дефолт).
        if let Ok(v) = std::env::var("GRAPHON_AUTOEXPOSURE") {
            world.post.auto_exposure = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_EXPOSURE_KEY") {
            world.post.exposure_key = v
                .parse::<f32>()
                .unwrap_or(graphon_render::snapshot::DEFAULT_EXPOSURE_KEY);
        }
        // GRAPHON_BLOOM=0 — выключить; =N — интенсивность (A/B пост-стека).
        if let Ok(v) = std::env::var("GRAPHON_BLOOM") {
            world.post.bloom_intensity = v.parse::<f32>().unwrap_or(0.0);
        }
        // GRAPHON_PURKINJE=N / GRAPHON_DALTONIZE=N — сила креатив-эффектов.
        if let Ok(v) = std::env::var("GRAPHON_PURKINJE") {
            world.post.purkinje = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_DALTONIZE") {
            world.post.daltonize = v.parse::<f32>().unwrap_or(0.0);
        }
        // Оптика финала (Beautify): CA, зерно, пикселизация, полосы,
        // пресеты зрения, рамка.
        if let Ok(v) = std::env::var("GRAPHON_CA") {
            world.post.ca_strength = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_GRAIN") {
            world.post.grain_intensity = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_PIXELATE") {
            world.post.pixelate = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_BANDS") {
            world.post.bands = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_NV") {
            world.post.night_vision = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_THERMAL") {
            world.post.thermal = v.parse::<f32>().unwrap_or(0.0);
        }
        if let Ok(v) = std::env::var("GRAPHON_FRAME") {
            world.post.frame_width = v.parse::<f32>().unwrap_or(0.0);
        }
        // GRAPHON_GI_MODE=webray|ssrtgi|off — прямой выбор непрямого
        // осветителя (parные флаги ниже — совместимость).
        if let Ok(mode) = std::env::var("GRAPHON_GI_MODE") {
            match GiMode::parse(&mode) {
                Some(m) => world.gi_mode = m,
                None => log::warn!("GRAPHON_GI_MODE: неизвестное значение {mode:?}"),
            }
        }
        // Гранулярные выключатели: GRAPHON_GI=0 — SSRTGI выкл,
        // GRAPHON_INDIRECT=0 — webray выкл; оба нуля = тип Off.
        let gi_off = std::env::var("GRAPHON_GI").as_deref() == Ok("0");
        let indirect_off = std::env::var("GRAPHON_INDIRECT").as_deref() == Ok("0");
        if indirect_off {
            world.gi_mode = if gi_off { GiMode::Off } else { GiMode::Ssrtgi };
        } else if gi_off {
            world.gi_mode = GiMode::Webray;
        }
        // GRAPHON_GLASS=0 — forward-пасс стекла выкл (A/B).
        if std::env::var("GRAPHON_GLASS").as_deref() == Ok("0") {
            world.glass_enabled = false;
        }
        // Headless A/B of the exact editor compositor preference.
        if let Ok(mode) = std::env::var("GRAPHON_TRANSPARENCY_MODE") {
            world.transparency_mode = match mode.as_str() {
                "auto" => graphon_render::snapshot::TransparencyMode::Auto,
                "weighted_oit" => graphon_render::snapshot::TransparencyMode::WeightedOit,
                "sorted" => graphon_render::snapshot::TransparencyMode::Sorted,
                "hybrid" => graphon_render::snapshot::TransparencyMode::Hybrid,
                _ => panic!("invalid GRAPHON_TRANSPARENCY_MODE: {mode}"),
            };
        }
        // GRAPHON_GLASS_DEPTH=0 — «стекло в глубине» выкл (A/B merged depth).
        if std::env::var("GRAPHON_GLASS_DEPTH").as_deref() == Ok("0") {
            world.glass_depth_enabled = false;
        }
        // GRAPHON_Z_PREPASS=0 — Z-prepass выкл (A/B бит-в-бит финальной
        // картинки: с prepass рендер обязан совпасть с выключенным).
        if std::env::var("GRAPHON_Z_PREPASS").as_deref() == Ok("0") {
            world.z_prepass_enabled = false;
        }
        // GRAPHON_MESH_BLEND=0 — mesh blend (depth fade) выкл (A/B бит-в-бит:
        // сцены без fade-материалов обязаны совпасть с выключенным).
        if std::env::var("GRAPHON_MESH_BLEND").as_deref() == Ok("0") {
            world.mesh_blend_enabled = false;
        }
        // GRAPHON_PT_TEMPORAL=0 — temporal-накопление трассировщика выкл
        // (возврат к сбросу истории при движении камеры) — A/B шума.
        if std::env::var("GRAPHON_PT_TEMPORAL").as_deref() == Ok("0") {
            world.pt_temporal_enabled = false;
        }
        // GRAPHON_PT_DENOISE=0 — пространственный денойз à-trous выкл
        // (сырой 1-spp сэмпл в накопитель) — A/B денойза.
        if std::env::var("GRAPHON_PT_DENOISE").as_deref() == Ok("0") {
            world.pt_denoise_enabled = false;
        }
        // GRAPHON_LIGHTS=N — обрезать число точечных света (A/B кластеризации).
        if let Ok(n) = std::env::var("GRAPHON_LIGHTS") {
            if let Ok(n) = n.parse::<usize>() {
                world.lights.truncate(n);
            }
        }
        // Одинаковые настройки теней для A/B между сценами (узел «Мир»):
        // GRAPHON_SHADOW_MAXDIST — дальность, SPLITS="a,b,c" — сплиты,
        // PAD — запас к солнцу, SIZE — разрешение карты на каскад,
        // BLUR=0 — выкл blur, BLUR_R — радиус blur.
        if let Some(d) = std::env::var("GRAPHON_SHADOW_MAXDIST")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
        {
            world.shadows.max_distance = d;
        }
        if let Some(s) = std::env::var("GRAPHON_SHADOW_SPLITS").ok() {
            let it: Vec<f32> = s
                .split(',')
                .filter_map(|t| t.trim().parse::<f32>().ok())
                .collect();
            if it.len() == 3 {
                world.shadows.splits = [it[0], it[1], it[2]];
            } else {
                log::warn!("GRAPHON_SHADOW_SPLITS: ожидалось a,b,c");
            }
        }
        if let Some(p) = std::env::var("GRAPHON_SHADOW_PAD")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
        {
            world.shadows.near_pad = p;
        }
        if let Some(sz) = std::env::var("GRAPHON_SHADOW_SIZE")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
        {
            world.shadows.cascade_size = sz.clamp(128, 4096);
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
        // Диагностический режим: GRAPHON_SHADOW_DEBUG=1|2|3|4 — теневая диагностика.
        if let Ok(level) = std::env::var("GRAPHON_SHADOW_DEBUG") {
            world.shadow_debug = true;
            if let Ok(level) = level.parse::<f32>() {
                world.shadow_debug_level = level;
            }
        }
        world
    };

    // GRAPHON_GRID=1 — сетка редактора на снимке (этап 24a): визуальная
    // проверка оверлея. С GRAPHON_PLAY сетки нет — как в редакторе.
    let grid_requested = std::env::var("GRAPHON_GRID").as_deref() == Ok("1")
        && std::env::var("GRAPHON_PLAY").as_deref() != Ok("1");
    fn apply_grid(snapshot: &mut graphon_render::RenderSnapshot, spacing: f32) {
        if spacing > 0.0 {
            snapshot.editor_grid = Some(graphon_render::EditorGrid {
                center: [0.0, 0.0],
                spacing,
                half_extent: 48.0,
            });
        }
    }

    // GRAPHON_SURFACE_FLASH=1 — вспышка полигонов первой поверхности
    // первого меша-инстанса (этап подсветки «Поверхностей»): визуальная
    // проверка оверлея (аддитив, глубина, матрица объекта).
    let flash_requested = std::env::var("GRAPHON_SURFACE_FLASH").as_deref() == Ok("1");

    // GRAPHON_SELECTED=N — выделить инстанс N (контур Unity-стиля):
    // визуальная проверка editor_outline (маска + край). Дефолт 1 —
    // второй инстанс демо-сцены (первый — пол на весь кадр).
    let selected_idx: usize = std::env::var("GRAPHON_SELECTED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(usize::MAX);
    let outline_requested = std::env::var("GRAPHON_SELECTED").is_ok();

    fn apply_flash(world: &World, snapshot: &mut graphon_render::RenderSnapshot) {
        let Some(obj) = world.instances.first() else {
            return;
        };
        let asset = world.meshes.asset(obj.instance.mesh);
        let Some(verts) = graphon_app::editor::surface_flash_verts(asset, 0) else {
            return;
        };
        snapshot.surface_flash = Some(graphon_render::SurfaceFlashSnapshot {
            verts,
            model: obj.instance.transform,
            color: [1.25, 0.72, 0.22, 1.0],
        });
    }
    let grid_spacing = if grid_requested {
        std::env::var("GRAPHON_GRID_STEP")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1.0)
    } else {
        0.0
    };

    // Прогрев: кадр вхолостую, чтобы у TAA была валидная история для первого
    // сохраняемого вида.
    {
        let mut world = World::new();
        world.set_demo_time(1.15);
        world.update(1.0 / 60.0);
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        apply_grid(&mut snapshot, grid_spacing);
        let commands = renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }

    // GRAPHON_PT_SWEEP=1 — прогревать кадр ДВИЖУЩЕЙСЯ камерой: снапшот
    // пересобирается каждый кадр (орбита едет). Так проверяется temporal-
    // накопитель трассировщика: без репроекции кадр в движении — 1 spp шум.
    let sweep = std::env::var("GRAPHON_PT_SWEEP").as_deref() == Ok("1");

    // GRAPHON_VIEWS="0,9,10,47" — подмножество debug-вью по номерам режимов
    // (пусто/нет — все, как раньше): точечный теневой вердикт без прогона
    // всех ~50 видов (каждый вид = повторная загрузка сцены).
    let view_filter: Option<std::collections::HashSet<u32>> =
        std::env::var("GRAPHON_VIEWS").ok().map(|s| {
            s.split(',')
                .filter_map(|t| t.trim().parse::<u32>().ok())
                .collect()
        });

    // Метрики разрешения каскадов этой сцены: границы, сторона бокса и размер
    // текселя (м/тексель) — прямой ответ «почему тень мыльная». Математика та
    // же, что в renderer_prepare::compute_csm (без debug-подмен матриц).
    {
        let world = make_world(DebugView::Final);
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        if let Some(sun) = snapshot.sun.filter(|s| s.intensity > 0.0) {
            let sh = snapshot.shadows.validated();
            let far_shadow = snapshot
                .camera
                .far
                .min(sh.max_distance.max(snapshot.camera.near + 1.0));
            let splits = sh.split_distances_for(far_shadow);
            let csm = graphon_render::csm::fit_cascades(
                &snapshot.camera,
                sun.dir_to_light,
                &splits,
                sh.near_pad,
                sh.tile_size(),
            );
            log::info!(
                "тени: max_distance {:.0} far_shadow {:.1} splits {:?} near_pad {:.0} карта {} px",
                sh.max_distance,
                far_shadow,
                splits,
                sh.near_pad,
                sh.tile_size(),
            );
            for (i, c) in csm.iter().enumerate() {
                log::info!(
                    "каскад {i}: до {:.1} м, бокс {:.1}×{:.1} м, тексель {:.3} м",
                    c.split_far,
                    c.radius * 2.0,
                    c.radius * 2.0,
                    2.0 * c.radius / sh.tile_size() as f32,
                );
            }
        } else {
            log::info!("тени: солнце выключено — метрик нет");
        }
    }

    for view in DebugView::ALL {
        if view_filter
            .as_ref()
            .is_some_and(|f| !f.contains(&view.mode()))
        {
            continue;
        }
        let mut world = make_world(view);

        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        apply_grid(&mut snapshot, grid_spacing);
        if flash_requested {
            apply_flash(&world, &mut snapshot);
        }
        if outline_requested && selected_idx < world.instances.len() {
            snapshot.selected = vec![selected_idx as u32];
        }
        // Накопительные режимы (PathTrace, Indirect — MC-сэмплинг по кадрам)
        // рендерим pt_frames раз и копируем последний: с 2 кадрами кадр
        // снимается несошедшимся (шум). Остальные виды прогреваем
        // warmup_frames, чтобы TAA/тени вышли на стеди-стейт.
        let frames = if view.is_accumulating() {
            pt_frames.max(2)
        } else {
            warmup_frames.max(1)
        };
        for i in 0..frames {
            if sweep && i > 0 {
                // Камера едет: история должна репроецироваться, а не сбрасываться.
                world.update(1.0 / 60.0);
                snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
                apply_grid(&mut snapshot, grid_spacing);
                if flash_requested {
                    apply_flash(&world, &mut snapshot);
                }
                if outline_requested && selected_idx < world.instances.len() {
                    snapshot.selected = vec![selected_idx as u32];
                }
            }
            let commands = renderer.render(
                &device,
                &queue,
                &snapshot,
                &target_view,
                (WIDTH, HEIGHT),
                false,
            );
            if i + 1 < frames {
                queue.submit([commands]);
                continue;
            }
            // ВРЕМЕННАЯ диагностика: сырой дамп gbuffer перед снимком кадра.
            // Рендер-команды сабмитим ПЕРЕД дампом (дамп шлёт свой копи-энкодер).
            if std::env::var("GRAPHON_DUMP_RAW").as_deref() == Ok("1") && view.mode() == 0 {
                queue.submit([commands]);
                renderer.debug_dump_targets(&device, &queue, out_dir);
                let mut post = device.create_command_encoder(&Default::default());
                post.copy_texture_to_buffer(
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
                queue.submit([post.finish()]);
            } else {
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
            }
        }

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

        println!(
            "transparency: {}",
            renderer.transparency_status(snapshot.transparency_mode)
        );
        let data = readback.slice(..).get_mapped_range().expect("map failed");
        let path = out_dir.join(format!("phase1_{}.png", view.as_str()));
        let (cat, i, n) = view.position();
        log::info!(
            "  [{} {}/{}] {} — mode {}, кадров {}",
            cat.as_key(),
            i + 1,
            n,
            view.as_str(),
            view.mode(),
            frames
        );
        write_png(&path, &data);
        drop(data);
        readback.unmap();

        // Диагностика: дамп теневого атласа (depth → градации серого).
        if std::env::var("GRAPHON_DUMP_ATLAS").as_deref() == Ok("1") {
            dump_atlas(&device, &queue, &renderer, out_dir);
        }
    }

    log::info!("все debug views сохранены в artifacts/");
}

fn dump_atlas(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &Renderer,
    out_dir: &std::path::Path,
) {
    // Фактический размер атласа рендера (cascade_size настраиваемый, атлас =
    // 2×карта; захардкоженный DEFAULT×2 срезал три четверти при 4096).
    let size = renderer.shadow_atlas().width();
    let atlas_readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("atlas readback"),
        size: (size * size * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    // 2048*4 = 8192, кратно 256 ✓
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: renderer_atlas(renderer),
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::DepthOnly,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &atlas_readback,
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
    let slice = atlas_readback.slice(..);
    slice.map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");

    let data = slice.get_mapped_range().expect("map failed");
    // f32 depth → нормализация в [0,1] по min/max (1.0 = пусто).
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
    atlas_readback.unmap();

    let path = out_dir.join("shadow_atlas.png");
    let file = std::fs::File::create(&path).expect("создать атлас");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size, size);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .expect("png header")
        .write_image_data(&rgba)
        .expect("png данные");
    log::info!(
        "saved {} (depth range {mins:.3}..{maxs:.3})",
        path.display()
    );
}

fn renderer_atlas(renderer: &Renderer) -> &wgpu::Texture {
    renderer.shadow_atlas()
}

fn write_png(path: &std::path::Path, rgba_bgra: &[u8]) {
    // Целевой формат — Bgra8UnormSrgb: свапаем B и R.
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
