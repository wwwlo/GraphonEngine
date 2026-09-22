//! Рендер-поток (фаза 4, приём Bevy «pipelined rendering»): симуляция и
//! extract живут на главном потоке, весь GPU-путь (acquire → encode →
//! submit → present) — в выделенном. Мир и рендер разделены каналом:
//! по нему летит только [`Job`] с owned-снапшотом, без ссылок и локов.

use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::window::Window;

use graphon_gfx::Gfx;
use graphon_render::{RenderSnapshot, Renderer};

/// Задание рендер-потоку.
pub enum Job {
    /// Кадр: owned-снапшот (extract уже сделан на главном потоке).
    Frame(Box<RenderSnapshot>),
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
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let handle = std::thread::Builder::new()
            .name("graphon-render".into())
            .spawn(move || run(rx, surface, instance, window, initial, render_scale))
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
) {
    // Surface создан на главном потоке; адаптер/устройство — уже здесь.
    let mut gfx = Gfx::new(instance, surface, initial.0, initial.1);
    let mut renderer = Renderer::new(&gfx.device, gfx.surface_format(), initial, render_scale);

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
            Job::Frame(snapshot) => {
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
                gfx.queue.present(frame);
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
