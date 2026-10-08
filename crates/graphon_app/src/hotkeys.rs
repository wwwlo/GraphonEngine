//! Хоткеи App: Play-ввод, Ctrl-команды редактора и viewport-клавиши —
//! вынесены из window_event (этап R3, без изменения логики; тайминги
//! wants_keyboard_prev/ui_rects не тронуты).
//!
//! Методы на App из дочернего модуля: приватные поля корня видны
//! потомкам, отдельный impl-блок — легальный Rust.

use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

use crate::{App, Grab, SHIFT_UNITS};

impl App {
    /// Игровой ввод Play (этап 21): WASD и действия по PhysicalKey
    /// (раскладка не важна), из хоткеев живут только Esc/F1/F5.
    /// Редакторские Ctrl-команды и пауза по Space мимо — Ctrl это приседание.
    pub(super) fn play_key(&mut self, pressed: bool, physical_key: PhysicalKey, key: &Key) {
                match physical_key {
                    PhysicalKey::Code(KeyCode::KeyW) => {
                        self.game_input.move_forward = if pressed { 1.0 } else { 0.0 }
                    }
                    PhysicalKey::Code(KeyCode::KeyS) => {
                        self.game_input.move_forward = if pressed { -1.0 } else { 0.0 }
                    }
                    PhysicalKey::Code(KeyCode::KeyA) => {
                        self.game_input.move_strafe = if pressed { -1.0 } else { 0.0 }
                    }
                    PhysicalKey::Code(KeyCode::KeyD) => {
                        self.game_input.move_strafe = if pressed { 1.0 } else { 0.0 }
                    }
                    _ => {}
                }
                if let Some(action) = graphon_app::input::InputState::key_action(physical_key)
                {
                    self.game_input.set_action(action, pressed);
                }
                if pressed {
                    if *key == Key::Named(NamedKey::Escape) {
                        if self.grab != Grab::None {
                            if let Some(window) = self.window.clone() {
                                Self::release_cursor(&window, self);
                            }
                        }
                        if let Some(editor) = &mut self.editor {
                            editor.session.exit_play(&mut self.world);
                        }
                    }
                    match physical_key {
                        PhysicalKey::Code(KeyCode::F5) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.toggle_play(&mut self.world);
                            }
                        }
                        // Рестарт после смерти (этап 47): Enter — откат
                        // снимком и новый заход в Play.
                        PhysicalKey::Code(KeyCode::Enter) => {
                            if self.world.player_dead() {
                                if let Some(editor) = &mut self.editor {
                                    editor.session.exit_play(&mut self.world);
                                    editor.session.toggle_play(&mut self.world);
                                }
                            }
                        }
                        PhysicalKey::Code(KeyCode::F1) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.visible = !editor.session.visible;
                            }
                        }
                        _ => {}
                    }
                }
    }

    /// Ctrl-комбинации редактора (этап 5) — и выход: обычные хоткеи игры
    /// под Ctrl не срабатывают.
    pub(super) fn editor_ctrl_key(&mut self, physical_key: PhysicalKey) {
                // Ctrl-комбинации редактора (этап 5) — и выход: обычные
                // хоткеи игры под Ctrl не срабатывают.
                match physical_key {
                    PhysicalKey::Code(KeyCode::KeyS) => {
                        if let Some(editor) = &mut self.editor {
                            let s = &mut editor.session;
                            // SG24a: панель шейдер-графа перехватывает Ctrl+S —
                            // кнопка в ней подписана «Сохранить (Ctrl+S)», а
                            // сохранение сцены затирало бы .gsg смысл хоткея.
                            // Режим .gsm и «новый несохранённый» не перехватывают.
                            if s.shader_editor_open
                                && s.shader_editing.is_some()
                                && s.shader_panel.instance_loaded.is_none()
                                && s.shader_panel.loaded.as_deref().is_some_and(|r| !r.is_empty())
                            {
                                graphon_app::shader_graph_panel::save_open_graph(
                                    s,
                                    &editor.previews,
                                    &mut self.world,
                                );
                            } else {
                                s.save_scene(&mut self.world);
                            }
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyO) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.load_scene(&mut self.world);
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyN) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.new_scene(&mut self.world);
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyC) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.copy_selected(&mut self.world);
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyV) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.paste_clipboard(&mut self.world);
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyZ) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.undo(&mut self.world);
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyY) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.redo(&mut self.world);
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyD) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.duplicate_selected(&mut self.world);
                        }
                    }
                    // B — Content Browser (этап 9): нижняя панель ассетов.
                    PhysicalKey::Code(KeyCode::KeyB) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.browser.open = !editor.session.browser.open;
                            log::info!(
                                "content browser: {}",
                                if editor.session.browser.open { "вкл" } else { "выкл" }
                            );
                        }
                    }
                    // H — панель «Иерархия» (этап 10): правый док.
                    PhysicalKey::Code(KeyCode::KeyH) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.outliner.open = !editor.session.outliner.open;
                            log::info!(
                                "иерархия: {}",
                                if editor.session.outliner.open { "вкл" } else { "выкл" }
                            );
                        }
                    }
                    // I — панель «Параметры» (этап 11): левый док.
                    PhysicalKey::Code(KeyCode::KeyI) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.details.open = !editor.session.details.open;
                            log::info!(
                                "параметры: {}",
                                if editor.session.details.open { "вкл" } else { "выкл" }
                            );
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyP) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.particles_open = !editor.session.particles_open;
                            log::info!(
                                "частицы: {}",
                                if editor.session.particles_open { "вкл" } else { "выкл" }
                            );
                        }
                    }
                    // R — панель «Конвейер» (RG-b): render graph кадра.
                    PhysicalKey::Code(KeyCode::KeyR) => {
                        if let Some(editor) = &mut self.editor {
                            editor.session.render_graph_open = !editor.session.render_graph_open;
                            log::info!(
                                "конвейер: {}",
                                if editor.session.render_graph_open { "вкл" } else { "выкл" }
                            );
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyE) => {
                        // Смотреть через камеру (35c): тоггл просмотра —
                        // активная камера Play (или первая), повтор — назад
                        // к редакторской.
                        if self.world.view_camera.is_some() {
                            self.world.view_camera = None;
                            log::info!("вьюпорт: редакторская камера");
                        } else if let Some(c) = self.world.play_source_camera() {
                            let id = c.id;
                            let name = c.name.clone();
                            self.world.view_camera = Some(id);
                            log::info!("вьюпорт: смотрю через «{name}»");
                        } else {
                            log::info!("в сцене нет камер — смотреть не через что");
                        }
                    }
                    PhysicalKey::Code(KeyCode::KeyG) => {
                        // Шейдер-граф (SG6): редактор узлов.
                        if let Some(editor) = &mut self.editor {
                            let s = &mut editor.session;
                            s.shader_editor_open = !s.shader_editor_open;
                            if s.shader_editor_open && s.shader_editing.is_none() {
                                // Без ассета — новый граф.
                                s.shader_editing = Some(String::new());
                            }
                            log::info!(
                                "шейдер-граф: {}",
                                if s.shader_editor_open { "вкл" } else { "выкл" }
                            );
                        }
                    }
                    _ => {}
                }
    }

    /// Viewport-клавиши вне Play и без Ctrl: дебаг-режимы, Escape/Tab,
    /// фото, F1/F5/Delete (вызывается только при нажатии).
    pub(super) fn viewport_key(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        physical_key: PhysicalKey,
        key: &Key,
    ) {
                    // C — проба координат в лог: точка под курсором
                    // (при захваченной камере — в центре экрана) во всех
                    // пространствах конвейера.
                    if physical_key == PhysicalKey::Code(KeyCode::KeyC) {
                        self.show_coords = !self.show_coords;
                        self.title_timer = 0.0;
                        log::info!(
                            "coords: {} (world, absolute world, object, screen, clip)",
                            if self.show_coords { "вкл" } else { "выкл" }
                        );
                    }
                    // V — цикл дебагов теней light.wgsl (misc.w): физический
                    // код, чтобы работать в любой раскладке.
                    if physical_key == PhysicalKey::Code(KeyCode::KeyV) {
                        let level = if self.world.shadow_debug {
                            self.world.shadow_debug_level
                        } else {
                            0.0
                        };
                        let (debug, next, name) = match level {
                            0.0 => (true, 1.0, "1: видимость (сырой марч)"),
                            1.0 => (true, 2.0, "2: каскадный z"),
                            2.0 => (true, 3.0, "3: uv/каскад"),
                            3.0 => (true, 3.5, "3.5: каскады = матрица камеры"),
                            _ => (false, 0.0, "выкл"),
                        };
                        self.world.shadow_debug = debug;
                        self.world.shadow_debug_level = next;
                        log::info!("shadow debug: {name}");
                        return;
                    }
                    match key {
                    Key::Named(NamedKey::Escape) => {
                        if self.grab != Grab::None {
                            if let Some(window) = self.window.clone() {
                                Self::release_cursor(&window, self);
                            }
                        } else {
                            self.render = None;
                            event_loop.exit();
                        }
                    }
                    Key::Named(NamedKey::Tab) => {
                        // Групповая навигация: Tab — вперёд по группе,
                        // Shift+Tab — назад (группы — debug_view.rs).
                        self.world.debug_view = if self.mods.shift_key() {
                            self.world.debug_view.prev_in_category()
                        } else {
                            self.world.debug_view.next_in_category()
                        };
                        self.log_debug_view();
                    }
                    _ => {}
                }
                    // Фототест теней: физические коды — раскладконезависимо.
                    // Стрелки работают только со свободной камерой (после
                    // захвата ЛКМ), как и WASD-полёт.
                    if self.grab != Grab::None {
                        match physical_key {
                            PhysicalKey::Code(KeyCode::ArrowUp) => {
                                self.world.shift_camera(SHIFT_UNITS, 0.0);
                            }
                            PhysicalKey::Code(KeyCode::ArrowDown) => {
                                self.world.shift_camera(-SHIFT_UNITS, 0.0);
                            }
                            PhysicalKey::Code(KeyCode::ArrowLeft) => {
                                self.world.shift_camera(0.0, -SHIFT_UNITS);
                            }
                            PhysicalKey::Code(KeyCode::ArrowRight) => {
                                self.world.shift_camera(0.0, SHIFT_UNITS);
                            }
                            _ => {}
                        }
                    }
                    match physical_key {
                        // N — тени вкл/выкл (свет солнца не трогается).
                        PhysicalKey::Code(KeyCode::KeyN) => {
                            self.world.shadows_enabled = !self.world.shadows_enabled;
                            log::info!(
                                "тени: {}",
                                if self.world.shadows_enabled { "вкл" } else { "выкл" }
                            );
                        }
                        // B — следующая группа debug-режимов (первый режим).
                        PhysicalKey::Code(KeyCode::KeyB) => {
                            self.world.debug_view = self.world.debug_view.next_category_first();
                            self.log_debug_view();
                        }
                        // Y — temporal-накопление webray (репроекция
                        // истории вместо сброса при движении камеры).
                        PhysicalKey::Code(KeyCode::KeyY) => {
                            self.world.pt_temporal_enabled = !self.world.pt_temporal_enabled;
                            log::info!(
                                "temporal трассировщика: {}",
                                if self.world.pt_temporal_enabled { "вкл" } else { "выкл" }
                            );
                        }
                        // R — пространственный денойз трассировщика
                        // (à-trous до накопителя, порядок Unigine).
                        PhysicalKey::Code(KeyCode::KeyR) => {
                            self.world.pt_denoise_enabled = !self.world.pt_denoise_enabled;
                            log::info!(
                                "денойз трассировщика: {}",
                                if self.world.pt_denoise_enabled { "вкл" } else { "выкл" }
                            );
                        }
                        // H — полная таблица групп/режимов в лог.
                        PhysicalKey::Code(KeyCode::KeyH) => {
                            log::info!("{}", graphon_render::DebugView::table());
                        }
                        // G — цикл непрямого освещения: webray → SSRTGI → выкл.
                        PhysicalKey::Code(KeyCode::KeyG) => {
                            self.world.gi_mode = self.world.gi_mode.next();
                            log::info!("непрямое освещение: {}", self.world.gi_mode.name_ru());
                        }
                        // Space — пауза анимаций (фото A/B сравнимы).
                        PhysicalKey::Code(KeyCode::Space) => {
                            self.world.paused = !self.world.paused;
                            log::info!(
                                "пауза анимаций: {}",
                                if self.world.paused { "вкл" } else { "выкл" }
                            );
                        }
                        // P — ручное фото, T — авто-серия.
                        PhysicalKey::Code(KeyCode::KeyP) => self.manual_photo(),
                        PhysicalKey::Code(KeyCode::KeyT) => self.start_photo_series(),
                        // F1 — панель редактора (этап 2).
                        PhysicalKey::Code(KeyCode::F1) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.visible = !editor.session.visible;
                                log::info!(
                                    "панель редактора: {}",
                                    if editor.session.visible { "вкл" } else { "выкл" }
                                );
                            }
                        }
                        // X — режим осей гизмо Local/World (40b, как в
                        // Unity/Blender): раскладконезависимый PhysicalKey.
                        PhysicalKey::Code(KeyCode::KeyX) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.gizmo_local = !editor.session.gizmo_local;
                                log::info!(
                                    "оси гизмо: {}",
                                    if editor.session.gizmo_local {
                                        "локальные"
                                    } else {
                                        "мировые"
                                    }
                                );
                            }
                        }
                        // F5 — Play mode (этап 21): сцена тикает как игра.
                        PhysicalKey::Code(KeyCode::F5) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.toggle_play(&mut self.world);
                            }
                        }
                        // Delete — удалить выделенный объект (этап 5).
                        PhysicalKey::Code(KeyCode::Delete) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.delete_selected(&mut self.world);
                            }
                        }
                        _ => {}
                    }
    }
}
