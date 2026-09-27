//! Рендер-поток (фаза 4, приём Bevy «pipelined rendering»): симуляция и
//! extract живут на главном потоке, весь GPU-путь (acquire → encode →
//! submit → present) — в выделенном. Мир и рендер разделены каналом:
//! по нему летит только [`Job`] с owned-снапшотом, без ссылок и локов.

use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::window::Window;

use graphon_gfx::Gfx;
use graphon_render::mesh::MeshId;
use graphon_render::{RenderSnapshot, Renderer};

use crate::content_browser::{PREVIEW_SIZE, PreviewStore};
use crate::editor::UiFrame;

/// Задание рендер-потоку.
pub enum Job {
    /// Кадр: owned-снапшот (extract уже сделан на главном потоке); `photo` —
    /// сохранить кадр в PNG (фототест теней, клавиши P/T); `ui` — готовые
    /// примитивы панели редактора (этап 2), рисуются поверх сцены;
    /// `previews` — запросы 3D-превью мешей (id, имя) для Content Browser
    /// (этап 9c), обрабатываются ≤2 за кадр.
    Frame {
        snapshot: Box<RenderSnapshot>,
        photo: Option<std::path::PathBuf>,
        ui: Option<UiFrame>,
        previews: Vec<(u32, String)>,
    },
    /// Окно изменило размер.
    Resize(u32, u32),
    /// Завершение.
    Exit,
}

