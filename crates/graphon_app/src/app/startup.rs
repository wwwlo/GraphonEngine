//! The loading surface belongs to the real editor window. Scene hydration and
//! GPU initialization share no mutable state and may proceed concurrently.
use super::{create_startup_window, App, Mode, PlayerCfg, RenderThread, RuntimeKey};
use crate::{
    editor_settings::EditorSettings, startup_scene::FirstFrameOutcome, window_mode::WindowMode,
};
use std::sync::Arc;
use std::time::Instant;
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

#[cfg(windows)]
mod native;

pub(super) enum Event {
    PrepareEditor,
    FirstScenePresent { verified: bool },
    Failed,
}

pub(super) struct Graphics {
    pub(super) render: RenderThread,
    pub(super) previews: crate::content_browser::PreviewStore,
    pub(super) rt_preview: Arc<crate::rt_preview::RtPreview>,
    pub(super) report: graphon_render::ReportSlot,
    pub(super) occlusion: graphon_render::render_graph::OcclusionSlot,
}

impl Graphics {
    fn new(
        window: &Arc<Window>,
        settings: &EditorSettings,
        first_present: Option<Box<dyn FnOnce(FirstFrameOutcome) + Send>>,
    ) -> Self {
        let scale = RuntimeKey::RenderScale
            .external()
            .and_then(|v| match v {
                graphon_runtime_config::Value::Float(x) => Some(x),
                _ => None,
            })
            .unwrap_or(settings.render.render_scale);
        let size = window.inner_size();
        let (instance, surface) = graphon_gfx::Gfx::create_surface(window.clone());
        let previews = Default::default();
        let rt_preview = Arc::new(crate::rt_preview::RtPreview::new());
        let report = graphon_render::render_graph::report_slot();
        let occlusion = graphon_render::render_graph::occlusion_slot();
        let render = RenderThread::spawn(
            surface,
            instance,
            window.clone(),
            (size.width.max(1), size.height.max(1)),
            scale,
            Arc::clone(&previews),
            report.clone(),
            occlusion.clone(),
            Arc::clone(&rt_preview),
            first_present,
        );
        Self {
            render,
            previews,
            rt_preview,
            report,
            occlusion,
        }
    }
}

struct Pending {
    window: Arc<Window>,
    settings: EditorSettings,
    mode: WindowMode,
}

pub(super) struct Bootstrap {
    mode: Mode,
    proxy: EventLoopProxy<Event>,
    started: Instant,
    pending: Option<Pending>,
    app: Option<App>,
    waiting: bool,
    failed: bool,
    #[cfg(windows)]
    overlay: Option<native::Overlay>,
}

impl Bootstrap {
    pub(super) fn new(mode: Mode, proxy: EventLoopProxy<Event>) -> Self {
        Self {
            mode,
            proxy,
            started: Instant::now(),
            pending: None,
            app: None,
            waiting: false,
            failed: false,
            #[cfg(windows)]
            overlay: None,
        }
    }

    fn prepare(&mut self, el: &ActiveEventLoop) {
        let Some(Pending {
            window,
            settings,
            mode,
        }) = self.pending.take()
        else {
            return;
        };
        let proxy = self.proxy.clone();
        let started = self.started;
        let gfx = Graphics::new(
            &window,
            &settings,
            Some(Box::new(move |outcome| {
                let elapsed = started.elapsed().as_secs_f64() * 1000.;
                match outcome {
                    FirstFrameOutcome::Failed => {
                        log::error!(
                            "STARTUP failed: render worker exited before first scene present"
                        );
                        let _ = proxy.send_event(Event::Failed);
                    }
                    FirstFrameOutcome::Presented => {
                        log::info!("STARTUP scene_first_present elapsed_ms={elapsed:.1}");
                        let _ = proxy.send_event(Event::FirstScenePresent { verified: true });
                    }
                    FirstFrameOutcome::StatusUnknown => {
                        log::warn!("STARTUP present_status_unknown elapsed_ms={elapsed:.1}");
                        let _ = proxy.send_event(Event::FirstScenePresent { verified: false });
                    }
                }
            })),
        );
        let mut app = App::new(Mode::Editor, settings);
        app.window_mode = mode;
        log::info!(
            "STARTUP world_ready elapsed_ms={:.1}",
            self.started.elapsed().as_secs_f64() * 1000.
        );
        #[cfg(windows)]
        if let Some(overlay) = &self.overlay {
            overlay.preparing_frame();
        }
        let already_focused = window.has_focus();
        let id = window.id();
        app.attach_window(el, window, gfx);
        if already_focused && app.startup_fullscreen_pending {
            app.window_event(el, id, WindowEvent::Focused(true));
        }
        app.update_title();
        self.app = Some(app);
    }
}

