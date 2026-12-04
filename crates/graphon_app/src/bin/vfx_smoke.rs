//! GPU smoke VFX: flipbook 4×4, flow/normal-дым, premultiplied sorting и hot-air.
//! Запуск из корня: `cargo run -p graphon_app --bin vfx_smoke`.
//! PNG: artifacts/vfx_smoke_*.png. Release не требуется.
//! `GRAPHON_PARTICLE_SG=1` — отдельный прогон Smoke через Particle Shader Graph
//! с override `alpha`; результат — `vfx_smoke_particle_sg.png`.
//! `GRAPHON_PARTICLE_SG=2` (extended) — advanced-граф Smoke (две atlas-safe
//! flow-фазы, normal и custom lighting, DepthFade→coverage), явный
//! distortion-граф HotAir, A/B на одном simulation frame и runtime-прогон
//! depth_write/motion_vectors; PNG — `vfx_smoke_particle_sg_*.png`.
//! `GRAPHON_PARTICLE_HASHED=1` — hashed Alpha + автоматические depth/motion,
//! TAA on/off, velocity/depth/shadow A/B; с `GRAPHON_PARTICLE_SG=1` тот же
//! сценарий исполняется через Particle SG. PNG — `vfx_smoke_*hashed*.png`.

use std::sync::mpsc;

use graphon_app::asset_ids::AssetRegistry;
use graphon_app::particles::{ParticleBlend, PARTICLE_RECORD_FLOATS};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::shader_graph::{
    SgEdge, SgNode, SgNodeKind, SgParam, SgParamValue, SgTexType, ShaderGraph,
};
use graphon_render::{DebugView, Renderer};

const WIDTH: u32 = 960;
const HEIGHT: u32 = 540;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParticleSgMode {
    Off,
    Basic,
    Extended,
}

/// Слои из фактических библиотек мира: цветной альбедо-слой и data-слои
/// normal/flow. Библиотечные ключи имеют префикс assets/; хардкод номеров
/// запрещён — порядок библиотеки зависит от загрузки сцены.
struct ParticleLayers {
    smoke: u32,
    normal: u32,
    hot_air_normal: u32,
}

#[derive(Clone, Copy)]
struct ExtendedInstall {
    advanced_uid: u64,
    distortion_uid: u64,
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let registry = AssetRegistry::scan(std::path::Path::new("assets"));
    let scene = SceneData::load("assets/scenes/particle_vfx.ges", &registry)
        .expect("particle_vfx.ges загружается");
    let mut world = World::from_scene_in(&scene, &registry);
    assert_eq!(world.particles.len(), 3, "Flame + Smoke + HotAir");
    let smoke = world
        .particles
        .iter()
        .position(|p| p.params.blend == ParticleBlend::Alpha)
        .expect("Smoke с Alpha");
    let hot_air = world
        .particles
        .iter()
        .position(|p| p.params.blend == ParticleBlend::Distortion)
        .expect("HotAir с Distortion");
    assert!(world.particles[smoke].params.normal_texture.is_some());
    assert!(world.particles[smoke].params.flow_texture.is_some());
    assert!(world.particles[smoke].params.flow_strength > 0.0);
    let flow_strength = world.particles[smoke].params.flow_strength;
    let layers = ParticleLayers {
        smoke: world
            .textures
            .id_of("assets/textures/particle/smoke1.png")
            .expect("smoke1 в цветной библиотеке"),
        normal: world
            .textures_data
            .id_of("assets/textures/particle/smoke1_nmap.png")
            .expect("smoke1_nmap в data-библиотеке"),
        hot_air_normal: world
            .textures_data
            .id_of("assets/textures/particle/hot_air_seq.png")
            .expect("hot_air_seq в data-библиотеке"),
    };
    let particle_sg = std::env::var("GRAPHON_PARTICLE_SG").ok();
    let mode = match particle_sg.as_deref() {
        Some("1") => ParticleSgMode::Basic,
        Some("2") => ParticleSgMode::Extended,
        _ => ParticleSgMode::Off,
    };
    let basic_uid =
        (mode == ParticleSgMode::Basic).then(|| install_particle_graph(&mut world, smoke));
    let extended = (mode == ParticleSgMode::Extended)
        .then(|| install_extended_graphs(&mut world, smoke, hot_air, &layers, flow_strength));
    if mode == ParticleSgMode::Extended {
        // Extended A/B сравнивает кадры одной симуляции: temporal-источники
        // сглаживания/экспозиции иначе дают собственный дрейф между PNG.
        world.taa_enabled = false;
        world.dlaa_enabled = false;
        world.auto_exposure_enabled = false;
        world.gi_accum_enabled = false;
        world.ssr_enabled = false;
        world.fog_enabled = false;
        world.shadow_taa_enabled = false;
        // Runtime-прогон depth/motion pipelines — на основном кадре.
        // Depth-вариант частиц — cutout: порог 0 оставляет полупрозрачный
        // дым в PNG (иначе alpha_cutoff=0.5 отсёк бы почти весь Smoke).
        world.particles[smoke].params.alpha_cutoff = 0.0;
        world.particles[smoke].params.depth_write = true;
        world.particles[smoke].params.motion_vectors = true;
        world.particles[smoke].params.cast_shadows = true;
        // Два разных огня проверяют sel offset второго point-light, а не
        // только компиляцию entry: у них разные позиция и радиус.
        world.lights.push(graphon_app::world::PointLight {
            id: 9_303,
            name: "vfx smoke point shadow A".into(),
            local: glam::Mat4::from_translation(glam::Vec3::new(1.5, 2.5, 1.0)),
            transform: glam::Mat4::from_translation(glam::Vec3::new(1.5, 2.5, 1.0)),
            radius: 12.0,
            cast_shadows: true,
            ..Default::default()
        });
        world.lights.push(graphon_app::world::PointLight {
            id: 9_304,
            name: "vfx smoke point shadow B".into(),
            local: glam::Mat4::from_translation(glam::Vec3::new(-2.0, 1.5, -1.0)),
            transform: glam::Mat4::from_translation(glam::Vec3::new(-2.0, 1.5, -1.0)),
            radius: 4.0,
            cast_shadows: true,
            ..Default::default()
        });
    }

