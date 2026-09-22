//! graphon_app — окно, главный цикл и связка мир → рендер.
//!
//! Фаза 4, pipelined rendering (приём Bevy): главный поток — симуляция и
//! extract, GPU-путь живёт в рендер-потоке (render_thread). Потоки связаны
//! каналом owned-заданий, без ссылок и локов.
//!
//! Управление: `Tab` — цикл debug view modes, `Esc` — выход.

use std::sync::Arc;
use std::time::Instant;

use graphon_app::render_thread::{Job, RenderThread};
use graphon_app::world::World;
use winit::{
    application::ApplicationHandler,
    event::{ElementState, KeyEvent, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, NamedKey},
    window::{Window, WindowId},
};

const INITIAL_SIZE: (u32, u32) = (1280, 720);
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

struct App {
    window: Option<Arc<Window>>,
    render: Option<RenderThread>,
    world: World,
    last_frame: Instant,
}

impl App {
    fn new() -> Self {
        let mut world = World::new();
        // Стресс-тест фазы 5: GRAPHON_ROCKS=N — поле из N «камней»
        // (GPU-driven indirect-батчи + BVH GI-прокси).
        if let Ok(n) = std::env::var("GRAPHON_ROCKS") {
            if let Ok(n) = n.parse::<usize>() {
                world.populate_rocks(n);
            }
        }
        Self {
            window: None,
            render: None,
            world,
            last_frame: Instant::now(),
        }
    }

    /// Кадр главного потока: симуляция → extract → задание рендер-потоку.
    fn frame(&mut self) {
        let Some(window) = &self.window else { return };

        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        self.world.update(dt);

        let size = window.inner_size();
        let aspect = size.width as f32 / size.height.max(1) as f32;
        let snapshot = self.world.extract(aspect, FOV_DEG, NEAR, FAR);

        if let Some(render) = &self.render {
            render.send(Job::Frame(Box::new(snapshot)));
        }
        window.request_redraw();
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
                        .with_title("GraphonEngine — фаза 5 (GPU-driven)")
                        .with_inner_size(winit::dpi::PhysicalSize::new(
                            INITIAL_SIZE.0,
                            INITIAL_SIZE.1,
                        )),
                )
                .expect("не удалось создать окно"),
        );

        let render_scale = std::env::var("GRAPHON_SCALE")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1.0);
        // Surface обязан родиться на главном потоке (raw-хендлы окна).
        let (instance, surface) = graphon_gfx::Gfx::create_surface(window.clone());
        let render =
            RenderThread::spawn(surface, instance, window.clone(), INITIAL_SIZE, render_scale);

        self.window = Some(window);
        self.render = Some(render);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.render = None; // Drop отправит Exit и дождётся потока
                event_loop.exit();
            }
            WindowEvent::Destroyed => self.render = None,
            WindowEvent::Resized(size) => {
                if let Some(render) = &self.render {
                    render.send(Job::Resize(size.width, size.height));
                }
            }
            WindowEvent::KeyboardInput {
                event: KeyEvent { logical_key: key, state: ElementState::Pressed, .. },
                ..
            } => match key {
                Key::Named(NamedKey::Escape) => {
                    self.render = None;
                    event_loop.exit();
                }
                Key::Named(NamedKey::Tab) => {
                    self.world.debug_view = self.world.debug_view.next();
                    log::info!("debug view: {}", self.world.debug_view.as_str());
                }
                _ => {}
            },
            WindowEvent::RedrawRequested => self.frame(),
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
