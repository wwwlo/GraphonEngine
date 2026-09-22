//! graphon_app — окно, главный цикл и связка мир → рендер.
//!
//! Управление: `Tab` — цикл debug view modes, `Esc` — выход.

use std::sync::Arc;
use std::time::{Duration, Instant};

use graphon_app::world::World;
use winit::{
    application::ApplicationHandler,
    event::{ElementState, KeyEvent, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, NamedKey},
    window::{Window, WindowId},
};

use graphon_gfx::Gfx;
use graphon_render::Renderer;

const INITIAL_SIZE: (u32, u32) = (1280, 720);
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

struct App {
    window: Option<Arc<Window>>,
    gfx: Option<Gfx>,
    renderer: Option<Renderer>,
    world: World,
    last_frame: Instant,
    fps_counter: (Instant, u64),
}

impl App {
    fn new() -> Self {
        Self {
            window: None,
            gfx: None,
            renderer: None,
            world: World::new(),
            last_frame: Instant::now(),
            fps_counter: (Instant::now(), 0),
        }
    }

    fn draw(&mut self) {
        let (Some(window), Some(gfx), Some(renderer)) = (&self.window, &mut self.gfx, &mut self.renderer)
        else {
            return;
        };

        let frame = match gfx.acquire_frame() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                // Свопчейн устарел (ресайз) — переконфигурируем и ждём следующий кадр.
                gfx.resize(window.inner_size().width, window.inner_size().height);
                window.request_redraw();
                return;
            }
            status => {
                // Timeout/Occluded/Lost/Validation — пропускаем кадр.
                log::warn!("surface status: {status:?}");
                window.request_redraw();
                return;
            }
        };
        let target = frame.texture.create_view(&Default::default());

        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        self.world.update(dt);

        let size = (gfx.config.width, gfx.config.height);
        let aspect = size.0 as f32 / size.1.max(1) as f32;
        let snapshot = self.world.extract(aspect, FOV_DEG, NEAR, FAR);

        let commands = renderer.render(&gfx.device, &gfx.queue, &snapshot, &target, size);
        gfx.queue.submit(Some(commands));
        // wgpu 30: present живёт на Queue.
        gfx.queue.present(frame);

        window.request_redraw();
        self.report_fps();
    }

    fn report_fps(&mut self) {
        self.fps_counter.1 += 1;
        let (started, frames) = self.fps_counter;
        let elapsed = started.elapsed();
        if elapsed >= Duration::from_secs(1) {
            log::info!(
                "fps: {:.0} (frame {}, view: {})",
                frames as f32 / elapsed.as_secs_f32(),
                self.renderer.as_ref().map(|r| r.frame_index()).unwrap_or(0),
                self.world.debug_view.as_str()
            );
            self.fps_counter = (Instant::now(), 0);
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title("GraphonEngine — фаза 1 (GBuffer + deferred + CSM)")
                        .with_inner_size(winit::dpi::PhysicalSize::new(
                            INITIAL_SIZE.0,
                            INITIAL_SIZE.1,
                        )),
                )
                .expect("не удалось создать окно"),
        );

        let gfx = Gfx::new(window.clone(), INITIAL_SIZE.0, INITIAL_SIZE.1);
        let render_scale = std::env::var("GRAPHON_SCALE")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1.0);
        let renderer = Renderer::new(&gfx.device, gfx.surface_format(), INITIAL_SIZE, render_scale);

        log::info!(
            "GPU: {} ({:?}), backend {:?}, format {:?}",
            gfx.adapter_info.name,
            gfx.adapter_info.device_type,
            gfx.adapter_info.backend,
            gfx.surface_format()
        );

        self.window = Some(window);
        self.gfx = Some(gfx);
        self.renderer = Some(renderer);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Destroyed => self.gfx = None,
            WindowEvent::Resized(size) => {
                if let Some(gfx) = &mut self.gfx {
                    gfx.resize(size.width, size.height);
                }
            }
            WindowEvent::KeyboardInput {
                event: KeyEvent { logical_key: key, state: ElementState::Pressed, .. },
                ..
            } => match key {
                Key::Named(NamedKey::Escape) => event_loop.exit(),
                Key::Named(NamedKey::Tab) => {
                    self.world.debug_view = self.world.debug_view.next();
                    log::info!("debug view: {}", self.world.debug_view.as_str());
                }
                _ => {}
            },
            WindowEvent::RedrawRequested => self.draw(),
            _ => {}
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let event_loop = EventLoop::new().expect("не удалось создать event loop");
    let mut app = App::new();
    event_loop.run_app(&mut app).expect("ошибка event loop");
}