    let particle_hashed = std::env::var("GRAPHON_PARTICLE_HASHED").as_deref() == Ok("1");
    assert!(
        !particle_hashed || mode != ParticleSgMode::Extended,
        "hashed smoke использует built-in или GRAPHON_PARTICLE_SG=1, не extended"
    );
    if particle_hashed {
        let params = &mut world.particles[smoke].params;
        params.alpha_hashed = true;
        // Автоматические производные проверяются из намеренно выключенных
        // авторских флагов, а не из заранее подготовленной фикстуры.
        params.depth_write = false;
        params.motion_vectors = false;
        params.cast_shadows = true;
        world.lights.push(graphon_app::world::PointLight {
            id: 9_305,
            name: "vfx smoke hashed point shadow".into(),
            local: glam::Mat4::from_translation(glam::Vec3::new(1.5, 2.5, 1.0)),
            transform: glam::Mat4::from_translation(glam::Vec3::new(1.5, 2.5, 1.0)),
            radius: 12.0,
            cast_shadows: true,
            ..Default::default()
        });
        world.taa_enabled = true;
        world.dlaa_enabled = false;
        world.auto_exposure_enabled = false;
        world.gi_accum_enabled = false;
        world.ssr_enabled = false;
        world.fog_enabled = false;
        world.shadow_taa_enabled = false;
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let required_features = if adapter
        .features()
        .contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE)
    {
        wgpu::Features::RG11B10UFLOAT_RENDERABLE
    } else {
        wgpu::Features::empty()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("vfx_smoke device"),
        required_features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    graphon_render::passes::gbuffer::init_light_buffer_format(
        graphon_gfx::pick_light_buffer_format(&adapter),
    );
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("vfx_smoke target"),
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

    let mut render = |world: &mut World, advance: bool| {
        if advance {
            world.update(1.0 / 60.0);
        }
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        if let Some(uid) = basic_uid {
            let draw = &snapshot.particles.draws[smoke];
            assert_eq!(draw.shader, uid, "Particle graph назначен в extract");
            assert_ne!(draw.sg_params_key, 0, "override получил страницу SG");
        }
        if let Some(ext) = extended {
            let smoke_draw = &snapshot.particles.draws[smoke];
            assert_eq!(
                smoke_draw.shader, ext.advanced_uid,
                "advanced particle graph назначен Smoke в extract"
            );
            assert_ne!(
                smoke_draw.sg_params_key, 0,
                "advanced alpha override получил страницу SG"
            );
            let hot_draw = &snapshot.particles.draws[hot_air];
            assert_eq!(
                hot_draw.shader, ext.distortion_uid,
                "distortion particle graph назначен HotAir в extract"
            );
            assert_ne!(
                hot_draw.sg_params_key, 0,
                "distortion strength override получил страницу SG"
            );
        }
        if particle_hashed && world.particles[smoke].params.alpha_hashed {
            let draw = &snapshot.particles.draws[smoke];
            assert!(draw.alpha_hashed, "hashed-флаг дошёл до snapshot");
            assert!(draw.depth_write, "hashed автоматически включает depth");
            assert!(draw.motion_vectors, "hashed автоматически включает motion");
        }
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
        read_rgba(&device, &queue, &target)
    };

    world.set_demo_time(1.15);
    let frames = std::env::var("GRAPHON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(90);
    let mut full = Vec::new();
    for _ in 0..frames {
        full = render(&mut world, true);
    }
    let frame = world.particle_frame();
    assert!(frame.records.iter().all(|v| v.is_finite()), "без NaN/Inf");
    let mut flipbook_frames: Vec<u32> = frame
        .records
        .chunks_exact(PARTICLE_RECORD_FLOATS)
        .map(|r| r[12] as u32)
        .collect();
    flipbook_frames.sort_unstable();
    flipbook_frames.dedup();
    assert!(
        flipbook_frames.len() > 1,
        "flipbook меняет кадры: {flipbook_frames:?}"
    );
    assert!(frame.draws.iter().any(|d| d.normal_layer > 0));
    assert!(frame
        .draws
        .iter()
        .any(|d| { d.flow_layer > graphon_render::textures::MISSING_TEXTURE_LAYER }));
    assert!(frame.draws.iter().any(|d| d.distortion_layer > 0));
    if particle_hashed {
        run_hashed_checks(&mut world, smoke, mode, &full, &mut render);
        return;
    }
    save_png(
        match mode {
            ParticleSgMode::Off => "vfx_smoke_full",
            ParticleSgMode::Basic => "vfx_smoke_particle_sg",
            ParticleSgMode::Extended => "vfx_smoke_particle_sg_extended",
        },
        &full,
    );
    if mode == ParticleSgMode::Basic {
        log::info!("Particle SG smoke ok: artifacts/vfx_smoke_particle_sg.png");
        return;
    }

    if mode == ParticleSgMode::Extended {
        let ext = extended.expect("extended установлен");
        // (1) Advanced vs простой граф: тот же uid, другой structure hash —
        // вариант перекомпилируется; simulation frame не двигается.
        world
            .shader_graphs
            .insert(ext.advanced_uid, particle_simple_graph());
        force_sg_identity_rehash(&mut world);
        let simple = render(&mut world, false);
        let graph_diff = diff_pixels(&full, &simple);
        assert!(
            graph_diff > 200,
            "advanced graph должен отличаться от простого: diff={graph_diff}"
        );
        save_png("vfx_smoke_particle_sg_advanced_off", &simple);
        world.shader_graphs.insert(
            ext.advanced_uid,
            particle_advanced_graph(&layers, flow_strength),
        );
        // Следующий render — уже с нулевым distortion; его force-rehash
        // пересчитает identity и восстановленного advanced-графа.
        world.touch();

        // (2) Явный distortion-граф vs нулевой explicit distortion. У нулевой
        // ветки нет чтения strength, поэтому diff доказывает, что override
        // прошёл через dynamic offset distortion-пасса.
        world
            .shader_graphs
            .insert(ext.distortion_uid, particle_distortion_zero_graph());
        force_sg_identity_rehash(&mut world);
        let no_distortion = render(&mut world, false);
        let distortion_diff = diff_pixels(&full, &no_distortion);
        assert!(
            distortion_diff > 100,
            "explicit distortion должен сдвигать кадр: diff={distortion_diff}"
        );
        save_png("vfx_smoke_particle_sg_distortion_off", &no_distortion);
        world.shader_graphs.insert(
            ext.distortion_uid,
            particle_distortion_graph(layers.hot_air_normal),
        );
        force_sg_identity_rehash(&mut world);

        // (3) Runtime pipelines motion_vectors: DebugView::Velocity on/off.
        world.debug_view = DebugView::Velocity;
        assert!(world.particles[smoke].params.motion_vectors);
        let velocity_on = render(&mut world, false);
        world.particles[smoke].params.motion_vectors = false;
        world.update(0.0);
        let velocity_off = render(&mut world, false);
        let velocity_diff = diff_pixels(&velocity_on, &velocity_off);
        assert!(
            velocity_diff > 20,
            "motion_vectors pipeline должен писать velocity: diff={velocity_diff}"
        );
        save_png("vfx_smoke_particle_sg_velocity_on", &velocity_on);
        save_png("vfx_smoke_particle_sg_velocity_off", &velocity_off);
        world.particles[smoke].params.motion_vectors = true;
        world.update(0.0);

        // (4) Runtime pipeline depth_write: поздний depth-only проход пишет
        // depth_merged поверх opaque+glass, поэтому DebugView::Depth видит cutout.
        world.debug_view = DebugView::Depth;
        assert!(world.particles[smoke].params.depth_write);
        let depth_on = render(&mut world, false);
        world.particles[smoke].params.depth_write = false;
        world.update(0.0);
        let depth_off = render(&mut world, false);
        let depth_diff = diff_pixels(&depth_on, &depth_off);
        assert!(
            depth_diff > 20,
            "depth_write pipeline должен писать merged depth: diff={depth_diff}"
        );
        save_png("vfx_smoke_particle_sg_depth_on", &depth_on);
        save_png("vfx_smoke_particle_sg_depth_off", &depth_off);
        world.particles[smoke].params.depth_write = true;

        // (5) CSM graph caster vs выключенный cast_shadows. Point-shadow
        // pipeline уже исполнялся на всех кадрах с добавленным огнём выше.
        world.debug_view = DebugView::ShadowAtlas;
        let shadow_on = render(&mut world, false);
        world.particles[smoke].params.cast_shadows = false;
        world.update(0.0);
        let shadow_off = render(&mut world, false);
        let shadow_diff = diff_pixels(&shadow_on, &shadow_off);
        assert!(
            shadow_diff > 20,
            "cast_shadows pipeline должен менять CSM atlas: diff={shadow_diff}"
        );
        save_png("vfx_smoke_particle_sg_shadow_on", &shadow_on);
        save_png("vfx_smoke_particle_sg_shadow_off", &shadow_off);
        world.particles[smoke].params.cast_shadows = true;
        world.update(0.0);
        world.debug_view = DebugView::Final;

        log::info!(
            "Particle SG extended ok: graph diff={graph_diff}, distortion diff={distortion_diff}, \
             velocity diff={velocity_diff}, depth diff={depth_diff}, shadow diff={shadow_diff}; \
             artifacts/vfx_smoke_particle_sg_*.png"
        );
        return;
    }

    // Тот же simulation frame: меняется только сила hot-air.
    for p in &mut world.particles {
        if p.params.blend == ParticleBlend::Distortion {
            p.params.distortion_strength = 0.0;
        }
    }
    world.update(0.0);
    let no_distortion = render(&mut world, false);
    let distortion_diff = diff_pixels(&full, &no_distortion);
    assert!(
        distortion_diff > 100,
        "hot-air должен сдвигать фон: diff={distortion_diff}"
    );
    save_png("vfx_smoke_no_distortion", &no_distortion);

    // Нормаль дыма: без неё система возвращается к прежнему unlit-пути.
    let normal = world.particles[smoke].params.normal_texture.take();
    world.update(0.0);
    let no_normal = render(&mut world, false);
    let normal_diff = diff_pixels(&no_distortion, &no_normal);
    assert!(
        normal_diff > 20,
        "normal map дыма должна менять освещение: diff={normal_diff}"
    );
    save_png("vfx_smoke_no_normal", &no_normal);
    world.particles[smoke].params.normal_texture = normal;

    // Flow map: та же симуляция и normal, нулевая сила возвращает прежний UV.
    let flow_strength = world.particles[smoke].params.flow_strength;
    world.particles[smoke].params.flow_strength = 0.0;
    world.update(0.0);
    let no_flow = render(&mut world, false);
    let flow_diff = diff_pixels(&no_distortion, &no_flow);
    assert!(
        flow_diff > 20,
        "flow map должна двигать UV дыма: diff={flow_diff}"
    );
    save_png("vfx_smoke_no_flow", &no_flow);
    world.particles[smoke].params.flow_strength = flow_strength;

    log::info!(
        "VFX smoke ok: flipbook={flipbook_frames:?}, distortion diff={distortion_diff}, normal diff={normal_diff}, flow diff={flow_diff}; artifacts/vfx_smoke_*.png"
    );
}

fn run_hashed_checks(
    world: &mut World,
    smoke: usize,
    mode: ParticleSgMode,
    initial: &[u8],
    render: &mut impl FnMut(&mut World, bool) -> Vec<u8>,
) {
    let prefix = match mode {
        ParticleSgMode::Off => "vfx_smoke_particle_hashed",
        ParticleSgMode::Basic => "vfx_smoke_particle_sg_hashed",
        ParticleSgMode::Extended => unreachable!("extended hashed smoke отклонён выше"),
    };

    // Неподвижная симуляция: TAA-джиттер продолжается, поэтому кадр обязан
    // сойтись несмотря на смену стохастического силуэта в depth/mask.
    let mut converged = initial.to_vec();
    for _ in 0..16 {
        converged = render(world, false);
    }
    let settled = render(world, false);
    let static_diff = frame_diff(&converged, &settled);
    assert!(
        static_diff < 4.0,
        "hashed+TAA не стабилизировался: mean RGB diff={static_diff:.3}"
    );
    save_png(&format!("{prefix}_taa_on"), &converged);

    world.taa_enabled = false;
    let raw = render(world, false);
    let temporal_diff = diff_pixels(&converged, &raw);
    assert!(
        temporal_diff > 20,
        "TAA должен сглаживать сырой hashed-кадр: diff={temporal_diff}"
    );
    save_png(&format!("{prefix}_taa_off"), &raw);

    // На том же simulation frame обычный Alpha сохраняет полупрозрачный blend.
    world.particles[smoke].params.alpha_hashed = false;
    world.update(0.0);
    let blended = render(world, false);
    let coverage_diff = diff_pixels(&raw, &blended);
    assert!(
        coverage_diff > 20,
        "hashed и обычный Alpha обязаны различаться: diff={coverage_diff}"
    );
    save_png(&format!("{prefix}_alpha_blend"), &blended);

    world.taa_enabled = true;
    let mut blended_converged = blended.clone();
    for _ in 0..16 {
        blended_converged = render(world, false);
    }
    let alpha_mean_diff = frame_diff(&converged, &blended_converged);
    assert!(
        alpha_mean_diff < 8.0,
        "temporal mean hashed не соответствует Alpha blend: mean RGB diff={alpha_mean_diff:.3}"
    );
    save_png(&format!("{prefix}_alpha_blend_taa"), &blended_converged);

    // Автоматический motion: при выключении hashed авторский motion=false,
    // поэтому Velocity A/B проверяет именно производный hashed pipeline.
    world.particles[smoke].params.alpha_hashed = true;
    world.update(0.0);
    world.debug_view = DebugView::Velocity;
    let velocity_on = render(world, true);
    world.particles[smoke].params.alpha_hashed = false;
    world.update(0.0);
    let velocity_off = render(world, false);
    let velocity_diff = diff_pixels(&velocity_on, &velocity_off);
    assert!(
        velocity_diff > 20,
        "hashed обязан писать velocity после среза: diff={velocity_diff}"
    );
    save_png(&format!("{prefix}_velocity_on"), &velocity_on);
    save_png(&format!("{prefix}_velocity_off"), &velocity_off);

    world.particles[smoke].params.alpha_hashed = true;
    world.update(0.0);
    world.debug_view = DebugView::Depth;
    let depth_on = render(world, false);
    world.particles[smoke].params.alpha_hashed = false;
    world.update(0.0);
    let depth_off = render(world, false);
    let depth_diff = diff_pixels(&depth_on, &depth_off);
    assert!(
        depth_diff > 20,
        "hashed обязан писать merged depth: diff={depth_diff}"
    );
    save_png(&format!("{prefix}_depth_on"), &depth_on);
    save_png(&format!("{prefix}_depth_off"), &depth_off);

    // CSM использует тот же world hash и mip-floor; добавленный выше point
    // light дополнительно исполняет point-shadow hashed pipeline на кадрах.
    world.particles[smoke].params.alpha_hashed = true;
    world.particles[smoke].params.cast_shadows = true;
    world.update(0.0);
    world.debug_view = DebugView::ShadowAtlas;
    let shadow_on = render(world, false);
    world.particles[smoke].params.cast_shadows = false;
    world.update(0.0);
    let shadow_off = render(world, false);
    let shadow_diff = diff_pixels(&shadow_on, &shadow_off);
    assert!(
        shadow_diff > 20,
        "hashed caster обязан менять CSM atlas: diff={shadow_diff}"
    );
    save_png(&format!("{prefix}_shadow_on"), &shadow_on);
    save_png(&format!("{prefix}_shadow_off"), &shadow_off);

    // Caster остаётся включённым: это A/B именно hashed и cutoff веток
    // particles_shadow.wgsl, а не повтор проверки «есть ли тень вообще».
    world.particles[smoke].params.cast_shadows = true;
    world.particles[smoke].params.alpha_hashed = false;
    world.particles[smoke].params.alpha_cutoff = 0.5;
    world.update(0.0);
    let shadow_cutoff = render(world, false);
    let shadow_mode_diff = diff_pixels(&shadow_on, &shadow_cutoff);
    assert!(
        shadow_mode_diff > 20,
        "hashed shadow обязана отличаться от cutoff shadow: diff={shadow_mode_diff}"
    );
    save_png(&format!("{prefix}_shadow_cutoff"), &shadow_cutoff);

    world.particles[smoke].params.alpha_hashed = true;
    world.particles[smoke].params.cast_shadows = true;
    world.taa_enabled = true;
    world.debug_view = DebugView::Final;
    world.update(0.0);
    log::info!(
        "Particle hashed ok: static={static_diff:.3}, temporal={temporal_diff}, coverage={coverage_diff}, alpha_mean={alpha_mean_diff:.3}, velocity={velocity_diff}, depth={depth_diff}, shadow={shadow_diff}, shadow_mode={shadow_mode_diff}; artifacts/{prefix}_*.png"
    );
}

fn scalar_param(name: &str, default: f32) -> SgParam {
    SgParam {
        name: name.into(),
        default: SgParamValue::Scalar(default),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    }
}

fn node(id: u64, x: f32, y: f32, kind: SgNodeKind) -> SgNode {
    SgNode::new(id, [x, y], kind)
}

fn edge(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
    SgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    }
}

/// BakedTexture напрямую: слой уже взят из библиотеки мира, запекание путей
/// не нужно. ty=Normal переключает сэмпл на линейный data-массив.
fn baked(layer: u32, ty: SgTexType) -> SgNodeKind {
    SgNodeKind::BakedTexture {
        layer,
        clamp: false,
        mip: Default::default(),
        sampler: None,
        ty,
        space: Default::default(),
    }
}

/// Advanced-граф Smoke: две atlas-safe flow-фазы с crossfade-сэмплами,
/// normal-карта в ParticleOutput.normal, custom lighting через
/// ParticleWorldNormal + Sun/Ambient и DepthFade в coverage.
fn particle_advanced_graph(layers: &ParticleLayers, flow_strength: f32) -> ShaderGraph {
    let mut graph = ShaderGraph::new_particle("vfx-smoke-particle-advanced");
    graph.params = vec![scalar_param("alpha", 0.5)];
    graph.nodes.extend([
        // ParticleFlow читает data-слой системы по умолчанию: raw UV идут
        // на вход, обе фазы сами зажимаются в flipbook-ячейку.
        node(2, 0.0, 0.0, SgNodeKind::Uv),
        node(
            10,
            420.0,
            260.0,
            SgNodeKind::ConstantScalar {
                value: flow_strength,
            },
        ),
        node(11, 700.0, 80.0, SgNodeKind::ParticleFlow),
        node(12, 900.0, 0.0, baked(layers.smoke, SgTexType::Default)),
        node(13, 900.0, 180.0, baked(layers.smoke, SgTexType::Default)),
        node(14, 1080.0, 80.0, SgNodeKind::Lerp),
        node(15, 900.0, 360.0, baked(layers.normal, SgTexType::Normal)),
        node(16, 1080.0, 360.0, SgNodeKind::ParticleWorldNormal),
        node(17, 900.0, 520.0, SgNodeKind::SunDirection),
        node(18, 1260.0, 360.0, SgNodeKind::Dot),
        node(19, 1420.0, 360.0, SgNodeKind::Saturate),
        node(20, 900.0, 600.0, SgNodeKind::SunColor),
        node(21, 1580.0, 360.0, SgNodeKind::Multiply),
        node(22, 900.0, 680.0, SgNodeKind::AmbientSky),
        node(23, 1740.0, 360.0, SgNodeKind::Add),
        node(24, 1080.0, 180.0, SgNodeKind::Lerp),
        node(
            25,
            1240.0,
            220.0,
            SgNodeKind::ParamScalar {
                name: "alpha".into(),
            },
        ),
        node(26, 1420.0, 200.0, SgNodeKind::Multiply),
        node(27, 1740.0, 620.0, SgNodeKind::DepthFade),
    ]);
    graph.edges.extend([
        edge(2, 0, 11, 0),
        edge(10, 0, 11, 3),
        edge(11, 0, 12, 0),
        edge(11, 1, 13, 0),
        edge(11, 0, 15, 0),
        edge(12, 0, 14, 0),
        edge(13, 0, 14, 1),
        edge(11, 2, 14, 2),
        edge(15, 0, 16, 0),
        edge(16, 0, 18, 0),
        edge(17, 0, 18, 1),
        edge(18, 0, 19, 0),
        edge(20, 0, 21, 0),
        edge(19, 0, 21, 1),
        edge(21, 0, 23, 0),
        edge(22, 0, 23, 1),
        edge(12, 1, 24, 0),
        edge(13, 1, 24, 1),
        edge(11, 2, 24, 2),
        edge(24, 0, 26, 0),
        edge(25, 0, 26, 1),
        edge(14, 0, 1, 0),
        edge(26, 0, 1, 1),
        edge(15, 0, 1, 2),
        edge(23, 0, 1, 3),
        edge(27, 0, 1, 5),
    ]);
    graph
}

/// Простой control-граф для A/B: flow/normal/custom lighting/DepthFade
/// отключены, остаётся прежний ParticleColor × ParamScalar alpha.
fn particle_simple_graph() -> ShaderGraph {
    let mut graph = ShaderGraph::new_particle("vfx-smoke-particle-simple");
    graph.params = vec![scalar_param("alpha", 0.5)];
    graph.nodes.extend([
        node(2, 0.0, 0.0, SgNodeKind::ParticleColor),
        node(
            3,
            0.0,
            160.0,
            SgNodeKind::ParamScalar {
                name: "alpha".into(),
            },
        ),
    ]);
    graph.edges.extend([edge(2, 0, 1, 0), edge(3, 0, 1, 1)]);
    graph
}

/// Явный distortion HotAir: atlas-safe UV частицы сэмплит normal data-слой,
/// распакованный XY умножается на dynamic ParamScalar strength.
/// Default strength 0, override в .gmat — эффект идёт только через страницу
/// параметров системы (dynamic offset distortion-пасса).
fn particle_distortion_graph(normal_layer: u32) -> ShaderGraph {
    let mut graph = ShaderGraph::new_particle("vfx-hotair-distortion");
    graph.params = vec![scalar_param("strength", 0.0)];
    graph.nodes.extend([
        node(2, 0.0, 0.0, SgNodeKind::ParticleUv),
        node(3, 0.0, 140.0, baked(normal_layer, SgTexType::Normal)),
        node(4, 180.0, 140.0, SgNodeKind::SplitVec3),
        node(5, 340.0, 140.0, SgNodeKind::CombineVec2),
        node(
            10,
            440.0,
            280.0,
            SgNodeKind::ParamScalar {
                name: "strength".into(),
            },
        ),
        node(11, 660.0, 140.0, SgNodeKind::Multiply),
    ]);
    graph.edges.extend([
        edge(2, 0, 3, 0),
        edge(3, 0, 4, 0),
        edge(4, 0, 5, 0),
        edge(4, 1, 5, 1),
        edge(5, 0, 11, 0),
        edge(10, 0, 11, 1),
        edge(11, 0, 1, 4),
    ]);
    graph
}

/// Нулевой explicit distortion для A/B: тот же uid/params layout, но порт
/// distortion получает ConstantVec2(0).
fn particle_distortion_zero_graph() -> ShaderGraph {
    let mut graph = ShaderGraph::new_particle("vfx-hotair-distortion-zero");
    graph.params = vec![scalar_param("strength", 0.0)];
    graph.nodes.extend([node(
        2,
        0.0,
        0.0,
        SgNodeKind::ConstantVec2 { value: [0.0, 0.0] },
    )]);
    graph.edges.push(edge(2, 0, 1, 4));
    graph
}

fn install_extended_graphs(
    world: &mut World,
    smoke: usize,
    hot_air: usize,
    layers: &ParticleLayers,
    flow_strength: f32,
) -> ExtendedInstall {
    use graphon_app::graphon_material::GraphonMaterial;
    use graphon_app::scene::GesRef;

    const ADVANCED_SHADER_UID: u64 = 9_101;
    const ADVANCED_MATERIAL_UID: u64 = 9_201;
    const DISTORTION_SHADER_UID: u64 = 9_102;
    const DISTORTION_MATERIAL_UID: u64 = 9_202;
    const ADVANCED_SHADER_PATH: &str = "shader_graphs/vfx_smoke_particle_advanced.gsg";
    const ADVANCED_MATERIAL_PATH: &str = "materials/vfx_smoke_particle_advanced.gmat";
    const DISTORTION_SHADER_PATH: &str = "shader_graphs/vfx_smoke_particle_distortion.gsg";
    const DISTORTION_MATERIAL_PATH: &str = "materials/vfx_smoke_particle_distortion.gmat";

    let install_material =
        |world: &mut World,
         shader_uid: u64,
         material_uid: u64,
         shader_path: &str,
         material_path: &str,
         graph: ShaderGraph,
         overrides: std::collections::BTreeMap<String, SgParamValue>| {
            let source = graphon_render::shader_graph::fragment_source_with(
                graphon_render::shader_graph::PARTICLES_WGSL,
                &graph,
                &std::collections::BTreeMap::new(),
                &graphon_render::shader_graph::NoFnSource,
                &graphon_render::shader_graph::SgCustomParams::default(),
            )
            .expect("extended Particle SG codegen");
            graphon_render::shader_graph::validate_wgsl(&source)
                .expect("extended Particle SG WGSL");
            world.shader_graphs.insert(shader_uid, graph);
            world
                .shader_graph_paths
                .insert(shader_uid, shader_path.into());
            world.materials.insert(
                material_uid,
                GraphonMaterial {
                    shader: Some(GesRef {
                        uid: shader_uid,
                        path: shader_path.into(),
                    }),
                    sg_params: overrides,
                    ..Default::default()
                },
            );
            world
                .material_paths
                .insert(material_uid, material_path.into());
        };

    install_material(
        world,
        ADVANCED_SHADER_UID,
        ADVANCED_MATERIAL_UID,
        ADVANCED_SHADER_PATH,
        ADVANCED_MATERIAL_PATH,
        particle_advanced_graph(layers, flow_strength),
        std::collections::BTreeMap::from([("alpha".into(), SgParamValue::Scalar(0.75))]),
    );
    world.particles[smoke].params.material = Some(ADVANCED_MATERIAL_PATH.into());

    install_material(
        world,
        DISTORTION_SHADER_UID,
        DISTORTION_MATERIAL_UID,
        DISTORTION_SHADER_PATH,
        DISTORTION_MATERIAL_PATH,
        particle_distortion_graph(layers.hot_air_normal),
        std::collections::BTreeMap::from([("strength".into(), SgParamValue::Scalar(0.2))]),
    );
    world.particles[hot_air].params.material = Some(DISTORTION_MATERIAL_PATH.into());

    ExtendedInstall {
        advanced_uid: ADVANCED_SHADER_UID,
        distortion_uid: DISTORTION_SHADER_UID,
    }
}

fn install_particle_graph(world: &mut World, smoke: usize) -> u64 {
    let mut graph = ShaderGraph::new_particle("vfx-smoke-particle");
    graph.params = vec![scalar_param("alpha", 0.5)];
    graph.nodes.extend([
        node(
            2,
            0.0,
            0.0,
            SgNodeKind::ParamScalar {
                name: "alpha".into(),
            },
        ),
        node(3, 0.0, 120.0, SgNodeKind::ParticleColor),
    ]);
    graph.edges.extend([edge(2, 0, 1, 1), edge(3, 0, 1, 0)]);
    const SHADER_UID: u64 = 9_001;
    const MATERIAL_UID: u64 = 9_002;
    world.shader_graphs.insert(SHADER_UID, graph);
    world
        .shader_graph_paths
        .insert(SHADER_UID, "shader_graphs/vfx_smoke_particle.gsg".into());
    world.materials.insert(
        MATERIAL_UID,
        graphon_app::graphon_material::GraphonMaterial {
            shader: Some(graphon_app::scene::GesRef {
                uid: SHADER_UID,
                path: "shader_graphs/vfx_smoke_particle.gsg".into(),
            }),
            sg_params: std::collections::BTreeMap::from([(
                "alpha".into(),
                SgParamValue::Scalar(0.75),
            )]),
            ..Default::default()
        },
    );
    world
        .material_paths
        .insert(MATERIAL_UID, "materials/vfx_smoke_particle.gmat".into());
    world.particles[smoke].params.material = Some("materials/vfx_smoke_particle.gmat".into());
    SHADER_UID
}

/// Подмена графа тем же uid требует явной инвалидации identity-кэша;
/// `touch()` отдельно сбрасывает temporal-истории изменившегося кадра.
fn force_sg_identity_rehash(world: &mut World) {
    world.invalidate_sg_identity_cache();
    world.touch();
}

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

fn diff_pixels(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(a, b)| {
            a.iter()
                .zip(b.iter())
                .take(3)
                .any(|(x, y)| x.abs_diff(*y) > 6)
        })
        .count()
}

fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("vfx_smoke readback"),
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
    let (tx, rx) = mpsc::channel();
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
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    rgba
}

fn save_png(name: &str, rgba: &[u8]) {
    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    let path = out_dir.join(format!("{name}.png"));
    let file = std::fs::File::create(&path).expect("создать файл");
    let mut png_enc = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    png_enc.set_color(png::ColorType::Rgba);
    png_enc.set_depth(png::BitDepth::Eight);
    png_enc
        .write_header()
        .expect("png header")
        .write_image_data(rgba)
        .expect("png данные");
    log::info!("saved {}", path.display());
}
