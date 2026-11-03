//! Хоткеи App: Play-ввод, Ctrl-команды редактора и viewport-клавиши —
//! вынесены из window_event (этап R3, без изменения логики; тайминги
//! wants_keyboard_prev/ui_rects не тронуты).
//!
//! Методы на App из дочернего модуля: приватные поля корня видны
//! потомкам, отдельный impl-блок — легальный Rust.

use winit::event::MouseButton;
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

use super::{App, Grab, SHIFT_UNITS};
use crate::editor::Tool;

/// Цифровой слот закладки камеры (UE-стиль): основная строка 1..9 →
/// 0..8. PhysicalKey — раскладконезависимо.
fn bookmark_slot(physical_key: PhysicalKey) -> Option<usize> {
    match physical_key {
        PhysicalKey::Code(KeyCode::Digit1) => Some(0),
        PhysicalKey::Code(KeyCode::Digit2) => Some(1),
        PhysicalKey::Code(KeyCode::Digit3) => Some(2),
        PhysicalKey::Code(KeyCode::Digit4) => Some(3),
        PhysicalKey::Code(KeyCode::Digit5) => Some(4),
        PhysicalKey::Code(KeyCode::Digit6) => Some(5),
        PhysicalKey::Code(KeyCode::Digit7) => Some(6),
        PhysicalKey::Code(KeyCode::Digit8) => Some(7),
        PhysicalKey::Code(KeyCode::Digit9) => Some(8),
        _ => None,
    }
}

