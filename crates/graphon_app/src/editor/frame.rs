//! Кадр UI редактора: UiFrame (результат пайнтинга) и EditorUi
//! (egui-контекст, build кадра: панели, Areas, плавающие окна).
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;
use graphon_runtime_config::Key as RuntimeKey;

/// Готовые к отрисовке примитивы UI одного кадра: owned-данные (Send),
/// ничего не ссылается на Context/State главного потока.
pub struct UiFrame {
    /// Высокий DPI: физические пиксели на логический point.
    pub pixels_per_point: f32,
    /// Дельты текстур атласа шрифтов/иконок (обычно пуст после первого кадра).
    pub textures_delta: egui::TexturesDelta,
    /// Затесселированные примитивы с клип-прямоугольниками.
    pub primitives: Vec<egui::ClippedPrimitive>,
}

impl UiFrame {
    /// Суммарный размер данных UI (диагностика; примитивы обычно < 1 МБ).
    pub fn is_empty(&self) -> bool {
        self.primitives.is_empty()
    }
}

/// Панель редактора: egui-контекст + мост ввода winit.
pub struct EditorUi {
    /// egui-контекст (трасса ввода читает его гейты на событии).
    pub ctx: Context,
    pub(crate) state: State,
    /// Мутируемое состояние сессии — отдельный структур: замыкание run_ui
    /// заимствует его ЦЕЛИКОМ (&mut session), не конфликтуя с self.ctx.
    pub session: EditorSession,
    /// Фокус ввода egui на ПРОШЛОМ кадре: пропуск Key-событий в egui
    /// (текстовое поле поиска браузера) с лагом в один кадр.
    pub(crate) wants_keyboard_prev: bool,
    /// Готовые 3D-превью мешей (этап 9c): общее хранилище с рендер-потоком.
    pub previews: crate::content_browser::PreviewStore,
    /// Ячейка отчёта кадра (RG-a): клоны у рендер-потока и панели «Конвейер».
    report_slot: graphon_render::ReportSlot,
    /// Стор миниатюр ресурсов (RG-d): общий с рендер-потоком.
    rt_preview: std::sync::Arc<crate::rt_preview::RtPreview>,
    /// Кастомный кэпшен рамлесс-окна: строка заголовка и кнопки min/max/
    /// close в ленте + грипсы ресайза (false — нативная рамка ОС,
    /// window.native_frame в настройках; см. caption.rs).
    custom_chrome: bool,
}