impl ApplicationHandler<Event> for Bootstrap {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.pending.is_some() || self.app.is_some() {
            return;
        }
        if self.mode == Mode::Player {
            let mut app = App::new(Mode::Player, EditorSettings::default());
            let title = app.title_string(false);
            let window = create_startup_window(
                el,
                Mode::Player,
                &app.settings,
                &mut app.window_mode,
                &app.player_cfg,
                &title,
            );
            let graphics = Graphics::new(&window, &app.settings, None);
            app.attach_window(el, window, graphics);
            self.app = Some(app);
            return;
        }
        let settings = EditorSettings::load();
        graphon_runtime_config::install_editor(&settings.runtime);
        crate::blend::set_editor_path(&settings.blender_path);
        let mut mode = settings.window.mode;
        let window = create_startup_window(
            el,
            Mode::Editor,
            &settings,
            &mut mode,
            &PlayerCfg::default(),
            "GraphonEngine",
        );
        #[cfg(windows)]
        {
            self.overlay = native::Overlay::new(&window);
            window.set_visible(true);
            if self
                .overlay
                .as_ref()
                .is_some_and(native::Overlay::paint_now)
            {
                log::info!(
                    "STARTUP splash_ready elapsed_ms={:.1}",
                    self.started.elapsed().as_secs_f64() * 1000.
                );
            }
        }
        self.waiting = true;
        self.pending = Some(Pending {
            window,
            settings,
            mode,
        });
        let _ = self.proxy.send_event(Event::PrepareEditor);
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: Event) {
        match event {
            Event::PrepareEditor => self.prepare(el),
            Event::Failed if self.waiting => {
                self.failed = true;
                #[cfg(windows)]
                if let Some(overlay) = &self.overlay {
                    overlay.failed();
                }
                if let Some(window) = self.app.as_ref().and_then(|app| app.window.as_ref()) {
                    window.set_title("GraphonEngine — Ошибка запуска рендера");
                }
            }
            Event::Failed => {}
            Event::FirstScenePresent { verified } if !self.failed => {
                self.waiting = false;
                #[cfg(windows)]
                drop(self.overlay.take());
                log::info!(
                    "STARTUP scene_visible elapsed_ms={:.1} native_status_verified={verified}",
                    self.started.elapsed().as_secs_f64() * 1000.
                );
            }
            Event::FirstScenePresent { .. } => {}
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.waiting {
            #[cfg(windows)]
            if let (WindowEvent::Resized(size), Some(overlay)) = (&event, &self.overlay) {
                overlay.resize(size.width, size.height);
            }
            if matches!(event, WindowEvent::CloseRequested | WindowEvent::Destroyed) {
                // Startup hasn't exposed an editable scene. Keep prior settings
                // intact, including last_scene/bookmarks for any failed startup.
                self.pending = None;
                self.app = None;
                el.exit();
                return;
            }
            if self.failed {
                return;
            }
            // No accidental editing through the loading view. Keep normal resize,
            // focus, redraw and close processing; never queue these inputs for replay.
            if matches!(
                event,
                WindowEvent::MouseInput { .. }
                    | WindowEvent::KeyboardInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::Touch(_)
                    | WindowEvent::Ime(_)
                    | WindowEvent::DroppedFile(_)
            ) {
                return;
            }
        }
        if let Some(app) = &mut self.app {
            app.window_event(el, id, event);
        }
    }

    fn device_event(&mut self, el: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        if !self.waiting {
            if let Some(app) = &mut self.app {
                app.device_event(el, id, event);
            }
        }
    }
}
