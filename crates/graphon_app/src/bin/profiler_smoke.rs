//! Смоук панели «Профайлер» (план «Профайлер», этап 2.3): headless-прогон
//! кадров через рендерер с крючком отчёта (FrameReport с кадровыми
//! CPU-таймингами), наполнение истории панели из той же ячейки, что читает
//! редактор, отрисовка тела панели egui → PNG в artifacts/. Окно открывается
//! env-хуком GRAPHON_PANEL=profiler (как в приложении; без хука — тоже
//! открыто: смоук про панель). Суффикс файла — GRAPHON_PROFILER_TAG.
//!
//! Прогон: `cargo run -p graphon_app --bin profiler_smoke` из корня репо.

use std::sync::mpsc;

use graphon_app::profiler_panel::{PanelState, HISTORY_WINDOWS};
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Тот же env-хук открытия панели, что у приложения (frame.rs): без
    // переменной окно тоже открыто — смоук про панель; чужой GRAPHON_PANEL
    // (другой смоук в параллели) закрывает.
    let panel_open = std::env::var("GRAPHON_PANEL")
        .map(|v| v == "profiler")
        .unwrap_or(true);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    // GPU-тайминги (этап 3): env-гейт, как у смоуков движка — headless-прогоны
    // НЕ должны писать таймстампы по умолчанию. GRAPHON_GPU_TIMING=1
    // запрашивает TIMESTAMP_QUERY (если адаптер умеет) и включает галку.
    let want_gpu = std::env::var("GRAPHON_GPU_TIMING").as_deref() == Ok("1");
    let gpu_timing = want_gpu && adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("profiler_smoke device"),
        required_features: if gpu_timing {
            wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        },
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let report_slot = graphon_render::render_graph::report_slot();

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("profiler_smoke target"),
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

    // ── Кадры сцены: рендерер отдаёт FrameReport владельцу, цикл ──
    // дозаписывает кадровые CPU-тайминги (как рендер-поток: encode/
    // present-wait/submit) и кладёт отчёт в ячейку — её читает «Профайлер».
    let mut world = World::new();
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    let mut panel = PanelState::default();
    panel.window = HISTORY_WINDOWS[0];
    // GPU-тайминги: панель узнаёт поддержку из статика graphon_gfx, который
    // пишет только Gfx::new — смоук создаёт устройство сам, поэтому флаги
    // выставляем напрямую (галка «GPU» в скриншоте живая).
    if gpu_timing {
        panel.gpu_supported = true;
        panel.gpu_timing = true;
        graphon_render::gpu_timer::set_gpu_timing(true);
    }
    let frames: u32 = std::env::var("GRAPHON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12);
    for i in 0..frames {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let t0 = std::time::Instant::now();
        let commands = renderer.render_batched(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        let encode_ms = t0.elapsed().as_secs_f32() * 1e3;
        queue.submit(commands);
        renderer.service_gpu_timer(&device);
        // Дозапись таймингов хвоста (в приложении — после present+пейсера;
        // здесь синтетика: значения измеренные, но без реального ожидания).
        if let Some(mut report) = renderer.take_frame_report() {
            report.set_frame_timing(encode_ms, 4.0, 0.5);
            *report_slot.lock().unwrap() = Some(report);
        }
        if let Ok(slot) = report_slot.lock() {
            if let Some(report) = slot.as_ref() {
                panel.push_frame(report, 1000.0 / 60.0, 1.2);
            }
        }
        if i == 0 {
            log::info!("frame {}: стадий в отчёте {}", i, {
                let slot = report_slot.lock().unwrap();
                slot.as_ref().map_or(0, |r| r.stages.len())
            });
        }
    }
    let report = report_slot
        .lock()
        .unwrap()
        .clone()
        .expect("отчёт кадра опубликован");
    assert!(!report.stages.is_empty(), "отчёт без стадий");
    assert!(report.encode_ms > 0.0, "encode_ms не замерился");
    assert_eq!(
        panel.history.len(),
        frames as usize,
        "история наполнилась всеми кадрами"
    );
    log::info!(
        "история: {} кадров, encode последнего {:.2} мс",
        panel.history.len(),
        report.encode_ms
    );
    // GPU-тайминги: маппинг resolve'а стартует после submit'а; дожидаемся
    // опроса и рендерим ещё один кадр, чтобы poll_ready в render() поднял
    // данные в отчёт, затем проверяем мс.
    if gpu_timing {
        renderer.service_gpu_timer(&device);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render_batched(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit(commands);
        renderer.service_gpu_timer(&device);
        let report = report_slot
            .lock()
            .unwrap()
            .clone()
            .expect("отчёт после GPU-кадра");
        let total_gpu: f32 = report.stages.iter().map(|s| s.gpu_ms).sum();
        log::info!(
            "GPU-тайминги: Σ {:.2} мс по {} стадиям",
            total_gpu,
            report.stages.len()
        );
        assert!(
            total_gpu > 0.0,
            "GPU-тайминги включены, но мс по стадиям нулевые (readback не доехал)"
        );
        let passes_with_gpu = report
            .stages
            .iter()
            .filter(|s| !s.pass_gpu_ms.is_empty())
            .count();
        assert!(
            passes_with_gpu > 0,
            "per-pass GPU-мс пусты при включённых таймингах"
        );
        panel.push_frame(&report, 1000.0 / 60.0, 1.2);
    }

    // ── Отрисовка тела панели egui → PNG ──
    let ctx = egui::Context::default();
    let mut egui_renderer =
        egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());
    let mut texts = Vec::new();
    for _ in 0..2 {
        // Два кадра: прогрев (панели рисуются сразу, атлас шрифта — нет).
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(WIDTH as f32, HEIGHT as f32),
        ));
        let full = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::default().fill(egui::Color32::from_rgb(0x1a, 0x1b, 0x1e)))
                .show(ui, |ui| {
                    if panel_open {
                        graphon_app::profiler_panel::panel_body(ui, &mut panel);
                    }
                });
        });
        texts = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        let clipped = ctx.tessellate(full.shapes, full.pixels_per_point);
        let mut deltas = full.textures_delta;
        for (id, ds) in &deltas.set {
            for d in ds {
                egui_renderer.update_texture(&device, &queue, *id, d);
            }
        }
        deltas.free.clear();
        deltas.set.clear();
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [WIDTH, HEIGHT],
            pixels_per_point: full.pixels_per_point,
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("profiler_smoke egui"),
        });
        let user_cmds =
            egui_renderer.update_buffers(&device, &queue, &mut encoder, &clipped, &screen);
        let mut rpass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("profiler_smoke egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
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
    if panel_open {
        let stages_title = if panel.gpu_timing {
            "Стадии (CPU/GPU, последний кадр)"
        } else {
            "Стадии (CPU, последний кадр)"
        };
        for needle in ["Структура кадра", "Время кадра (dt)", stages_title]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "панель «Профайлер»: «{needle}» пропала из кадра: {texts:?}"
            );
        }
    }

    // ── Сохранение PNG ──
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("profiler_smoke readback"),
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
    let (tx, rx) = mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");

    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("не удалось создать artifacts/");
    let tag = std::env::var("GRAPHON_PROFILER_TAG").unwrap_or_default();
    let suffix = if tag.is_empty() {
        String::new()
    } else {
        format!("_{tag}")
    };
    let path = out_dir.join(format!("profiler_smoke{suffix}.png"));
    let mut rgba = data.to_vec();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2); // BGRA → RGBA
    }
    drop(data);
    readback.unmap();
    let file = std::fs::File::create(&path).expect("создать файл");
    let mut png_enc = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    png_enc.set_color(png::ColorType::Rgba);
    png_enc.set_depth(png::BitDepth::Eight);
    png_enc
        .write_header()
        .expect("png header")
        .write_image_data(&rgba)
        .expect("png данные");
    log::info!("saved {} (панель открыта: {panel_open})", path.display());
}
