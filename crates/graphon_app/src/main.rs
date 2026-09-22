//! graphon_app — окно, главный цикл и связка мир → рендер.
//!
//! Фаза 4, pipelined rendering (приём Bevy): главный поток — симуляция и
//! extract, GPU-путь живёт в рендер-потоке (render_thread). Потоки связаны
//! каналом owned-заданий, без ссылок и локов.
//!
//! Управление: `ЛКМ` — захват камеры (свободный полёт), `WASD` — полёт,
//! мышь — взгляд, `Esc` — отпустить курсор / выход, `Tab` — debug view modes.

use std::sync::Arc;
use std::time::Instant;

use graphon_app::render_thread::{Job, RenderThread};
use graphon_app::world::World;
use winit::{
    application::ApplicationHandler,
    event::{ElementState, KeyEvent, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, Key, NamedKey, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};

const INITIAL_SIZE: (u32, u32) = (1280, 720);
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Чувствительность мыши (радиан на пиксель).
const MOUSE_SENS: f64 = 0.0022;

struct App {
    window: Option<Arc<Window>>,
    render: Option<RenderThread>,
    world: World,
    last_frame: Instant,
    /// Зажатые клавиши полёта: [W, A, S, D] — физические коды (раскладка
    /// не важна: W = KeyW, даже в ЙЦУКЕН).
    keys: [bool; 4],
    /// Курсор захвачен (свободная камера активна).
    grabbed: bool,
    /// Накопленная дельта мыши с прошлого кадра.
    mouse_delta: (f64, f64),
    cursor_last: Option<(f64, f64)>,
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
            keys: [false; 4],
            grabbed: false,
            mouse_delta: (0.0, 0.0),
            cursor_last: None,
        }
    }

    /// Кадр главного потока: симуляция → extract → задание рендер-потоку.
    fn frame(&mut self) {
        let Some(window) = &self.window else { return };

        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        self.world.update(dt);

        // Свободная камера: дельта мыши → взгляд, WASD → полёт.
        if self.world.free_cam {
            let (dx, dy) = self.mouse_delta;
            self.mouse_delta = (0.0, 0.0);
            self.world
                .rotate_camera(dx as f32 * MOUSE_SENS as f32, dy as f32 * MOUSE_SENS as f32);
            let fwd = (self.keys[0] as i32 - self.keys[2] as i32) as f32;
            let strafe = (self.keys[3] as i32 - self.keys[1] as i32) as f32;
            self.world.move_camera(fwd, strafe, dt);
        }

        let size = window.inner_size();
        let aspect = size.width as f32 / size.height.max(1) as f32;
        let snapshot = self.world.extract(aspect, FOV_DEG, NEAR, FAR);

        if let Some(render) = &self.render {
            render.send(Job::Frame(Box::new(snapshot)));
        }
        window.request_redraw();
    }

    fn release_cursor(window: &Window, app: &mut Self) {
        app.grabbed = false;
        app.cursor_last = None;
        let _ = window.set_cursor_grab(CursorGrabMode::None);
        window.set_cursor_visible(true);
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
                        .with_title(
                            "GraphonEngine — фаза 5 (GPU-driven) · ЛКМ: камера, WASD: полёт, Esc: выход",
                        )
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
                event: KeyEvent { logical_key: key, physical_key, state, .. },
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                // Физические коды — раскладонезависимо (W = KeyW и в ЙЦУКЕН).
                match physical_key {
                    PhysicalKey::Code(KeyCode::KeyW) => self.keys[0] = pressed,
                    PhysicalKey::Code(KeyCode::KeyA) => self.keys[1] = pressed,
                    PhysicalKey::Code(KeyCode::KeyS) => self.keys[2] = pressed,
                    PhysicalKey::Code(KeyCode::KeyD) => self.keys[3] = pressed,
                    _ => {}
                }
                if pressed {
                    match key {
                        Key::Named(NamedKey::Escape) => {
                            if self.grabbed {
                                if let Some(window) = self.window.clone() {
                                    Self::release_cursor(&window, self);
                                }
                            } else {
                                self.render = None;
                                event_loop.exit();
                            }
                        }
                        Key::Named(NamedKey::Tab) => {
                            self.world.debug_view = self.world.debug_view.next();
                            log::info!("debug view: {}", self.world.debug_view.as_str());
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                if pressed && button == MouseButton::Left && !self.grabbed {
                    // Захват: свободная камера наследует текущий ракурс.
                    if let Some(window) = self.window.clone() {
                        if window.set_cursor_grab(CursorGrabMode::Locked).is_ok() {
                            window.set_cursor_visible(false);
                            self.grabbed = true;
                            self.cursor_last = None;
                            self.world.enable_free_camera();
                        }
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if !self.grabbed {
                    return;
                }
                match self.cursor_last {
                    Some(last) => {
                        self.mouse_delta.0 += position.x - last.0;
                        self.mouse_delta.1 += position.y - last.1;
                    }
                    None => {}
                }
                self.cursor_last = Some((position.x, position.y));
            }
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
