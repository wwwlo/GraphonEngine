//! Смоук ассетов кривых .gecv (2026-11-01): «ручной» прогон кривой по
//! конвейеру — миграция демо-сцены → рендер частиц, живущих ассет-кривыми
//! (размер/цвет Костра) → окно «Кривая» (кривая и градиент) → «Параметры»
//! с пикерами. Каждый шаг — ассерты + PNG в artifacts/.
//!
//! Прогон: `cargo run -p graphon_app --bin curve_smoke` из корня репо
//! (GRAPHON_SCENE не подменять: смоук про миграцию демо на диске).

use std::sync::mpsc;

use graphon_app::curve::CurveAsset;
use graphon_app::editor::EditorSession;
use graphon_app::particles::{CurveKey, GradientParam, MinMaxCurve, ScalarParam};
use graphon_app::world::{EntitySlot, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // ── Шаг 1: мир из демо-сцены с диска — кривые мигрируют в .gecv ──
    let mut world = World::new();
    let campfire = world
        .particles
        .iter()
        .position(|p| p.name == "Костёр")
        .expect("в демо-сцене есть «Костёр»");
    let (size_rel, size_uid) = {
        let params = &world.particles[campfire].params;
        let ScalarParam::Asset { asset } = &params.size_over_lifetime else {
            panic!(
                "миграция: size_over_lifetime Костра — не Asset: {:?}",
                params.size_over_lifetime
            );
        };
        (asset.path.clone(), asset.uid)
    };
    assert!(
        std::path::Path::new("assets").join(&size_rel).is_file(),
        "файл ассета кривой существует: {size_rel}"
    );
    assert_ne!(size_uid, 0, "uid из .meta присвоен");
    assert!(
        world.curves.contains_key(&size_uid),
        "ассет загружен в библиотеку мира"
    );
    let color_rel = {
        let params = &world.particles[campfire].params;
        match params.color_over_lifetime.as_ref() {
            Some(GradientParam::Asset { asset }) => asset.path.clone(),
            other => panic!("градиент Костра — Asset: {other:?}"),
        }
    };
    log::info!(
        "шаг 1 ок: миграция демо, кривых в библиотеке мира: {}",
        world.curves.len()
    );

    // ── GPU-окружение (по образцу profiler_smoke) ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("curve_smoke device"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("curve_smoke target"),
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

    // ── Шаг 2: кадры симуляции — частицы живут ассет-кривыми ──
    world.set_demo_time(1.15);
    let frames: u32 = std::env::var("GRAPHON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(150);
    let mut alive = Vec::new();
    for _ in 0..frames {
        world.update(1.0 / 60.0);
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
        alive.push(world.particle_stats().1);
    }
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let total: u32 = alive.iter().sum();
    assert!(total > 100, "частицы спавнятся и симулируются: {alive:?}");
    let f = world.particle_frame();
    assert!(
        f.records.iter().all(|v| v.is_finite()),
        "записи частиц без NaN/Inf — кривые .gecv оценились в конечные числа"
    );
    let nonzero = f
        .records
        .chunks(graphon_render::snapshot::PARTICLE_RECORD_FLOATS)
        .filter(|c| c[3] > 0.0)
        .count();
    assert!(nonzero > 0, "у частиц ненулевой размер");
    log::info!(
        "шаг 2 ок: записей финального кадра {}, ненулевых размером {nonzero}",
        f.records.len() / graphon_render::snapshot::PARTICLE_RECORD_FLOATS
    );
    // Видимость частиц в кадре: пиксельный диф против кадра с выключенной
    // симуляцией (тогл мира). Диф должен быть заметным — иначе частицы
    // симулируются, но не рисуются.
    let with_particles = read_rgba(&device, &queue, &target);
    world.particles_enabled = false;
    world.update(1.0 / 60.0);
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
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
    let without_particles = read_rgba(&device, &queue, &target);
    world.particles_enabled = true;
    let diff_px = with_particles
        .chunks_exact(4)
        .zip(without_particles.chunks_exact(4))
        .filter(|(a, b)| {
            a.iter()
                .zip(b.iter())
                .take(3)
                .any(|(x, y)| x.abs_diff(*y) > 6)
        })
        .count();
    assert!(
        diff_px > 500,
        "частицы Костра должны менять кадр: отличий {diff_px} пикселей"
    );
    log::info!("шаг 2б ок: частицы видны в кадре (отличий {diff_px} пикселей)");
    save_png("curve_smoke_scene", &with_particles);
    save_png("curve_smoke_scene_noparticles", &without_particles);

    // ── Шаг 3: окно «Кривая» — кривая и градиент ──
    let mut egui_renderer =
        egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());

    // 3a: вид «Кривая» — мигрированная кривая размера. Один контекст на
    // шаг: первый кадр греет атлас шрифта, последний — кадр для PNG.
    let ctx = egui::Context::default();
    let mut session = graphon_app::editor::test_session();
    session.curve_editing = Some(size_rel.clone());
    let mut texts = Vec::new();
    for _ in 0..2 {
        let (t, _, d) = run_curve_editor(&ctx, &mut world, &mut session);
        apply_deltas(&device, &queue, &mut egui_renderer, d);
        texts = t;
    }
    let (_, clipped, deltas) = run_curve_editor(&ctx, &mut world, &mut session);
    for needle in [&size_rel, "Вид:", "Кривая", "Сохранить"] {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "редактор кривой: «{needle}» пропал из кадра: {texts:?}"
        );
    }
    draw_egui(
        &device,
        &queue,
        &mut egui_renderer,
        &target_view,
        clipped,
        deltas,
    );

    // 3b: правка черновика + сейв тем же путём, что кнопка окна:
    // fs::write → load_curve_asset (uid прежний) → мир видит новую форму.
    let before_eval = {
        let p = &world.particles[campfire].params;
        p.size_over_lifetime.eval(1.0, 0.5, &world.curves)
    };
    let Some(CurveAsset::Curve { curve }) = session.curve_draft.as_mut() else {
        panic!("черновик — кривая");
    };
    *curve = MinMaxCurve::Curve {
        keys: vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.05)],
    };
    let text = session
        .curve_draft
        .as_ref()
        .unwrap()
        .to_gecv_string()
        .unwrap();
    let path = format!("assets/{size_rel}");
    std::fs::write(&path, &text).expect("сейв кривой");
    world
        .load_curve_asset(&size_rel)
        .expect("мир перечитал кривую");
    let after_eval = {
        let p = &world.particles[campfire].params;
        p.size_over_lifetime.eval(1.0, 0.5, &world.curves)
    };
    assert!(
        (before_eval - 0.2).abs() < 1e-5 && (after_eval - 0.05).abs() < 1e-5,
        "сейв доехал в мир: eval t=1 было {before_eval}, стало {after_eval}"
    );
    log::info!(
        "шаг 3 ок: редактор кривой виден, сейв обновил форму в мире ({before_eval} → {after_eval})"
    );
    save_png(
        "curve_smoke_editor_curve",
        &read_rgba(&device, &queue, &target),
    );
    // Возврат исходной кривой СРАЗУ: паника ниже не должна оставлять
    // закоммиченный демо-ассет с правкой смоука (урок: протечка «(2)–(6)»).
    let original = CurveAsset::Curve {
        curve: MinMaxCurve::Curve {
            keys: vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.2)],
        },
    };
    std::fs::write(&path, original.to_gecv_string().unwrap()).expect("возврат кривой");
    world.load_curve_asset(&size_rel).unwrap();

    // 3c: вид «Градиент» — мигрированный градиент цвета Костра.
    let ctx = egui::Context::default();
    session.curve_editing = Some(color_rel);
    let mut texts = Vec::new();
    for _ in 0..2 {
        let (t, _, d) = run_curve_editor(&ctx, &mut world, &mut session);
        apply_deltas(&device, &queue, &mut egui_renderer, d);
        texts = t;
    }
    let (_, clipped, deltas) = run_curve_editor(&ctx, &mut world, &mut session);
    for needle in ["Вид:", "Градиент", "t "] {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "редактор градиента: «{needle}» пропал из кадра: {texts:?}"
        );
    }
    draw_egui(
        &device,
        &queue,
        &mut egui_renderer,
        &target_view,
        clipped,
        deltas,
    );
    log::info!("шаг 3c ок: редактор градиента виден");
    save_png(
        "curve_smoke_editor_gradient",
        &read_rgba(&device, &queue, &target),
    );

    // ── Шаг 4: «Параметры» — пикеры на ассет-полях частиц ──
    // Костёр выбран: size_over_lifetime — Ассет (стрип + путь в комбо),
    // color_over_lifetime — Ассет, speed — Между (inline-числа).
    let ctx = egui::Context::default();
    let mut session = graphon_app::editor::test_session();
    session.details.open = true;
    session.details.docked = true;
    session.select_entity_slot(&world, EntitySlot::Particles(campfire));
    let mut texts: Vec<(String, egui::Rect)> = Vec::new();
    let mut clipped = Vec::new();
    let mut deltas = egui::TexturesDelta::default();
    for _ in 0..2 {
        let (t, c, d) = run_panel(&ctx, &mut world, &mut session);
        texts = t;
        clipped = c;
        deltas = d;
        apply_deltas(&device, &queue, &mut egui_renderer, deltas);
        deltas = egui::TexturesDelta::default();
    }
    // Верхняя раскладка 720 px: поле скорости и заголовок свёрнутого размера.
    // Градиент ниже сгиба ScrollArea проверяется отдельно после прокрутки.
    for needle in ["Костёр", "Скорость", "Между min-макс"] {
        assert!(
            texts.iter().any(|(t, _)| t.contains(needle)),
            "в параметрах частиц (свёрнутых): «{needle}» пропал из кадра"
        );
    }
    // Как пользователь: клик по заголовку «Размер и вращение» раскрывает
    // секцию со свёрнутым по умолчанию пикером size_over_lifetime. Хит-тест
    // идёт по виджетам ПРЕДЫДУЩЕГО кадра (два прогона выше — заголовок жив).
    let header = texts
        .iter()
        .find(|(t, _)| t.contains("Размер и вращение"))
        .map(|(_, r)| *r)
        .expect("заголовок секции в кадре");
    let click_at = egui::pos2(header.min.x + 8.0, header.center().y);
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(WIDTH as f32, HEIGHT as f32),
    ));
    raw.events.push(egui::Event::PointerMoved(click_at));
    raw.events.push(egui::Event::PointerButton {
        pos: click_at,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    raw.events.push(egui::Event::PointerButton {
        pos: click_at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    let mut click_full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(egui::Color32::from_rgb(0x1a, 0x1b, 0x1e)))
            .show(ctx, |ui| {
                graphon_app::details::docked_ui(ui, &mut world, &mut session);
            });
    });
    click_full.textures_delta.clear();
    for _ in 0..2 {
        let (t, c, d) = run_panel(&ctx, &mut world, &mut session);
        texts = t;
        clipped = c;
        apply_deltas(&device, &queue, &mut egui_renderer, d);
        deltas = egui::TexturesDelta::default();
    }
    // Двухстрочный пикер ниже сгиба 720 px: немного прокручиваем секцию,
    // чтобы проверить и подпись файла, и кнопки рядом с ComboBox.
    let size_pointer = texts
        .iter()
        .find(|(t, _)| t.contains("Скорость"))
        .map(|(_, r)| r.center())
        .expect("поле скорости — внутри ScrollArea");
    for events in [
        vec![egui::Event::PointerMoved(size_pointer)],
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -240.0),
            modifiers: egui::Modifiers::default(),
            phase: egui::TouchPhase::Move,
        }],
    ] {
        let (t, c, d) = run_panel_input(&ctx, &mut world, &mut session, events);
        texts = t;
        clipped = c;
        apply_deltas(&device, &queue, &mut egui_renderer, d);
        deltas = egui::TexturesDelta::default();
    }
    for _ in 0..4 {
        let (t, c, d) = run_panel(&ctx, &mut world, &mut session);
        texts = t;
        clipped = c;
        apply_deltas(&device, &queue, &mut egui_renderer, d);
        deltas = egui::TexturesDelta::default();
    }
    draw_egui(
        &device,
        &queue,
        &mut egui_renderer,
        &target_view,
        clipped,
        deltas,
    );
    // Раскрытая секция: пикер size_over_lifetime на ассете виден (в
    // «Параметрах» нижние секции доступны через прокрутку).
    // Подпись комбо — имя файла с эллипсисом середины, полный путь в hover.
    for needle in ["Размер × время", "Ассет .gecv", "Костёр_size"] {
        assert!(
            texts.iter().any(|(t, _)| t.contains(needle)),
            "параметры частиц (раскрытые): «{needle}» пропал из кадра: {texts:?}"
        );
    }
    log::info!("шаг 4 ок: пикеры частиц на месте, комбо несёт путь ассета");
    save_png("curve_smoke_panel", &read_rgba(&device, &queue, &target));

    // Малая высота окна: прокрутка «Параметров» обязана открыть нижний
    // градиент-пикер, а не обрезать его после секций движения и размера.
    let pointer = texts
        .iter()
        .find(|(t, _)| t.contains("Скорость"))
        .map(|(_, r)| r.center())
        .expect("поле скорости — внутри ScrollArea");
    let mut bottom_clipped = Vec::new();
    let bottom_deltas = egui::TexturesDelta::default();
    for events in [
        vec![egui::Event::PointerMoved(pointer)],
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -1200.0),
            modifiers: egui::Modifiers::default(),
            phase: egui::TouchPhase::Move,
        }],
    ] {
        let (t, c, d) = run_panel_input(&ctx, &mut world, &mut session, events);
        texts = t;
        bottom_clipped = c;
        apply_deltas(&device, &queue, &mut egui_renderer, d);
    }
    for _ in 0..8 {
        let (t, c, d) = run_panel(&ctx, &mut world, &mut session);
        texts = t;
        bottom_clipped = c;
        apply_deltas(&device, &queue, &mut egui_renderer, d);
    }
    for needle in ["По времени жизни", "Ассет .gecv"] {
        assert!(
            texts.iter().any(|(t, _)| t.contains(needle)),
            "после прокрутки параметров: «{needle}» пропал из кадра: {texts:?}"
        );
    }
    draw_egui(
        &device,
        &queue,
        &mut egui_renderer,
        &target_view,
        bottom_clipped,
        bottom_deltas,
    );
    save_png(
        "curve_smoke_parameters_bottom",
        &read_rgba(&device, &queue, &target),
    );

    log::info!("смоук ок: артефакты в artifacts/curve_smoke_*.png");

    // ── egui-хелперы ──
    /// Прогон тела окна кривой; возвращает (тексты, зашейпленные
    /// примитивы, дельты текстур). Дельты вызывающий чистит или применяет.
    fn run_curve_editor(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
    ) -> (
        Vec<String>,
        Vec<egui::ClippedPrimitive>,
        egui::TexturesDelta,
    ) {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(WIDTH as f32, HEIGHT as f32),
        ));
        let full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::default().fill(egui::Color32::from_rgb(0x1a, 0x1b, 0x1e)))
                .show(ctx, |ui| {
                    graphon_app::curve_editor::panel_body(ui, world, session);
                });
        });
        let texts = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        let clipped = ctx.tessellate(full.shapes, full.pixels_per_point);
        (texts, clipped, full.textures_delta)
    }

    /// Прогон док-панели «Параметры»; возвращает ((текст, rect), примитивы,
    /// дельты). rect текст-шейпа — для синтетических кликов по заголовкам.
    fn run_panel(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
    ) -> (
        Vec<(String, egui::Rect)>,
        Vec<egui::ClippedPrimitive>,
        egui::TexturesDelta,
    ) {
        run_panel_input(ctx, world, session, Vec::new())
    }

    fn run_panel_input(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
    ) -> (
        Vec<(String, egui::Rect)>,
        Vec<egui::ClippedPrimitive>,
        egui::TexturesDelta,
    ) {
        let mut raw = egui::RawInput::default();
        raw.events = events;
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(WIDTH as f32, HEIGHT as f32),
        ));
        let full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::default().fill(egui::Color32::from_rgb(0x1a, 0x1b, 0x1e)))
                .show(ctx, |ui| {
                    graphon_app::details::docked_ui(ui, world, session);
                });
        });
        let texts = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect();
        let clipped = ctx.tessellate(full.shapes, full.pixels_per_point);
        (texts, clipped, full.textures_delta)
    }

    /// Применяет дельты текстур к egui_renderer (атлас шрифта греется
    /// первым кадром — выбрасывать дельты прогрева нельзя: глифы пустые).
    fn apply_deltas(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        egui_renderer: &mut egui_wgpu::Renderer,
        mut deltas: egui::TexturesDelta,
    ) {
        for (id, ds) in &deltas.set {
            for d in ds {
                egui_renderer.update_texture(device, queue, *id, d);
            }
        }
        deltas.clear();
    }

    /// Рисует зашейпленный egui-кадр в target, применяя дельты текстур.
    fn draw_egui(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        egui_renderer: &mut egui_wgpu::Renderer,
        target_view: &wgpu::TextureView,
        clipped: Vec<egui::ClippedPrimitive>,
        deltas: egui::TexturesDelta,
    ) {
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [WIDTH, HEIGHT],
            pixels_per_point: 1.0,
        };
        apply_deltas(device, queue, egui_renderer, deltas);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("curve_smoke egui"),
        });
        let user_cmds =
            egui_renderer.update_buffers(device, queue, &mut encoder, &clipped, &screen);
        let mut rpass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("curve_smoke egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.102,
                            g: 0.106,
                            b: 0.118,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime();
        egui_renderer.render(&mut rpass, &clipped, &screen);
        drop(rpass);
        let mut cmds = user_cmds;
        cmds.push(encoder.finish());
        queue.submit(cmds);
    }

    /// Readback target → RGBA (по образцу profiler_smoke).
    fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("curve_smoke readback"),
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
            px.swap(0, 2); // BGRA → RGBA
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
}