/// Ручка рендер-потока. Drop отправителя останавливает поток.
pub struct RenderThread {
    tx: Option<std::sync::mpsc::Sender<Job>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl RenderThread {
    pub fn spawn(
        surface: wgpu::Surface<'static>,
        instance: wgpu::Instance,
        window: Arc<Window>,
        initial: (u32, u32),
        render_scale: f32,
        previews: PreviewStore,
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let handle = std::thread::Builder::new()
            .name("graphon-render".into())
            .spawn(move || run(rx, surface, instance, window, initial, render_scale, previews))
            .expect("не удалось запустить рендер-поток");
        Self { tx: Some(tx), handle: Some(handle) }
    }

    pub fn send(&self, job: Job) {
        if let Some(tx) = &self.tx {
            // Ошибка = рендер-поток умер; кадр просто пропускается.
            let _ = tx.send(job);
        }
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Job::Exit);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run(
    rx: std::sync::mpsc::Receiver<Job>,
    surface: wgpu::Surface<'static>,
    instance: wgpu::Instance,
    window: Arc<Window>,
    initial: (u32, u32),
    render_scale: f32,
    previews: PreviewStore,
) {
    // Surface создан на главном потоке; адаптер/устройство — уже здесь.
    let mut gfx = Gfx::new(instance, surface, initial.0, initial.1);
    let mut renderer = Renderer::new(&gfx.device, gfx.surface_format(), initial, render_scale);
    // Оверлей панели редактора (этап 2): low-level рендерер egui-wgpu.
    // Формат — формат свопчейна (sRGB): внутри он выбирает entry point с
    // конверсией гамма→линейное, аппаратный sRGB-таргет кодирует обратно.
    let mut egui_renderer = egui_wgpu::Renderer::new(
        &gfx.device,
        gfx.surface_format(),
        egui_wgpu::RendererOptions::default(),
    );

    log::info!(
        "рендер-поток: GPU {} ({:?}), backend {:?}",
        gfx.adapter_info.name,
        gfx.adapter_info.device_type,
        gfx.adapter_info.backend
    );

    let mut fps = (Instant::now(), 0u64);
    let (mut encode_ms, mut encode_n) = (0.0f32, 0u64);
    // Первый кадр: GPU готов — будим главный цикл. Дальше кадры гоняются
    // по кругу «present → request_redraw → extract → Frame», темп задаёт
    // рендер-поток (vsync), а главный поток не успевает за очередью.
    window.request_redraw();
    loop {
        let job = match rx.recv() {
            Ok(job) => job,
            Err(_) => return, // отправитель умер
        };
        match job {
            Job::Resize(w, h) => {
                gfx.resize(w, h);
                window.request_redraw();
            }
            Job::Exit => return,
            Job::Frame { snapshot, photo, ui, previews: requests } => {
                let frame = match gfx.acquire_frame() {
                    wgpu::CurrentSurfaceTexture::Success(f)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
                    wgpu::CurrentSurfaceTexture::Outdated => {
                        gfx.resize(window.inner_size().width, window.inner_size().height);
                        window.request_redraw();
                        continue;
                    }
                    status => {
                        log::warn!("surface status: {status:?}");
                        // Пауза, чтобы вечный отказ surface не превратился
                        // в горячий цикл main ↔ render.
                        std::thread::sleep(Duration::from_millis(10));
                        window.request_redraw();
                        continue;
                    }
                };
                let target = frame.texture.create_view(&Default::default());

                let size = (gfx.config.width, gfx.config.height);
                // Аспект извлечён на главном потоке от размера окна — он
                // масштаб-инвариантен (внутренние таргеты той же пропорции).
                let t0 = Instant::now();
                let commands = renderer.render(&gfx.device, &gfx.queue, &snapshot, &target, size);
                encode_ms += t0.elapsed().as_secs_f32() * 1e3;
                encode_n += 1;
                gfx.queue.submit(Some(commands));
                // Фото — копия показанного кадра (финальный композит с CAS).
                // Копия обязана уйти в очередь до present: после present
                // текстура свопчейна невалидна. Копия идёт ДО оверлея egui —
                // фототесты получают чистый кадр без панели.
                if let Some(path) = photo {
                    let bgra = matches!(
                        gfx.surface_format(),
                        wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Bgra8Unorm
                    );
                    capture_png(&gfx.device, &gfx.queue, &frame.texture, size, bgra, &path);
                }
                // Оверлей панели редактора: рисуется ПОСЛЕ submit'а сцены —
                // submission'ы одной очереди исполняются по порядку, UI
                // ложится поверх кадра (LoadOp::Load, без очистки).
                if let Some(ui) = ui {
                    paint_ui(&mut egui_renderer, &gfx, &target, size, ui);
                }
                gfx.queue.present(frame);

                // 3D-превью мешей Content Browser (этап 9c): не более двух
                // за кадр — readback синхронный, очередь (≤ мешей в сцене)
                // исчерпывается за несколько кадров без рывков темпа.
                for (id, name) in requests.iter().take(2) {
                    let ready = previews.lock().unwrap().contains_key(name);
                    if ready {
                        continue;
                    }
                    if let Some(rgba) = renderer.render_preview(
                        &gfx.device,
                        &gfx.queue,
                        &snapshot.meshes,
                        MeshId(*id),
                    ) {
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [PREVIEW_SIZE, PREVIEW_SIZE],
                            &rgba,
                        );
                        previews.lock().unwrap().insert(name.clone(), image);
                    }
                }

                // Кадр на экране — можно готовить следующий: темп кадра
                // задаёт vsync, очередь в канале не растёт.
                window.request_redraw();

                fps.1 += 1;
                let elapsed = fps.0.elapsed();
                if elapsed >= Duration::from_secs(1) {
                    log::info!(
                        "fps: {:.0} (рендер-поток), encode {:.2} ms/кадр",
                        fps.1 as f32 / elapsed.as_secs_f32(),
                        encode_ms / encode_n.max(1) as f32,
                    );
                    fps = (Instant::now(), 0);
                    (encode_ms, encode_n) = (0.0, 0);
                }
            }
        }
    }
}

/// Отрисовка примитивов панели редактора поверх кадра (этап 2). Текстуры
/// (атлас шрифтов) обновляются через очередь сразу, вершины/индексы и
/// render pass идут одним encoder'ом; submit выполняет вызывающий код —
/// после submit'а сцены, до present (порядок = UI поверх картинки).
fn paint_ui(
    renderer: &mut egui_wgpu::Renderer,
    gfx: &Gfx,
    target: &wgpu::TextureView,
    size: (u32, u32),
    mut ui: UiFrame,
) {
    // Дельты текстур (первый кадр — атлас шрифтов; браузер — превью и
    // миниатюры): upload через очередь. set — SmallVec: патчи приходят
    // кусочками.
    for (id, deltas) in &ui.textures_delta.set {
        for delta in deltas {
            renderer.update_texture(&gfx.device, &gfx.queue, *id, delta);
        }
    }
    for id in &ui.textures_delta.free {
        renderer.free_texture(id);
    }
    // egui 0.36: TexturesDelta паникует на Drop с необработанными дельтами —
    // выше они применены, помечаем как поглощённые.
    ui.textures_delta.clear();
    if ui.primitives.is_empty() {
        return;
    }

    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [size.0, size.1],
        pixels_per_point: ui.pixels_per_point,
    };
    let mut encoder = gfx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("egui overlay") });
    let user_cmds = renderer.update_buffers(&gfx.device, &gfx.queue, &mut encoder, &ui.primitives, &screen);
    // LoadOp::Load — не очищаем кадр, рисуем поверх сцены. forget_lifetime:
    // render() egui-wgpu требует RenderPass<'static> (ресурсы держит сам).
    let mut rpass = encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("egui overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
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
    renderer.render(&mut rpass, &ui.primitives, &screen);
    drop(rpass);
    let mut cmds = user_cmds;
    cmds.push(encoder.finish());
    gfx.queue.submit(cmds);
}

/// Захват кадра в PNG (фототест теней): копия текстуры свопчейна в буфер,
/// выгрузка на CPU и запись файла. Блокирует рендер-поток на время сохранения
/// — фото редки (клавиши P/T), пропуск одного кадра не виден.
fn capture_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    size: (u32, u32),
    bgra: bool,
    path: &std::path::Path,
) {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let row = w * 4;
    // Строки COPY-буфера выровнены на 256 байт (ширина окна произвольная).
    let bpr = (row + 255) / 256 * 256;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("photo readback"),
        size: (bpr * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bpr as u32),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).expect("приёмник жив");
        });
    device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");

    // Снятие выравнивания строк + BGRA → RGBA.
    let mut rgba = vec![0u8; row * h];
    for (dst, src) in rgba.chunks_exact_mut(row).zip(data.chunks(bpr)) {
        dst.copy_from_slice(&src[..row]);
    }
    drop(data);
    readback.unmap();
    if bgra {
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
    }

    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = std::fs::File::create(path).expect("создать фото");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size.0, size.1);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().expect("png header").write_image_data(&rgba).expect("png данные");
    log::info!("фото: {}", path.display());
}