impl EditorUi {
    pub fn new(
        window: &Window,
        previews: crate::content_browser::PreviewStore,
        report_slot: graphon_render::ReportSlot,
        rt_preview: std::sync::Arc<crate::rt_preview::RtPreview>,
        custom_chrome: bool,
    ) -> Self {
        let ctx = Context::default();
        super::tessellation::set_parallel(&ctx, RuntimeKey::EguiRayon.enabled());
        let texture_picker_prefs = crate::texture_picker::SavedPreferences::default();
        texture_picker_prefs.bind(&ctx);
        // Шрифты (R6): до первого кадра — Plex/JetBrains/Noto на атлас.
        crate::editor::fonts::install(&ctx);
        let state = State::new(
            ctx.clone(),
            ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        Self {
            ctx,
            state,
            wants_keyboard_prev: false,
            previews,
            report_slot,
            rt_preview,
            custom_chrome,
            session: EditorSession {
                selected_reflection_probe: None,
                probe_cube_bake: None,
                visible: true,
                selected: None,
                selected_surface: Some(0),
                surface_flash: None,
                selected_group: None,
                selected_camera: None,
                selected_light: None,
                selected_emitter: None,
                selected_particles: None,
                selected_decal: None,
                selected_post_volume: None,
                selected_world: false,
                float_rects: std::collections::BTreeMap::new(),
                icon_hits: Vec::new(),
                extra_selected: Vec::new(),
                locked: Default::default(),
                reveal_entity: None,
                copied: Vec::new(),
                transform_clipboard: None,
                box_select: None,
                pending_context_menu: None,
                ui_rects: Vec::new(),
                ui_hole_px: None,
                shader_editor_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("shadergraph"),
                shader_editing: if std::env::var("GRAPHON_PANEL").as_deref() == Ok("shadergraph") {
                    Some(String::new())
                } else {
                    None
                },
                shader_close_pending: false,
                shader_panel: Default::default(),
                behavior_panel: Default::default(),
                behavior_debug: Default::default(),
                behavior_editor_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("behavior"),
                behavior_editing: if std::env::var("GRAPHON_PANEL").as_deref() == Ok("behavior") {
                    Some(String::new())
                } else {
                    None
                },
                ui_editor_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("ui"),
                ui_editing: if std::env::var("GRAPHON_PANEL").as_deref() == Ok("ui") {
                    Some(String::new())
                } else {
                    None
                },
                ui_panel: Default::default(),
                ui_tabs: Vec::new(),
                ui_stash: Default::default(),
                ui_close_pending: None,
                ui_editor_docked: false,
                behavior_sound_preview: Vec::new(),
                play_snapshot: None,
                play_return: None,
                scene_path: String::new(),
                scenes: Vec::new(),
                active_scene: 0,
                next_scene_handle: 1,
                pending_guard: None,
                quit_confirmed: false,
                recent_scenes: Vec::new(),
                scene_camera_views: std::collections::BTreeMap::new(),
                load_error: None,
                load_warnings: Vec::new(),
                shader_report: None,
                toasts: Vec::new(),
                spawned: 0,
                gizmo_drag: None,
                collider_drag: None,
                spline_drag: None,
                undo: Vec::new(),
                redo: Vec::new(),
                fps_ema: 0.0,
                browser: {
                    // Пользовательские настройки браузера (избранное,
                    // сохранённые поиски) — этап 15e, вне assets/.
                    let mut browser = Browser::for_editor();
                    browser.settings = crate::editor_settings::EditorSettings::load();
                    // GRAPHON_PANEL=browser — смоук-хук (SG7d): браузер открыт
                    // в папке графов — тайлы .gsg запрашивают превью
                    // материал-шаров у рендер-потока.
                    if std::env::var("GRAPHON_PANEL").as_deref() == Ok("browser") {
                        browser.open_in("shader_graphs");
                    }
                    browser
                },
                outliner: Outliner::new(),
                details: crate::details::Details::new(),
                main_open: true,
                history_open: true,
                // GRAPHON_PANEL=console — смоук-хук: консоль открыта со старта.
                console_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("console"),
                anim_open: true,
                settings_open: false,
                runtime_settings: Default::default(),
                blender: Default::default(),
                dithering_open: false,
                texture_picker_prefs,
                blue_noise_generator: None,
                project_open: false,
                project_docked: false,
                surface_delete_pending: None,
                window_prefs: Default::default(),
                audio_output_device: None,
                audio_output_devices: None,
                audio_output_active: None,
                audio_output_refresh: false,
                window: None,
                editor_cam: Default::default(),
                // Этап 29: бывшие плавающие окна по умолчанию плавают.
                main_docked: false,
                history_docked: false,
                console_docked: false,
                console: Default::default(),
                anim_docked: false,
                shader_editor_docked: false,
                behavior_editor_docked: false,
                show_grid: true,
                gizmo_local: false,
                gizmo_mode: Default::default(),
                grid_step: 1.0,
                snap_mode: super::SnapMode::Grid,
                tool: crate::editor::brush::Tool::Select,
                brush: Default::default(),
                brush_drag: None,
                brush_gesture: 0,
                grass: Default::default(),
                scatter_selected: Vec::new(),
                scatter_search: String::new(),
        selected_scatter_field:None,
        scatter_staged_meshes:Default::default(),
                grass_world_radius_m: 0.0,
                scatter_window_open: true,
                scatter_window_docked: false,
                grass_drags: Vec::new(),
                grass_gesture: 0,
                scatter_noise_cache: Default::default(),
                // Значки сущностей (этап 26): GRAPHON_ICONS=0 — A/B-смоук.
                show_icons: RuntimeKey::Icons.enabled(),
                show_icon_labels: false,
                show_camera_frustums: true,
                show_skeleton: true,
                show_colliders: true,
                show_navmesh: true,
                navmesh_color: crate::editor_settings::default_navmesh_color(),
                show_ai_debug: false,
                show_probes: true,
                anim_object: None,
                anim_retarget_source: None,
                anim_retarget_overrides: Default::default(),
                anim_fade: 0.4,
                anim_events_clip: None,
                anim_editor: Default::default(),
                // GRAPHON_PANEL=curveeditor — смоук-хук: редактор .gecv открыт
                // со старта (стражи видимости окна).
                curve_editor_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("curveeditor"),
                curve_editing: None,
                curve_docked: false,
                curve_load_failed: Default::default(),
                particle_graph_diagnostic: None,
                curve_draft: None,
                curve_draft_rel: None,
                curve_saved_text: None,
                // GRAPHON_PANEL=input — смоук-хук: окно «Ввод» открыто со
                // старта (стражи видимости окна).
                input_window_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("input"),
                input_window_docked: false,
                // GRAPHON_PANEL=navmesh — смоук-хук: окно «Навмеш» открыто
                // со старта (стражи видимости окна).
                navmesh_window_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("navmesh"),
                navmesh_window_docked: false,
                // GRAPHON_PANEL=nla — смоук-хук: окно «НЛА» открыто со старта
                // (стражи видимости окна).
                nla_window_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("nla"),
                nla_window_docked: false,
                nla_editing: None,
                nla_draft: None,
                nla_draft_rel: None,
                nla_saved_text: None,
                machine_window_open: false,
                machine_window_docked: true,
                machine_editing: None,
                machine_draft: None,
                machine_draft_rel: None,
                machine_saved_text: None,
                machine_graph_mode: false,
                machine_graph_positions: std::collections::HashMap::new(),
                sequence_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("sequence"),
                sequence_docked: false,
                sequence_editing: None,
                sequence_draft: None,
                sequence_draft_rel: None,
                sequence_saved_text: None,
                sequence_editor: Default::default(),
                sequence_preview: None,
                machine_graph_selected: None,
                machine_graph_selected_state: None,
                nla_editor: Default::default(),
                navmesh_config: Default::default(),
                navmesh_last_bake: None,
                navmesh_link_status: None,
                probe_last_bake: Default::default(),
                probe_bake: None,
                probe_selected: 0,
                selected_fog_volume: None,
                input_edit_mode: false,
                input_capture: None,
                hotkey_rebinds: Default::default(),
                hotkey_capture: None,
                hotkey_filter: String::new(),
                input_draft: None,
                input_draft_rel: None,
                input_new_action: String::new(),
                input_new_axis: String::new(),
                // GRAPHON_PANEL=rendergraph — смоук-хук RG-e: панель открыта
                // со старта и с выбранным LightBuffer — скриншот показывает
                // детали + миниатюру (PrintWindow без синтетики).
                render_graph_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("rendergraph"),
                render_graph_panel: {
                    let mut panel: crate::render_graph_panel::PanelState = Default::default();
                    if std::env::var("GRAPHON_PANEL").as_deref() == Ok("rendergraph") {
                        panel.selected = Some(crate::render_graph_panel::NodeRef::Res(
                            graphon_render::render_graph::topology().resource("light_buffer"),
                        ));
                    }
                    panel
                },
                // GRAPHON_PANEL=profiler — смоук-хук: панель «Профайлер»
                // открыта со старта (этап 2.3, скриншот окна).
                profiler_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("profiler"),
                profiler_docked: false,
                profiler_panel: Default::default(),
                // GRAPHON_PANEL=audiomixer — смоук-хук: окно «Микшер» открыто.
                audio_mixer_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("audiomixer"),
                audio_mixer_docked: false,
                ribbon: Default::default(),
                attach_pick: false,
                bookmark_slots: Default::default(),
                pending_bookmark_jump: None,
                refs: crate::refs_index::RefsIndex::default(),
                refs_dirty: true,
                build: Default::default(),
            },
        }
    }

    /// Пропуск события через egui. Возвращает true, если событие съедено
    /// панелью (клик по окну UI, ввод в текстовое поле) — игре его отдавать
    /// нельзя. Клавиатура гейтится ТОЛЬКО при реальном фокусе ввода:
    /// egui-winit всегда съедает Tab («фокус первого элемента»), а Tab у
    /// игры — цикл debug-режимов.
    pub fn on_window_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        let saving = save_prompt::pending(&self.session);
        if saving
            && matches!(
                event,
                WindowEvent::CloseRequested | WindowEvent::DroppedFile(_)
            )
        {
            return true;
        }
        if (saving || crate::texture_picker::is_open(&self.ctx))
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. }
                    | WindowEvent::Ime { .. }
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
                    | WindowEvent::CursorMoved { .. }
                    | WindowEvent::Touch(_)
                    | WindowEvent::PinchGesture { .. }
                    | WindowEvent::PanGesture { .. }
                    | WindowEvent::RotationGesture { .. }
                    | WindowEvent::DoubleTapGesture { .. }
            )
        {
            let _ = self.state.on_window_event(window, event);
            return true;
        }
        // СКМ на холсте шейдер-графа — пан канваса (Blender/Unity), в том
        // числе с нод: фреймы нод snarl владеют любым драгом (двигают ноду
        // только по ЛКМ, но СКМ глотают), а отобрать чужой драг у egui
        // нельзя. Поэтому СКМ в прямоугольнике холста не уходит в egui
        // вовсе — панель считает пан сама (pending_pan, как pending_zoom).
        if let WindowEvent::MouseInput {
            button: winit::event::MouseButton::Middle,
            state: btn,
            ..
        } = event
        {
            // СКМ на холстах шейдер-графа и дизайнера UI — пан канваса
            // (Blender/Unity): ноды/виджеты egui драг не отдают, пан считаем
            // сами по rect'у канваса прошлого кадра.
            let over_ui_canvas = self.session.ui_editor_open
                && self.session.ui_panel.canvas_rect.is_some_and(|r| {
                    r.contains(
                        self.ctx
                            .input(|i| i.pointer.latest_pos())
                            .unwrap_or_default(),
                    )
                });
            if over_ui_canvas || self.session.ui_panel.mmb_down {
                let down = matches!(btn, winit::event::ElementState::Pressed);
                self.session.ui_panel.mmb_down = down;
                if !down {
                    self.session.ui_panel.mmb_last = None;
                }
                return true;
            }
            let panel = &mut self.session.shader_panel;
            let over_canvas = self.session.shader_editor_open
                && panel.canvas_view.is_some_and(|(_, r)| {
                    r.contains(
                        self.ctx
                            .input(|i| i.pointer.latest_pos())
                            .unwrap_or_default(),
                    )
                });
            if over_canvas || panel.mmb_down {
                panel.mmb_down = matches!(btn, winit::event::ElementState::Pressed);
                if !panel.mmb_down {
                    panel.mmb_last = None;
                }
                return true;
            }
        }
        let resp = self.state.on_window_event(window, event);
        match event {
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime { .. } => {
                self.ctx.egui_wants_keyboard_input()
            }
            // Файлы из проводника ОС (DB2): копим в очередь браузера,
            // импортирует drain_os_drops в очередном кадре build.
            WindowEvent::DroppedFile(path) => {
                self.session.browser.os_drops.push(path.clone());
                true
            }
            WindowEvent::HoveredFile(_) => {
                self.session.browser.os_hover = true;
                true
            }
            WindowEvent::HoveredFileCancelled => {
                self.session.browser.os_hover = false;
                true
            }
            // Мышь (этап 30b): правильная маршрутизация между egui и камерой.
            // egui получает все события всегда (см. вызов State выше),
            // consumed — только совет приложению. Правила:
            //  · над лентой/док-панелью (ui_rects) — всё egui: панели не
            //    Area, сам egui их не гейтит;
            //  · ПКМ и колесо над вьюпортом — всегда камера: перехваты
            //    egui-оверлеев (ловушка драга гизмо) не глотают орбиту/зум;
            //  · ЛКМ над вьюпортом — как решил egui (драг ручек гизмо).
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } => {
                if self.pointer_over_panel() {
                    true
                } else if matches!(
                    event,
                    WindowEvent::MouseInput {
                        button: winit::event::MouseButton::Right,
                        ..
                    }
                ) {
                    // ПКМ над плавающим окном (шейдер-граф, рендер-граф…) —
                    // egui: без гейта приложение поверх окна открывало меню
                    // сцены и захватывало курсор (луч world.probe летит
                    // сквозь Area). Интерактивные traps transform/collider/
                    // spline-гизмо исключаем: они обслуживают ЛКМ во
                    // viewport и не должны глотать ПКМ-орбиту.
                    self.ctx
                        .input(|i| i.pointer.latest_pos())
                        .is_some_and(|p| pointer_over_blocking_egui_area(&self.ctx, p))
                } else if matches!(event, WindowEvent::MouseWheel { .. }) {
                    // Колесо над плавающим окном/меню (интерактивная Area) —
                    // egui: скролл списка или пан холста, камера молчит.
                    // Плавающие окна не входят в ui_rects доков — без этой
                    // ветки колесо над окном шейдер-графа зумило камеру.
                    // Viewport traps (включая spline) здесь исключены.
                    self.ctx
                        .input(|i| i.pointer.latest_pos())
                        .is_some_and(|p| pointer_over_blocking_egui_area(&self.ctx, p))
                } else {
                    resp.consumed
                }
            }
            _ => resp.consumed,
        }
    }

    /// Курсор над Panel-поверхностью прошлого кадра (лента, доки).
    pub(crate) fn pointer_over_panel(&self) -> bool {
        self.ctx
            .input(|i| i.pointer.latest_pos())
            .is_some_and(|p| self.session.ui_rects.iter().any(|r| r.contains(p)))
    }

    /// Кадр UI: панель → FullOutput → треугольники. Вызывается каждый кадр
    /// главного цикла ДО extract — кнопки мутируют мир, изменения уходят в
    /// рендер уже этим кадром. `camera_grabbed` — курсор захвачен камерой:
    /// гизмо тогда скрывается (egui-указатель заморожен, драг невозможен, а
    /// ловушка драга съедала бы центр-клики выбора).
    pub fn build(
        &mut self,
        window: &Window,
        world: &mut World,
        dt: f32,
        frame_dt: f32,
        camera_grabbed: bool,
        input: &mut crate::input_map::InputBindings,
    ) -> UiFrame {
        // Профайлер: замер длительности постройки UI кадра (сэмпл уходит
        // в историю в конце build вместе с отчётом рендер-потока).
        let t_ui_start = std::time::Instant::now();
        // FPS: экспоненциальное среднее, при первом кадре — сразу значение.
        let fps = if frame_dt > 1e-5 { 1.0 / frame_dt } else { 0.0 };
        let session = &mut self.session;
        session.fps_ema = if session.fps_ema <= 0.0 {
            fps
        } else {
            session.fps_ema + (fps - session.fps_ema) * 0.05
        };

        let mut raw = self.state.take_egui_input(window);
        // Свежие флаги окна для egui (максимизация/фокус/полноэкран/rect):
        // без этого грипсы кэпшена не прячутся в максимизированном окне, а
        // тогл максимизации слепнет. take_egui_input сохраняет поля
        // ViewportInfo между кадрами, так что порядок вызова свободен.
        egui_winit::update_viewport_info(
            raw.viewports.entry(ViewportId::ROOT).or_default(),
            &self.ctx,
            window,
            false,
        );
        // Хранилище превью для замыкания (self.ctx занят run_ui).
        let previews = std::sync::Arc::clone(&self.previews);
        // Отчёт кадра (RG): панель «Конвейер» читает клон ячейки.
        let report = self.report_slot.lock().ok().and_then(|slot| slot.clone());
        // Миниатюры ресурсов (RG-d): общий стор с рендер-потоком.
        let rt_preview = std::sync::Arc::clone(&self.rt_preview);
        // Кастомный кэпшен рамлесс-окна для замыкания (self.ctx занят run_ui).
        let custom_chrome = self.custom_chrome;
        // Панель без текстового ввода, ПОКА нет фокуса: клавиатура egui
        // нужна только живому TextEdit (поиск браузера, путь сцены) — иначе
        // Tab двигал бы фокус по кнопкам, а Space/Enter нажимали бы их.
        // Флаг прошлого кадра: клик в поле ставит фокус этим же кадром,
        // клавиши начинают проходить со следующего (лаг незаметен).
        if !self.wants_keyboard_prev && !save_prompt::pending(session) {
            raw.events.retain(|e| !matches!(e, egui::Event::Key { .. }));
        }

        // Цель гизмо: объект, пустышка, свет, свободный эмиттер,
        // свободные частицы, декаль или камера (этапы 21-26).
        // В Play гизмо скрыто — редактирование сцены приостановлено.
        // В режиме кисти (П5b) и расселения (Э1) гизмо скрывается — ЛКМ
        // красит/сажает, не драгает.
        let gizmo_node = if world.playing
            || session.tool == Tool::Brush
            || session.tool == Tool::Scatter
            || session.sequence_editor.preview
        {
            None
        } else if let Some(i) = session.selected.filter(|i| *i < world.instances.len()) {
            Some(GizmoNode::Object(i))
        } else if let Some(i) = session.selected_group.filter(|i| *i < world.groups.len()) {
            Some(GizmoNode::Group(i))
        } else if let Some(i) = session.selected_light.filter(|i| *i < world.lights.len()) {
            Some(GizmoNode::Light(i))
        } else if let Some(i) = session
            .selected_emitter
            .filter(|i| *i < world.emitters.len())
        {
            // 39: полный родитель — гизмо у эмиттера всегда (правится
            // локальная поза, set_world_transform_batch переводит в local).
            Some(GizmoNode::Emitter(i))
        } else if let Some(i) = session
            .selected_particles
            .filter(|i| *i < world.particles.len())
        {
            Some(GizmoNode::Particles(i))
        } else if let Some(i) = session.selected_decal.filter(|i| *i < world.decals.len()) {
            Some(GizmoNode::Decal(i))
        } else if let Some(i) = session
            .selected_post_volume
            .filter(|i| *i < world.post_volumes.len())
        {
            Some(GizmoNode::PostVolume(i))
        } else if let Some(i) = session
            .selected_fog_volume
            .filter(|i| *i < world.fog_volume_nodes.len())
        {
            Some(GizmoNode::FogVolume(i))
        } else if let Some(i) = session
            .selected_reflection_probe
            .filter(|i| *i < world.reflection_probe_nodes.len())
        {
            Some(GizmoNode::ReflectionProbe(i))
        } else {
            session
                .selected_camera
                .filter(|i| *i < world.cameras.len())
                .map(GizmoNode::Camera)
        };
        // Физический размер вьюпорта — точка спавна новых объектов (луч из
        // центра экрана в землю). egui работает в points, мир — в пикселях.
        let win_px = {
            let s = window.inner_size();
            (s.width as f32, s.height as f32)
        };

        // Файлы из проводника ОС (DB2): импорт каждый кадр, панель браузера
        // может быть закрыта — очередь копится с window_event.
        crate::content_browser::drain_os_drops(world, session);

        let (full, mut layout_stats) = crate::profiler_panel::ui_layout::run_profiled(&self.ctx, raw, |ctx| {
            let restore_input = save_prompt::mask_background(ctx, session);
            let object_id = session
                .selected
                .and_then(|i| world.instances.get(i))
                .map(|o| o.id);
            let decal_id = session
                .selected_decal
                .and_then(|i| world.decals.get(i))
                .map(|d| d.id);
            let particles_id = session
                .selected_particles
                .and_then(|i| world.particles.get(i))
                .map(|p| p.id);
            let post_id = session
                .selected_post_volume
                .and_then(|i| world.post_volumes.get(i))
                .map(|p| p.id);
            let target = egui::Id::new((
                &session.scene_path,
                session.visible,
                object_id,
                decal_id,
                post_id,
                particles_id,
                session.selected_surface,
                &session.extra_selected,
            ))
            .with((
                &session.shader_editing,
                &session.shader_panel.loaded,
                session.shader_panel.open_subgraph,
                &session.shader_panel.selected,
                &session.ui_editing,
                &session.ui_panel.selected,
            ));
            crate::texture_picker::bind_scope(ctx, target);
            // Гейт мыши (30b): список поверхностей текущего кадра. Читатель
            // on_window_event видит rect'ы прошлого кадра — стандартный
            // для egui лаг в один кадр.
            session.ui_rects.clear();
            crate::content_browser::begin_asset_drag_frame(ctx, &mut session.browser);
            // Файлы висят над окном — рамка-подсказка (DB2).
            if session.browser.os_hover {
                crate::content_browser::os_drop_overlay(ctx, &session.browser);
            }
            if !session.visible {
                // UI редактора не рисуется — игровой UI раскладывается на
                // весь таргет (дырки нет). Страж закрытия `.gui` обязан
                // остаться доступным даже после F1, иначе Quit зависнет.
                session.ui_hole_px = None;
                restore_input(ctx);
                save_prompt::draw(ctx, world, session, &previews);
                return;
            }
            // ── Сценические оверлеи вьюпорта (этапы 26/35/36/37/40/25b/П5б):
            // отрисовка ПЕРВЫМИ шейпами корневого слоя egui — до ленты и
            // док-блока («Иерархия», «Параметры», браузер). Панели (тот же
            // слой, но позже) накрывают их, окна (Middle) накрывают панели.
            // Отдельная Area не годится: её слой всегда над корневым, а
            // Area до панелей ещё и молча ломает следующую панель.
            // Значки сущностей (26): при захвате камеры гасится только
            // хит-тест, значки следуют за камерой; в Play скрыты — хиты
            // чистятся, чтобы клик не попал по устаревшим прямоугольникам.
            if session.show_icons && !world.playing {
                crate::icons::icons_ui(ctx, world, session, !camera_grabbed);
            } else {
                session.icon_hits.clear();
            }
            // Фрустумы камер (35d), гизмо света/солнца (36d), якоря джойнтов
            // (52e), кольца дистанций эмиттеров (37c) — тот же корневой слой.
            crate::icons::camera_frustums_ui(ctx, world, session);
            crate::icons::light_gizmos_ui(ctx, world, session);
            crate::icons::joint_gizmos_ui(ctx, world, session);
            crate::icons::emitter_gizmos_ui(ctx, world, session);
            crate::icons::probe_gizmos_ui(ctx, world, session);
            // Скелет выделенного скин-объекта (54a): кости/суставы, тогл —
            // лента «Вид» → «Оверлеи» («кости»).
            crate::icons::skeleton_gizmos_ui(ctx, world, session);
            // Формы коллайдеров всех объектов с физикой: тот же корневой
            // слой; выделенный не рисуем — его с ручками размера ведёт
            // collider_overlay_ui ниже.
            colliders_overlay_ui(ctx, world, session);
            deformable_overlay_ui(ctx, world, session);
            deformable_authoring_overlay_ui(ctx, world, session);
            crate::editor::deformable_pin_paint::viewport_ui(ctx, world, session);
            crate::editor::deformable_size_gizmo::overlay(ctx, world, session);
            // Навмеш — в Edit; живые пути/цели/диагностика ИИ — также в Play.
            crate::editor::navmesh_overlay::navmesh_overlay_ui(ctx, world, session);
            crate::editor::spline_overlay::spline_overlay_ui(ctx, world, session);
            crate::editor::ai_debug_overlay::ai_debug_overlay_ui(ctx, world, session);
            crate::editor::behavior_debug_overlay::behavior_debug_overlay_ui(ctx, world);
            crate::editor::alife_nameplates::show(ctx, world);
            crate::editor::vehicle_debug_overlay::vehicle_debug_overlay_ui(
                ctx,
                world,
                session.selected,
            );
            // Объём световых проб (APV): каркас бокса сетки + точки проб;
            // вызов здесь — не повторять гэп оверлея навмеша (модуль есть,
            // тогл есть, а вызова в кадре не было).
            crate::editor::probe_overlay::probe_overlay_ui(ctx, world, session);
            // Мини-график frame-time в углу вьюпорта («Стата», этап 4
            // плана «Профайлер»): тогл — лента, таб «Вид» → «стата».
            if session.profiler_panel.overlay {
                crate::profiler_panel::overlay_ui(ctx, session);
            }
            // Кольца гизмо переноса (40) — тот же слой, до панелей.
            if let Some(node) = gizmo_node.filter(|_| {
                !camera_grabbed && !crate::editor::deformable_pin_paint::active(ctx, world, session)
            }) {
                gizmo_overlay_ui(ctx, world, node, session);
            }
            // Проволочный коллайдер + ручки размера (визуальное
            // редактирование физики) — у объекта-якоря с физикой, тем же
            // корневым слоем и теми же гейтами, что гизмо переноса.
            if matches!(gizmo_node, Some(GizmoNode::Object(_)) if !camera_grabbed) {
                collider_overlay_ui(ctx, world, session);
            }
            // Рамка box-select (25b): полупрозрачная заливка с контуром;
            // углы приходят в физических пикселях — egui рисует в points,
            // делим на pixels_per_point. Сквозная: не глотает release жеста
            // (этап 30а).
            if let Some(((x0, y0), (x1, y1))) = session.box_select {
                if let Some(screen) = ctx.input(|i| i.raw.screen_rect) {
                    let ppp = ctx.pixels_per_point();
                    let mut p = ctx.layer_painter(egui::LayerId::background());
                    p.set_clip_rect(screen);
                    let rect = box_select_rect(((x0, y0), (x1, y1)), ppp);
                    p.rect_filled(rect, 0.0, crate::theme::ACCENT_FILL);
                    p.rect_stroke(
                        rect,
                        0.0,
                        egui::Stroke::new(1.5, crate::theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
            }
            // Прицел кисти (П5b): сквозное кольцо в точке попадания луча
            // (крест в пустоте). Рисуется только в режиме кисти.
            if session.tool == Tool::Brush && !world.playing {
                crate::editor::brush::cursor_ui(
                    ctx,
                    world,
                    session,
                    (win_px.0.max(1.0) as u32, win_px.1.max(1.0) as u32),
                );
            }
            // Прицел расселения (Э1): кольцо мирового радиуса даба.
            if session.tool == Tool::Scatter && !world.playing {
                crate::editor::grass_brush::cursor_ui(
                    ctx,
                    world,
                    session,
                    (win_px.0.max(1.0) as u32, win_px.1.max(1.0) as u32),
                );
            }
            // Ribbon-лента (редизайн панели): табы смысловых разделов +
            // команды. Первой среди панелей — резервирует верхнюю полосу
            // до доков. Старый тулбар (этап 28) удалён на этапе 5 —
            // его «＋ Создать», debug-ComboBox и ▶ Играть живут на ленте.
            if let Some(rect) = crate::ribbon::ribbon_ui(ctx, world, session, custom_chrome) {
                session.ui_rects.push(rect);
            }
            // (Параметр замыкания `ctx` в egui 0.36 — корневой &mut Ui.)
            session.browser.win_px = win_px;
            // ── Док-блок (этап 29): ТОЛЬКО прикреплённые панели, строго
            // подряд, БЕЗ Areas между ними — Area (в том числе плавающее
            // окно, это Area внутри) между панелями молча ломает следующую
            // панель (egui 0.36). Плавающие ветки — после всех Areas ниже.
            // Рельсы-вкладки по краям (SP-стиль, rails.rs): левая — ПЕРВОЙ,
            // левые доки начинаются правее; правая — до правых доков.
            let rail_left = crate::rails::left_rail_ui(ctx, session);
            let browser_rect =
                crate::content_browser::browser_docked_ui(ctx, world, session, &previews);
            let details_rect = crate::details::docked_ui(ctx, world, session);
            let rail_right = crate::rails::right_rail_ui(ctx, session);
            let outliner_rect = crate::outliner::docked_ui(ctx, world, session);
            let main_rect = main_docked_ui(ctx, world, session);
            let history_rect = history_docked_ui(ctx, world, session);
            let anim_rect = anim_docked_ui(ctx, world, session);
            let console_rect = crate::console::console_docked_ui(ctx, session);
            let project_rect = crate::editor::project_window::docked_ui(ctx, world, session);
            let shader_rect = crate::shader_graph_panel::docked_ui(ctx, world, session, &previews);
            let behavior_rect = crate::behavior_panel::docked_ui(ctx, world, session, &*input);
            let ui_editor_rect = crate::ui_panel::docked_ui(ctx, world, session);
            let profiler_rect = profiler_docked_ui(ctx, session);
            let audio_mixer_rect = crate::audio_mixer::docked_ui(ctx, world, session);
            let curve_rect = crate::curve_editor::docked_ui(ctx, world, session);
            let input_rect = crate::input_window::docked_ui(ctx, world, session, input);
            let navmesh_rect = crate::navmesh_window::docked_ui(ctx, world, session);
            let nla_rect = crate::nla_editor::docked_ui(ctx, world, session);
            let machine_rect = crate::machine_editor::docked_ui(ctx, world, session);
            let sequence_rect = crate::sequence_editor::docked_ui(ctx, world, session);
            let scatter_rect =
                crate::editor::scatter_window::docked_ui(ctx, world, session, &previews);
            // Все док-площади и рельсы — в гейт мыши (30b): клики по ним не
            // должны доставаться камере.
            for rect in [
                rail_left,
                browser_rect,
                details_rect,
                rail_right,
                outliner_rect,
                main_rect,
                history_rect,
                anim_rect,
                console_rect,
                project_rect,
                shader_rect,
                behavior_rect,
                ui_editor_rect,
                profiler_rect,
                audio_mixer_rect,
                curve_rect,
                input_rect,
                navmesh_rect,
                nla_rect,
                machine_rect,
                sequence_rect,
                scatter_rect,
            ]
            .into_iter()
            .flatten()
            {
                session.ui_rects.push(rect);
            }
            // Рект свободного места после всех док-панелей ([x, y, w, h]
            // физических px, y вниз) — раскладка игрового UI в Play: сцена
            // блитится в полный свопчейн, панели поверх; центр UI обязан
            // совпадать с центром видимой области, а не окна (регресс
            // «кнопки меню не по центру вьюпорта»). Лаг в кадр —
            // стандартный для egui: панели не двигаются каждый кадр.
            let hole = ctx.available_rect_before_wrap();
            let ppp = ctx.pixels_per_point();
            session.ui_hole_px = Some([
                hole.min.x * ppp,
                hole.min.y * ppp,
                hole.width() * ppp,
                hole.height() * ppp,
            ]);
            // Пины открепления поверх углов прикреплённых панелей (этап 29).
            // Браузер без углового пина — его пин встроен в строку тулбара.
            undock_pin_ui(
                ctx,
                "pin_details",
                details_rect,
                28.0,
                WIN_DETAILS,
                &mut session.details.docked,
            );
            undock_pin_ui(
                ctx,
                "pin_outliner",
                outliner_rect,
                40.0,
                WIN_OUTLINER,
                &mut session.outliner.docked,
            );
            undock_pin_ui(
                ctx,
                "pin_main_dock",
                main_rect,
                24.0,
                WIN_MAIN,
                &mut session.main_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_history_dock",
                history_rect,
                24.0,
                WIN_HISTORY,
                &mut session.history_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_anim_dock",
                anim_rect,
                24.0,
                WIN_ANIM,
                &mut session.anim_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_console_dock",
                console_rect,
                24.0,
                WIN_CONSOLE,
                &mut session.console_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_project_dock",
                project_rect,
                24.0,
                WIN_PROJECT,
                &mut session.project_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_shader_dock",
                shader_rect,
                24.0,
                WIN_SHADER_GRAPH,
                &mut session.shader_editor_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_behavior_dock",
                behavior_rect,
                24.0,
                WIN_BEHAVIOR,
                &mut session.behavior_editor_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_ui_editor_dock",
                ui_editor_rect,
                24.0,
                crate::editor::WIN_UI,
                &mut session.ui_editor_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_profiler_dock",
                profiler_rect,
                24.0,
                WIN_PROFILER,
                &mut session.profiler_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_audio_mixer_dock",
                audio_mixer_rect,
                24.0,
                WIN_AUDIO_MIXER,
                &mut session.audio_mixer_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_curve_dock",
                curve_rect,
                24.0,
                WIN_CURVE,
                &mut session.curve_docked,
            );
            undock_pin_ui(
                ctx,
                "pin_input_dock",
                input_rect,
                24.0,
                WIN_INPUT,
                &mut session.input_window_docked,
            );
            // Тогглы окон редактора — вкладками правой рельсы (в док-блоке
            // выше, rails.rs): прежняя Area у правого края наезжала на рельсу.
            // Окно ошибки/сводки предупреждений последней загрузки сцены —
            // поверх всего, закрывается ОК/крестиком.
            load_report_ui(ctx, session);
            // Отчёт проверки/ошибки рукописного .wgsl (SG16) — тем же
            // паттерном поверх всего.
            shader_report_ui(ctx, session);
            // Интерактив гизмо — ловушка драга (Area 32×32 у курсора):
            // вызов строго ПОСЛЕ док-блока — Area до панелей молча ломает
            // следующую панель (egui 0.36). Кольца рисуются до ленты —
            // см. начало run_ui (gizmo_overlay_ui).
            if let Some(node) = gizmo_node.filter(|_| {
                !camera_grabbed && !crate::editor::deformable_pin_paint::active(ctx, world, session)
            }) {
                gizmo_interact_ui(ctx, world, node, session);
            }
            // Интерактив ручек коллайдера — той же ловушкой, после гизмо
            // переноса: её Area позже и ближе к курсору, при совпадении
            // ховера ручка коллайдера побеждает (специфичнее оси переноса).
            if matches!(gizmo_node, Some(GizmoNode::Object(_)) if !camera_grabbed) {
                collider_interact_ui(ctx, world, session);
            }
            if !camera_grabbed {
                deformable_authoring_interact_ui(ctx, world, session);
                crate::editor::deformable_size_gizmo::interact(ctx, world, session);
            }
            if !camera_grabbed {
                crate::editor::spline_overlay::spline_interact_ui(ctx, world, session);
            }
            // ── Плавающие окна (этап 29): открытые и НЕ прикреплённые.
            // Рисуются после всех Areas: окно egui — это Area, в док-блоке
            // ему места нет. Крестик и пин пишут флаги через локальные
            // копии (&mut в .open() конфликтовал бы с заимствованием session).
            crate::details::float_ui(ctx, world, session);
            crate::outliner::float_ui(ctx, world, session);
            crate::content_browser::browser_float_ui(ctx, world, session, &previews, browser_rect);
            main_float_ui(ctx, world, session);
            history_float_ui(ctx, world, session);
            anim_float_ui(ctx, world, session);
            crate::console::console_float_ui(ctx, session);
            crate::editor::project_window::float_ui(ctx, world, session);
            // Шейдер-графы (SG6) и визуальные скрипты (23b): ветка дока
            // нарисована в док-блоке, здесь — только плавающий режим;
            // пре/пост-логика сохранения общая.
            crate::shader_graph_panel::show(ctx, world, session, &previews);
            crate::behavior_panel::show(ctx, world, session, &*input);
            // Дизайнер игрового UI (Этап 2, docs/ui.md): пара док/окно.
            crate::ui_panel::show(ctx, world, session);
            // Конвейер (RG-b/c): DAG пассов и ресурсов кадра.
            crate::render_graph_panel::show(ctx, world, session, report.as_ref(), &rt_preview);
            // Профайлер: история кадров, графики CPU/GPU-таймингов.
            profiler_float_ui(ctx, session);
            // Микшер: шины/группы источников звука (шины — в project.gproj).
            crate::audio_mixer::float_ui(ctx, world, session);
            // Редактор кривой/градиента .gecv (черновик сессии, сейв в файл).
            crate::curve_editor::float_ui(ctx, world, session);
            // Карта ввода .geim: ребиндинг (per-user) и правка ассета.
            crate::input_window::float_ui(ctx, world, session, input);
            // Навмеш .genav: параметры агента, запекание, статистика.
            crate::navmesh_window::float_ui(ctx, world, session);
            // NLA-композиция .genla: дорожки/стрипы, монтаж поверх клипов.
            crate::nla_editor::float_ui(ctx, world, session);
            // Анимационная машина .geam: записи с кривыми смешивания.
            crate::machine_editor::float_ui(ctx, world, session);
            // Последовательность .geseq: таймлайн сцены (док/окно).
            crate::sequence_editor::float_ui(ctx, world, session);
            // Панель закрыта — превью-снимок снять (иначе мир остался бы
            // в кадре таймлайна без единой точки возврата).
            if !session.sequence_open && session.sequence_editor.preview {
                crate::sequence_editor::stop_preview(world, session);
            }
            // Окно «Кисть» (П5b): настройки краски плавающего окна кисти.
            // world — подписи пресетов R/G/B/A из каталога поверхностей.
            crate::editor::brush::panel_ui(ctx, world, session);
            // Окно «Расселение» (Э1+Э7): настройки кисти и слоёв scatter-хоста
            // (пара док/плавающее; док-ветка — в док-блоке выше).
            crate::editor::scatter_window::float_ui(ctx, world, session, &previews);
            // Окно «Настройки» (предпочтения редактора): плавающий диалог
            // из ленты «Файл» — рядом с прочими окнами, до грипсов кэпшена.
            crate::editor::settings_window::settings_window_ui(ctx, world, session);
            crate::editor::dithering_window::show(ctx, world, session);
            crate::blue_noise::ui::show(ctx, world, session);
            crate::editor::simulation_lod_panel::show(ctx, world, session);
            crate::editor::simulation_global_graph::show(ctx, world);
            // Грипсы ресайза рамлесс-окна (caption.rs): после всех панелей
            // и плавающих окон (Area между панелями ломает следующую панель
            // — egui-layout-guard, ловушка 4), до попапов.
            if custom_chrome {
                crate::caption::resize_grips_ui(ctx);
            }
            // Попапы ленты (редизайн, этап 2): история undo и выпадашки
            // «Свет▾/Звук▾/Префаб▾/Недавние▾» — Area поверх всех панелей;
            // клики по ним гейтит растянутый rect ленты.
            crate::ribbon::ribbon_popup_ui(ctx, world, session);
            // Контекст-меню вьюпорта (этап 30d): поверх всего, запрос от
            // App (ПКМ-клик без движения).
            context_menu_ui(ctx, world, session);
            // (Плавающий инспектор (этап 3) заменён док-панелью
            // «Параметры» слева — см. details.rs.)
            // Asset DnD: preview видит цели текущего кадра; потребители
            // Inspector/SG/Particles уже забрали свой payload до финализатора.
            crate::content_browser::asset_drag_overlay(ctx, world, session);
            if ctx.input(|input| input.pointer.primary_released()) {
                let pos = ctx.input(|input| input.pointer.interact_pos());
                crate::content_browser::drop_payload(ctx, world, session, pos);
            }
            for error in crate::sg_texture_picker::flush(ctx, world) {
                crate::toast::Toast::push(&mut session.toasts, crate::toast::Kind::Error, error);
            }
            // Тосты (toast.rs): самый конец кадра — поверх всего.
            crate::toast::draw_toasts(ctx, &mut session.toasts);
            restore_input(ctx);
            save_prompt::draw(ctx, world, session, &previews);
        });

        crate::content_browser::flush_reveal(&self.ctx, session, &world.assets);

        // Трасса ввода (этап 30): список видимых Area прошлого кадра —
        // видно перехватчиков, которых нет на картинке.
        crate::input_trace::dump_areas(&self.ctx);
        // Viewport-команды кадра (капшен окна: StartDrag/BeginResize/
        // Minimized/Maximized/Close). egui 0.36 вынесла их из
        // PlatformOutput в вывод вьюпортов — handle_platform_output их
        // НЕ исполняет; интеграция обязана прогнать process_viewport_
        // commands. Событие Close пишется в persistent ViewportInfo
        // стейта — следующий take_egui_input донесёт его до egui, а
        // main.rs закроет окно по флагу close_requested.
        let mut actions = Vec::new();
        if let Some(output) = full.viewport_output.get(&ViewportId::ROOT) {
            let commands = output.commands.clone();
            egui_winit::process_viewport_commands(
                &self.ctx,
                self.state
                    .egui_input_mut()
                    .viewports
                    .entry(ViewportId::ROOT)
                    .or_default(),
                commands,
                window,
                &mut actions,
            );
        }
        self.state
            .handle_platform_output(window, full.platform_output);
        self.wants_keyboard_prev = self.ctx.egui_wants_keyboard_input();
        let tess_start = std::time::Instant::now();
        let primitives =
            super::tessellation::tessellate(&self.ctx, full.shapes, full.pixels_per_point);
        layout_stats.tessellation_ms = tess_start.elapsed().as_secs_f32() * 1e3;
        layout_stats.geometry_work = super::tessellation::last_geometry_work();
        // Профайлер: сэмпл кадра — отчёт рендер-потока (если уже опубликован;
        // иначе кадр пропускается — следующий придёт через ~16 мс) + dt цикла
        // + замер build() этого кадра. Окно панели закрыто — захват идёт
        // (стоит одна копированная запись в кольцо).
        let ui_ms = t_ui_start.elapsed().as_secs_f32() * 1e3;
        let layout_stats = session.profiler_panel.layout_history.observe(layout_stats);
        if let Some(report) = report {
            session.profiler_panel.push_observed_frame(
                report,
                frame_dt * 1e3,
                dt * 1e3,
                ui_ms,
                Some(layout_stats),
            );
        }
        UiFrame {
            pixels_per_point: full.pixels_per_point,
            textures_delta: full.textures_delta,
            primitives,
        }
    }
}

/// Точка над интерактивной Area прошлого кадра (плавающие окна, попап-меню).
/// Сквозные слои редактора (гизмо, значки, box-select) и тултипы egui
/// interactable=false — не гейтят: колесо над вьюпортом доходит до камеры.
pub(crate) fn pointer_over_egui_area(ctx: &Context, pos: egui::Pos2) -> bool {
    pointer_over_egui_area_ex(ctx, pos, None)
}

/// То же, но одна Area не считается «чужим окном» (skip): хит-тест гизмо
/// исключает собственную ловушку editor_gizmo_drag — она живёт ровно пока
/// hovered, и без исключения гасила бы ховер сама (мерцание).
/// Считаются только слои, ВИДИМЫЕ в прошлом кадре: egui держит AreaState
/// закрытых окон (память позиции) вечно — без проверки видимости закрытое
/// окно навсегда глотало бы гизмо-ховер и колесо в своём старом прямоуг.
pub(crate) fn pointer_over_egui_area_ex(
    ctx: &Context,
    pos: egui::Pos2,
    skip: Option<egui::Id>,
) -> bool {
    pointer_over_egui_area_filtered(ctx, pos, skip.as_slice())
}

/// Интерактивные ловушки Scene View — не окна: они обслуживают ЛКМ,
/// но не должны блокировать ПКМ-орбиту, колесо камеры и asset DnD.
fn viewport_overlay_area_ids() -> [egui::Id; 4] {
    [
        egui::Id::new("editor_gizmo_drag"),
        egui::Id::new("editor_collider_drag"),
        egui::Id::new("editor_spline_drag"),
        egui::Id::new("editor_spline_curve_pick"),
    ]
}

fn pointer_over_blocking_egui_area(ctx: &Context, pos: egui::Pos2) -> bool {
    let skip = viewport_overlay_area_ids();
    pointer_over_egui_area_filtered(ctx, pos, &skip)
}

/// DnD должен видеть настоящие окна/меню, но игнорировать viewport traps.
pub(crate) fn pointer_over_egui_area_for_dnd(ctx: &Context, pos: egui::Pos2) -> bool {
    pointer_over_blocking_egui_area(ctx, pos)
}

fn pointer_over_egui_area_filtered(ctx: &Context, pos: egui::Pos2, skip: &[egui::Id]) -> bool {
    let ids: Vec<egui::LayerId> = ctx.memory(|m| {
        m.layer_ids()
            .filter(|l| {
                !skip.contains(&l.id)
                    && l.order != egui::Order::Background
                    && m.areas().visible_last_frame(l)
            })
            .collect()
    });
    ids.into_iter().any(|l| {
        egui::AreaState::load(ctx, l.id).is_some_and(|s| s.interactable && s.rect().contains(pos))
    })
}

fn box_select_rect(corners: ((f32, f32), (f32, f32)), pixels_per_point: f32) -> egui::Rect {
    let (a, b) = corners;
    egui::Rect::from_two_pos(
        egui::pos2(a.0 / pixels_per_point, a.1 / pixels_per_point),
        egui::pos2(b.0 / pixels_per_point, b.1 / pixels_per_point),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Рамка не зависит от направления жеста: обе координаты нормализуются
    /// только по своим осям, физические пиксели переводятся в points.
    #[test]
    fn box_select_rect_normalizes_both_axes() {
        for (a, b) in [
            ((300.0, 700.0), (100.0, 200.0)),
            ((100.0, 200.0), (300.0, 700.0)),
            ((300.0, 200.0), (100.0, 700.0)),
            ((100.0, 700.0), (300.0, 200.0)),
        ] {
            assert_eq!(
                box_select_rect((a, b), 2.0),
                egui::Rect::from_min_max(egui::pos2(50.0, 100.0), egui::pos2(150.0, 350.0))
            );
        }
    }

    /// Гейт колеса (регресс): курсор над плавающим окном (интерактивная
    /// Area) — «над egui»; вне окна и над сквозным слоем (interactable=false)
    /// — «над вьюпортом», колесо камере.
    #[test]
    fn wheel_gate_floating_window_area() {
        let ctx = Context::default();
        let frame = |raw: egui::RawInput| {
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::Area::new(egui::Id::new("float_window"))
                    .current_pos(egui::pos2(100.0, 100.0))
                    .show(ctx, |ui| {
                        ui.set_min_size(egui::vec2(200.0, 150.0));
                        ui.button("x");
                    });
                // Сквозной слой (гизмо/box-select): клипает клики? нет —
                // interactable=false пропускает ввод мимо.
                egui::Area::new(egui::Id::new("passthrough"))
                    .current_pos(egui::pos2(500.0, 100.0))
                    .interactable(false)
                    .show(ctx, |ui| {
                        ui.set_min_size(egui::vec2(100.0, 100.0));
                    });
            });
            full.textures_delta.clear();
        };
        let input_at = |x: f32, y: f32| {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(egui::pos2(x, y)));
            raw
        };
        // Прогрев: в первом кадре Area ещё в sizing pass и interactable=false
        // (egui так гасит попапы на миг появления) — в редакторе кадры идут
        // постоянно, гейт читает устоявшееся состояние прошлого кадра.
        frame(egui::RawInput::default());
        frame(input_at(150.0, 120.0));
        assert!(
            pointer_over_egui_area(&ctx, egui::pos2(150.0, 120.0)),
            "курсор над плавающим окном — гейт обязан сработать"
        );
        frame(input_at(550.0, 120.0));
        assert!(
            !pointer_over_egui_area(&ctx, egui::pos2(550.0, 120.0)),
            "сквозной слой (interactable=false) не гейтит колесо"
        );
        frame(input_at(40.0, 40.0));
        assert!(
            !pointer_over_egui_area(&ctx, egui::pos2(40.0, 40.0)),
            "вне окон — колесо камере"
        );
    }

    /// Хит-тест гизмо честный по окнам (2026-10-24): интерактивное окно под
    /// курсором — «чужое» (свежий ховер гизмо над окном не ловится), а
    /// собственная ловушка editor_gizmo_drag с skip-идом — нет (иначе она,
    /// живя ровно пока hovered, гасила бы ховер сама — мерцание).
    #[test]
    fn gizmo_hover_gate_skips_own_trap() {
        let ctx = Context::default();
        let frame = |raw: egui::RawInput| {
            let mut full = ctx.run_ui(raw, |ctx| {
                // Чужое окно в стороне (300..500 × 300..450).
                egui::Area::new(egui::Id::new("float_window"))
                    .current_pos(egui::pos2(300.0, 300.0))
                    .show(ctx, |ui| {
                        ui.set_min_size(egui::vec2(200.0, 150.0));
                        ui.button("x");
                    });
                // Ловушка драга гизмо 32×32 у курсора (120,120), вне окна.
                egui::Area::new(egui::Id::new("editor_gizmo_drag"))
                    .order(egui::Order::Middle)
                    .current_pos(egui::pos2(104.0, 104.0))
                    .show(ctx, |ui| {
                        ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::drag());
                    });
            });
            full.textures_delta.clear();
        };
        let input_at = |x: f32, y: f32| {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(egui::pos2(x, y)));
            raw
        };
        // Прогрев: в первом кадре Area ещё в sizing pass и interactable=false.
        frame(egui::RawInput::default());
        frame(input_at(120.0, 120.0));
        let trap = Some(egui::Id::new("editor_gizmo_drag"));
        assert!(
            pointer_over_egui_area(&ctx, egui::pos2(120.0, 120.0)),
            "ловушка — интерактивная Area: без skip она чужая"
        );
        assert!(
            !pointer_over_egui_area_ex(&ctx, egui::pos2(120.0, 120.0), trap),
            "своя ловушка не должна гасить ховер гизмо"
        );
        assert!(
            !pointer_over_egui_area_for_dnd(&ctx, egui::pos2(120.0, 120.0)),
            "asset-drop во viewport не блокируется ловушкой гизмо"
        );
        frame(input_at(350.0, 350.0));
        assert!(
            pointer_over_egui_area_ex(&ctx, egui::pos2(350.0, 350.0), trap),
            "чужое окно под курсором гасит свежий ховер гизмо"
        );
        assert!(
            pointer_over_egui_area_for_dnd(&ctx, egui::pos2(350.0, 350.0)),
            "настоящее плавающее окно по-прежнему блокирует asset-drop"
        );
    }

    #[test]
    fn viewport_overlay_traps_do_not_gate_camera_or_dnd() {
        let ctx = Context::default();
        let ids = viewport_overlay_area_ids();
        let frame = |raw: egui::RawInput| {
            let mut full = ctx.run_ui(raw, |ctx| {
                for (i, id) in ids.iter().copied().enumerate() {
                    let x = 100.0 + i as f32 * 60.0;
                    egui::Area::new(id)
                        .order(egui::Order::Middle)
                        .current_pos(egui::pos2(x, 100.0))
                        .show(ctx, |ui| {
                            ui.allocate_exact_size(
                                egui::vec2(32.0, 32.0),
                                egui::Sense::click_and_drag(),
                            );
                        });
                }
                egui::Area::new(egui::Id::new("real_float_window"))
                    .current_pos(egui::pos2(400.0, 100.0))
                    .show(ctx, |ui| {
                        ui.set_min_size(egui::vec2(120.0, 80.0));
                        ui.button("x");
                    });
            });
            full.textures_delta.clear();
        };
        let input_at = |x: f32, y: f32| {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(egui::pos2(x, y)));
            raw
        };

        frame(egui::RawInput::default());
        frame(input_at(116.0, 116.0));
        for i in 0..ids.len() {
            let p = egui::pos2(116.0 + i as f32 * 60.0, 116.0);
            assert!(
                !pointer_over_blocking_egui_area(&ctx, p),
                "viewport trap {i} не должен блокировать камеру"
            );
            assert!(
                !pointer_over_egui_area_for_dnd(&ctx, p),
                "viewport trap {i} не должен блокировать DnD"
            );
        }
        let window_point = egui::pos2(420.0, 120.0);
        assert!(pointer_over_blocking_egui_area(&ctx, window_point));
        assert!(pointer_over_egui_area_for_dnd(&ctx, window_point));
    }

    /// Регресс 2026-10-25 («гизмо не работает» в части экрана): egui держит
    /// AreaState закрытого окна вечно (память позиции), и без проверки
    /// видимости закрытое окно навсегда глотало бы гизмо-ховер и колесо в
    /// своём старом прямоугольнике. Гейт считают только видимые слои.
    #[test]
    fn closed_window_stops_gating() {
        let ctx = Context::default();
        let with_window = |raw: egui::RawInput| {
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::Area::new(egui::Id::new("float_window"))
                    .current_pos(egui::pos2(100.0, 100.0))
                    .show(ctx, |ui| {
                        ui.set_min_size(egui::vec2(200.0, 150.0));
                        ui.button("x");
                    });
            });
            full.textures_delta.clear();
        };
        let empty = |raw: egui::RawInput| {
            let mut full = ctx.run_ui(raw, |ctx| {});
            full.textures_delta.clear();
        };
        let input_at = |x: f32, y: f32| {
            let mut raw = egui::RawInput::default();
            raw.events.push(egui::Event::PointerMoved(egui::pos2(x, y)));
            raw
        };
        // Прогрев + окно открыто: точка внутри окна гейтится.
        with_window(egui::RawInput::default());
        with_window(input_at(150.0, 120.0));
        assert!(pointer_over_egui_area(&ctx, egui::pos2(150.0, 120.0)));
        // Окно закрыли: через кадр его прямоугольник не гейтит ничего.
        empty(input_at(150.0, 120.0));
        assert!(
            !pointer_over_egui_area(&ctx, egui::pos2(150.0, 120.0)),
            "закрытое окно продолжает глотать ввод в своём старом прямоугольнике"
        );
    }
}

// ─── Окна редактора: док и плавающий режим (этап 29) ────────────────────
//
// Каждое окно — пара диспетчеров над общим телом: `*_docked_ui` вызывается
// из док-блока build() (строго до любых Areas), `*_float_ui` — из плавающей
// секции (окно egui — Area). Пин в заголовке плавающего окна прикрепляет
// его к стороне экрана, пин в углу прикреплённой панели возвращает плавание.