impl App {
    /// Игровой ввод Play: физические клавиши уходят в менеджер по карте
    /// ввода (.geim) — действия, оси и грани считает он. Из хоткеев живут
    /// только Esc/F1/F5/Enter (жёстко, не ребиндятся).
    pub(super) fn play_key(&mut self, pressed: bool, physical_key: PhysicalKey, key: &Key) {
        if let PhysicalKey::Code(code) = physical_key {
            self.input.manager.set_key(code, pressed);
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
                // Отладчик графов: F6 — пауза симуляции в Play, F10 — шаг
                // одного кадра (под паузу, dt фиксированный — см. app.rs).
                PhysicalKey::Code(KeyCode::F6) => {
                    self.world.paused = !self.world.paused;
                }
                PhysicalKey::Code(KeyCode::F10) => {
                    self.world.paused = true;
                    self.world.step_frames += 1;
                }
                // Рестарт после смерти (этап 47): Enter — откат
                // снимком и новый заход в Play.
                PhysicalKey::Code(KeyCode::Enter) => {
                    if self.world.player_dead() {
                        if let Some(editor) = &mut self.editor {
                            editor.session.exit_play(&mut self.world);
                            editor.session.toggle_play(&mut self.world);
                        } else {
                            // Плеер: снимок Play держит App (сессии нет).
                            self.restart_play();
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

    /// Захват клавиши окном «Ввод»: пока цель захвата жива, нажатие
    /// становится привязкой и событие съедается целиком (до хоткеев и
    /// Play-ввода). Esc отменяет. true — событие поглощено.
    pub(super) fn input_capture_key(
        &mut self,
        pressed: bool,
        repeat: bool,
        physical_key: PhysicalKey,
        key: &Key,
    ) -> bool {
        let capturing = self
            .editor
            .as_ref()
            .is_some_and(|e| e.session.input_capture.is_some());
        if !capturing {
            return false;
        }
        if pressed && *key == Key::Named(NamedKey::Escape) {
            if let Some(editor) = &mut self.editor {
                editor.session.input_capture = None;
            }
            return true;
        }
        // Отпускания и авто-повтор глотаем молча — ждём чистое нажатие.
        if !pressed || repeat {
            return true;
        }
        if let (Some(editor), PhysicalKey::Code(code)) = (&mut self.editor, physical_key) {
            let target = editor.session.input_capture.take().unwrap_or_else(|| {
                crate::input_window::CaptureTarget::cancel()
            });
            crate::input_window::apply_capture(
                &mut self.input,
                &mut editor.session,
                target,
                crate::input::Binding::Key(code),
            );
        }
        true
    }

    /// Захват кнопки мыши окном «Ввод» (ЛКМ/ПКМ/СКМ — привязки «Mouse»).
    pub(super) fn input_capture_mouse(&mut self, pressed: bool, button: MouseButton) -> bool {
        let capturing = self
            .editor
            .as_ref()
            .is_some_and(|e| e.session.input_capture.is_some());
        if !capturing {
            return false;
        }
        if !pressed {
            return true;
        }
        if let Some(editor) = &mut self.editor {
            let target = editor.session.input_capture.take().unwrap_or_else(|| {
                crate::input_window::CaptureTarget::cancel()
            });
            crate::input_window::apply_capture(
                &mut self.input,
                &mut editor.session,
                target,
                crate::input::Binding::Mouse(button),
            );
        }
        true
    }

    /// Захват шага колеса окном «Ввод» (привязки WheelUp/WheelDown).
    pub(super) fn input_capture_wheel(&mut self, up: bool) -> bool {
        let capturing = self
            .editor
            .as_ref()
            .is_some_and(|e| e.session.input_capture.is_some());
        if !capturing {
            return false;
        }
        if let Some(editor) = &mut self.editor {
            let target = editor.session.input_capture.take().unwrap_or_else(|| {
                crate::input_window::CaptureTarget::cancel()
            });
            crate::input_window::apply_capture(
                &mut self.input,
                &mut editor.session,
                target,
                if up { crate::input::Binding::WheelUp } else { crate::input::Binding::WheelDown },
            );
        }
        true
    }

    /// Ctrl-комбинации редактора (этап 5) — и выход: обычные хоткеи игры
    /// под Ctrl не срабатывают.
    pub(super) fn editor_ctrl_key(&mut self, physical_key: PhysicalKey, shift: bool) {
        // Ctrl+1..9 — сохранить закладку камеры текущей сцены (UE-стиль).
        if let Some(slot) = bookmark_slot(physical_key) {
            self.camera_bookmark_save(slot);
            return;
        }
        // Ctrl-комбинации редактора (этап 5) — и выход: обычные
        // хоткеи игры под Ctrl не срабатывают.
        // SG-панель перехватывает Ctrl+C/V/D, когда открыта и правит граф:
        // ввод уходит в egui-холст (копипаст нод; внутри панели свой gate
        // по фокусу клавиатуры и курсору), сцена не трогается — как Ctrl+S.
        if self
            .editor
            .as_ref()
            .is_some_and(|e| e.session.shader_editor_open && e.session.shader_editing.is_some())
        {
            match physical_key {
                PhysicalKey::Code(KeyCode::KeyC)
                | PhysicalKey::Code(KeyCode::KeyV)
                | PhysicalKey::Code(KeyCode::KeyD) => return,
                _ => {}
            }
        }
        match physical_key {
            // Ctrl+F1 — сворачивание ribbon-ленты (редизайн панели,
            // этап 3): F1 без Ctrl прячет весь UI редактора, лента под
            // Ctrl+F1 сворачивает только своё тело.
            PhysicalKey::Code(KeyCode::F1) => {
                if let Some(editor) = &mut self.editor {
                    editor.session.ribbon.collapsed = !editor.session.ribbon.collapsed;
                    editor.session.ribbon.popup = None;
                    editor.session.ribbon.popup_just_opened = false;
                    log::info!(
                        "лента: {}",
                        if editor.session.ribbon.collapsed {
                            "свёрнута (Ctrl+F1)"
                        } else {
                            "развёрнута"
                        }
                    );
                }
            }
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
                        && s.shader_panel
                            .loaded
                            .as_deref()
                            .is_some_and(|r| !r.is_empty())
                    {
                        crate::shader_graph_panel::save_open_graph(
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
                    if shift {
                        // Ctrl+Shift+O — аддитивное открытие (мультисцена,
                        // МС-2): сцена присоединяется к живому миру.
                        editor.session.browse_and_load_additive(&mut self.world);
                    } else {
                        editor.session.load_scene(&mut self.world);
                    }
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
                        if editor.session.browser.open {
                            "вкл"
                        } else {
                            "выкл"
                        }
                    );
                }
            }
            // H — панель «Иерархия» (этап 10): правый док.
            PhysicalKey::Code(KeyCode::KeyH) => {
                if let Some(editor) = &mut self.editor {
                    editor.session.outliner.open = !editor.session.outliner.open;
                    log::info!(
                        "иерархия: {}",
                        if editor.session.outliner.open {
                            "вкл"
                        } else {
                            "выкл"
                        }
                    );
                }
            }
            // I — панель «Параметры» (этап 11): левый док.
            PhysicalKey::Code(KeyCode::KeyI) => {
                if let Some(editor) = &mut self.editor {
                    editor.session.details.open = !editor.session.details.open;
                    log::info!(
                        "параметры: {}",
                        if editor.session.details.open {
                            "вкл"
                        } else {
                            "выкл"
                        }
                    );
                }
            }
            PhysicalKey::Code(KeyCode::KeyP) => {
                if let Some(editor) = &mut self.editor {
                    editor.session.particles_open = !editor.session.particles_open;
                    log::info!(
                        "частицы: {}",
                        if editor.session.particles_open {
                            "вкл"
                        } else {
                            "выкл"
                        }
                    );
                }
            }
            // R — панель «Конвейер» (RG-b): render graph кадра.
            PhysicalKey::Code(KeyCode::KeyR) => {
                if let Some(editor) = &mut self.editor {
                    editor.session.render_graph_open = !editor.session.render_graph_open;
                    log::info!(
                        "конвейер: {}",
                        if editor.session.render_graph_open {
                            "вкл"
                        } else {
                            "выкл"
                        }
                    );
                }
            }
            // Backquote (`) — окно «Консоль» (как в Unity): захват логов
            // через композитный логгер (stderr не меняется).
            PhysicalKey::Code(KeyCode::Backquote) => {
                if let Some(editor) = &mut self.editor {
                    editor.session.console_open = !editor.session.console_open;
                    log::info!(
                        "консоль: {}",
                        if editor.session.console_open {
                            "вкл"
                        } else {
                            "выкл"
                        }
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
                        if s.shader_editor_open {
                            "вкл"
                        } else {
                            "выкл"
                        }
                    );
                }
            }
            PhysicalKey::Code(KeyCode::KeyM) => {
                // Микшер (аудио-шины/группы): тоггл окна.
                if let Some(editor) = &mut self.editor {
                    let s = &mut editor.session;
                    s.audio_mixer_open = !s.audio_mixer_open;
                    log::info!(
                        "микшер: {}",
                        if s.audio_mixer_open { "вкл" } else { "выкл" }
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
        // 1..9 (без Ctrl) — вернуть закладку камеры текущей сцены.
        if let Some(slot) = bookmark_slot(physical_key) {
            self.camera_bookmark_restore(slot);
            return;
        }
        // C — проба координат в лог: точка под курсором
        // (при захваченной камере — в центре экрана) во всех
        // пространствах конвейера.
        if physical_key == PhysicalKey::Code(KeyCode::KeyC) {
            self.show_coords = !self.show_coords;
            self.title_timer = 0.0;
            log::info!(
                "coords: {} (world, absolute world, object, screen, clip)",
                if self.show_coords {
                    "вкл"
                } else {
                    "выкл"
                }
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
                    // Лента (этап 3): Esc сначала закрывает её попап и
                    // отменяет выбор цели привязки — выход из приложения
                    // идёт последним.
                    let mut consumed = false;
                    if let Some(editor) = &mut self.editor {
                        let s = &mut editor.session;
                        if s.ribbon.popup.is_some() {
                            s.ribbon.popup = None;
                            s.ribbon.popup_just_opened = false;
                            consumed = true;
                        } else if s.attach_pick {
                            s.attach_pick = false;
                            s.add_toast(
                                crate::toast::Kind::Warn,
                                "Выбор цели привязки отменён (Esc)",
                            );
                            consumed = true;
                        }
                    }
                    if consumed {
                        return;
                    }
                    // Выход мимо CloseRequested — настройки консервируем здесь.
                    self.sync_settings();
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
                    if self.world.shadows_enabled {
                        "вкл"
                    } else {
                        "выкл"
                    }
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
                    if self.world.pt_temporal_enabled {
                        "вкл"
                    } else {
                        "выкл"
                    }
                );
            }
            // Shift+R — пространственный денойз трассировщика (à-trous до
            // накопителя, порядок Unigine). Plain R отдан режимам гизмо
            // (Q/W/E/R ниже) — раньше эта ветка съедала клавишу.
            PhysicalKey::Code(KeyCode::KeyR) if self.mods.shift_key() => {
                self.world.pt_denoise_enabled = !self.world.pt_denoise_enabled;
                log::info!(
                    "денойз трассировщика: {}",
                    if self.world.pt_denoise_enabled {
                        "вкл"
                    } else {
                        "выкл"
                    }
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
                    if self.world.paused {
                        "вкл"
                    } else {
                        "выкл"
                    }
                );
            }
            // P — кисть/выбор (П5b), Shift+P — ручное фото, T — авто-серия.
            PhysicalKey::Code(KeyCode::KeyP) => {
                if self.mods.shift_key() {
                    self.manual_photo();
                } else if let Some(editor) = &mut self.editor {
                    let turned_on = editor.session.tool != Tool::Brush;
                    editor.session.tool = if turned_on { Tool::Brush } else { Tool::Select };
                    log::info!(
                        "инструмент: {}",
                        if turned_on {
                            "кисть (P — красить)"
                        } else {
                            "выбор"
                        }
                    );
                }
            }
            PhysicalKey::Code(KeyCode::KeyT) => self.start_photo_series(),
            // F1 — панель редактора (этап 2).
            PhysicalKey::Code(KeyCode::F1) => {
                if let Some(editor) = &mut self.editor {
                    editor.session.visible = !editor.session.visible;
                    log::info!(
                        "панель редактора: {}",
                        if editor.session.visible {
                            "вкл"
                        } else {
                            "выкл"
                        }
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
            // Q/W/E/R — режимы гизмо: Q мультигизмо (гизмо на каждом
            // выделенном, драг индивидуальный), W перенос, E поворот,
            // R масштаб. Повтор активной клавиши возвращает Combined
            // «все ручки на пивоте» — прежнее поведение терять нельзя.
            // PhysicalKey — раскладконезависимо (как X выше).
            PhysicalKey::Code(KeyCode::KeyQ)
            | PhysicalKey::Code(KeyCode::KeyW)
            | PhysicalKey::Code(KeyCode::KeyE)
            | PhysicalKey::Code(KeyCode::KeyR) => {
                use crate::editor::GizmoMode;
                let mode = match physical_key {
                    PhysicalKey::Code(KeyCode::KeyQ) => GizmoMode::Multi,
                    PhysicalKey::Code(KeyCode::KeyW) => GizmoMode::Move,
                    PhysicalKey::Code(KeyCode::KeyE) => GizmoMode::Rotate,
                    _ => GizmoMode::Scale,
                };
                if let Some(editor) = &mut self.editor {
                    editor.session.gizmo_mode = if editor.session.gizmo_mode == mode {
                        GizmoMode::Combined
                    } else {
                        mode
                    };
                    log::info!("гизмо: {}", editor.session.gizmo_mode.name_ru());
                }
            }
            // F5 — Play mode (этап 21): сцена тикает как игра.
            PhysicalKey::Code(KeyCode::F5) => {
                if let Some(editor) = &mut self.editor {
                    editor.session.toggle_play(&mut self.world);
                }
            }
            // Delete — удалить выделенный объект (этап 5). Открытая
            // SG-панель перехватывает (удаление нод в её холсте — gate
            // по фокусу/курсору внутри панели, см. shader_graph_panel).
            // Курсор над панелью (ui_rects) или окном egui (плавающий
            // браузер, модальные диалоги) — Delete принадлежит им:
            // браузер открывает удаление ассетов, сущность сцены не
            // трогаем (иначе одно нажатие удаляло бы и то, и другое).
            PhysicalKey::Code(KeyCode::Delete) => {
                let over_ui = self.editor.as_ref().is_some_and(|ed| {
                    ed.ctx.input(|i| i.pointer.latest_pos()).is_some_and(|p| {
                        ed.ctx.is_pointer_over_egui()
                            || ed.session.ui_rects.iter().any(|r| r.contains(p))
                    })
                });
                if let Some(editor) = &mut self.editor {
                    let sg_editing = editor.session.shader_editor_open
                        && editor.session.shader_editing.is_some();
                    if !sg_editing && !over_ui {
                        editor.session.delete_selected(&mut self.world);
                    }
                }
            }
            _ => {}
        }
    }

    /// Закладка камеры (UE-стиль): Ctrl+1..9 — снимок текущего ракурса
    /// редакторской камеры под ключ текущей сцены. В память настроек —
    /// сразу, на диск — при закрытии редактора (как все настройки).
    fn camera_bookmark_save(&mut self, slot: usize) {
        let scene = self.world.scene_path.clone();
        if scene.is_empty() {
            log::info!("закладка {}: сцена не открыта", slot + 1);
            return;
        }
        let prefs = self.world.editor_camera_prefs();
        self.settings.scene_bookmarks.entry(scene).or_default()[slot] = Some(prefs);
        log::info!("закладка {}: ракурс камеры сохранён", slot + 1);
    }

    /// Возврат камеры на закладку: 1..9 — ракурс целиком (включая режим
    /// орбита/свободная). Просмотр через камеру-сущность снимается —
    /// иначе восстановленный ракурс не видно. pub(crate) — попап ленты
    /// выбирает слот флагом сессии, App применяет после кадра UI.
    pub(crate) fn camera_bookmark_restore(&mut self, slot: usize) {
        let scene = self.world.scene_path.clone();
        let Some(prefs) = self
            .settings
            .scene_bookmarks
            .get(&scene)
            .and_then(|b| b.get(slot).copied().flatten())
        else {
            log::info!("закладка {} пуста", slot + 1);
            return;
        };
        self.world.view_camera = None;
        self.world.apply_editor_camera_prefs(&prefs);
        log::info!("закладка {}: камера возвращена", slot + 1);
    }
}
