//! Хоткеи App: Play-ввод (Esc — ключ игры: при захвате отпускает курсор +
//! F5/F6/F10/F1 по карте) и диспетчеризация ребиндимой карты редакторских
//! хоткеев (crate::editor_hotkeys) — вынесены из window_event (этап R3;
//! порядок воронок и тайминги wants_keyboard_prev/ui_rects не тронуты).
//!
//! Методы на App из дочернего модуля: приватные поля корня видны
//! потомкам, отдельный impl-блок — легальный Rust.
//!
//! Карта: действие из реестра editor_hotkeys → аккорд(ы). Дефолты в коде,
//! ребинды — рабочая копия в сессии (сеется из настроек при старте,
//! сливается в sync_settings). Esc вне карты: в Play — ключ игры (при
//! захвате отпускает курсор, app не выходит — выход F5/⏹/quit-app);
//! вне Play — viewport_esc (захват курсора, попап ленты, attach-pick; выхода
//! из приложения нет).

use winit::event::MouseButton;
use winit::keyboard::{Key, NamedKey, PhysicalKey};

use super::{App, Grab, SHIFT_UNITS};
use crate::editor::Tool;
use crate::editor_hotkeys::{Chord, EditorAction};
use crate::tree_controls::{TreeFocus, TreeOwner};

// A real tree owns egui keyboard focus. Only editor-wide commands (and scene
// clipboard commands for the Hierarchy) may cross that boundary. In particular,
// arrows, text, the filesystem clipboard and canvas shortcuts stay local.
fn focused_tree_action(owner: TreeOwner, action: EditorAction) -> Option<EditorAction> {
    match action {
        EditorAction::SaveScene | EditorAction::Undo | EditorAction::Redo => Some(action),
        EditorAction::Copy | EditorAction::Paste if owner == TreeOwner::Outliner => Some(action),
        _ => None,
    }
}

fn visible_tree_owner(
    ctx: &egui::Context,
    session: &crate::editor::EditorSession,
) -> Option<TreeOwner> {
    use crate::editor::DockPane;
    if !session.visible
        || crate::editor::save_prompt::pending(session)
        || crate::texture_picker::is_open(ctx)
        || session.input_capture.is_some()
        || session.hotkey_capture.is_some()
    {
        return None;
    }
    let owner = TreeFocus::owner(ctx)?;
    let pane = match owner {
        TreeOwner::Outliner => DockPane::Outliner,
        TreeOwner::AssetBrowser => DockPane::Browser,
        TreeOwner::UiEditor => DockPane::UiEditor,
    };
    session.dock_pane_visible(pane).then_some(owner)
}

impl App {
    /// Called only for events already delivered to egui; do not forward
    /// navigation into viewport/game input or dispatch a command twice.
    pub(super) fn dispatch_focused_tree_shortcut(&mut self, event: &winit::event::WindowEvent) {
        use winit::event::{ElementState, WindowEvent};
        let WindowEvent::KeyboardInput { event, .. } = event else {
            return;
        };
        let PhysicalKey::Code(code) = event.physical_key else {
            return;
        };
        if event.state == ElementState::Released {
            // Focus may have changed since the corresponding press.
            self.held_chords
                .retain(|c| c.key != Chord::key(code, false, false, false).key);
            return;
        }
        if event.repeat || self.world.playing {
            return;
        }
        let Some(editor) = &self.editor else {
            return;
        };
        let Some(owner) = visible_tree_owner(&editor.ctx, &editor.session) else {
            return;
        };
        let chord = Chord::key(
            code,
            self.mods.control_key(),
            self.mods.shift_key(),
            self.mods.alt_key(),
        );
        let Some(action) =
            crate::editor_hotkeys::match_action(chord, Some(&editor.session.hotkey_rebinds), false)
                .and_then(|action| focused_tree_action(owner, action))
        else {
            return;
        };
        match action {
            // Do not change the routing according to the pointer position: the
            // focused hierarchy owns the selected scene objects.
            EditorAction::Copy => {
                if let Some(editor) = &mut self.editor {
                    editor.session.copy_selected(&mut self.world);
                }
            }
            EditorAction::Paste => {
                if let Some(editor) = &mut self.editor {
                    editor.session.paste_clipboard(&mut self.world);
                }
            }
            _ => {
                self.run_editor_action(action);
            }
        }
    }

    /// Per-user ребинды хоткеев: рабочая копия сессии; в плеере — None
    /// (голые дефолты, редактировать нечем).
    fn hotkey_rebinds(&self) -> Option<&crate::editor_hotkeys::Rebinds> {
        self.editor.as_ref().map(|e| &e.session.hotkey_rebinds)
    }

    /// Held-спрос: зажат ли хотя бы один аккорд действия (полёт камеры).
    /// Спрашивается в frame(), а не событием — exact-match по модификаторам.
    pub(super) fn hotkey_held(&self, action: EditorAction) -> bool {
        let Some(spec) = crate::editor_hotkeys::registry()
            .iter()
            .find(|s| s.action == action)
        else {
            return false;
        };
        crate::editor_hotkeys::effective_chord_slice(spec.name, self.hotkey_rebinds())
            .iter()
            .any(|binding| self.held_chords.iter().any(|held| Self::flight_binding_matches(*binding,*held)))
    }

    fn flight_binding_matches(binding: Chord, held: Chord) -> bool {
        binding == held || (!binding.shift && held.shift && binding == Chord { shift: false, ..held })
    }
    pub(super) fn is_flight_chord(&self, chord: Chord) -> bool {
        crate::editor_hotkeys::registry().iter().filter(|s| s.held)
            .any(|s| crate::editor_hotkeys::effective_chord_slice(s.name, self.hotkey_rebinds())
                .iter().any(|binding| Self::flight_binding_matches(*binding,chord)))
    }

    /// Диспатч аккорда по карте хоткеев (контекст редактора, не Play):
    /// первое edge-действие реестра, чей эффективный аккорд совпал.
    /// true — действие найдено и обработано (воронка may return).
    pub(super) fn dispatch_editor_chord(&mut self, chord: Chord) -> bool {
        let action = crate::editor_hotkeys::match_action(chord, self.hotkey_rebinds(), false);
        // X над шейдер-графом принадлежит узлам, в сцене — гизмо.
        if let Some(editor) = &mut self.editor {
            if crate::content_browser::queue_browser_shortcut(
                &mut editor.session,
                &editor.ctx,
                chord,
            ) {
                return true;
            }
            if crate::shader_graph_panel::queue_node_shortcut(
                &mut editor.session,
                &editor.ctx,
                chord,
                action,
            ) {
                return true;
            }
        }
        action.is_some_and(|action| self.run_editor_action(action))
    }

    /// Игровой ввод Play: физические клавиши уходят в менеджер по карте
    /// ввода (.geim) — действия, оси и грани считает он. Из хоткеев в Play:
    /// Esc (ключ игры: при захвате дополнительно отпускает курсор, грань
    /// доставляется графу — меню открывает/закрывает граф через on-key/
    /// действие `pause`; app по Esc в Play не выходит) и ребиндимые
    /// F5/F6/F10/F1 по карте editor_hotkeys (контекст Play: toggle_play,
    /// sim_pause, step_frame, toggle_ui).
    pub(super) fn play_key(&mut self, pressed: bool, physical_key: PhysicalKey, key: &Key) {
        if let PhysicalKey::Code(code) = physical_key {
            self.input.manager.set_key(code, pressed);
        }
        if !pressed {
            return;
        }
        // Отладчик графов: F6 — пауза симуляции в Play, F10 — шаг одного
        // кадра (под паузу, dt фиксированный — см. app.rs) — по карте.
        if *key == Key::Named(NamedKey::Escape) {
            // Esc — ключ игры: грань уже доставлена set_key выше (граф
            // ловит её через on-key/`pause`). При захвате дополнительно
            // отдаём курсор пользователю — стандартный цикл «Esc открыл
            // меню → Esc закрыл + граф вернул захват (ui-cursor-captured)».
            if self.grab != Grab::None {
                if let Some(window) = self.window.clone() {
                    Self::release_cursor(&window, self);
                }
                // release_all стёр грань нажатия вместе со всеми действиями:
                // вернуть Escape, чтобы графы (on-key / `pause`) увидели
                // нажатие в этом же кадре.
                if let PhysicalKey::Code(code) = physical_key {
                    self.input.manager.set_key(code, true);
                }
            }
            // Выхода из Play/плеера по Esc нет: редактор — F5/⏹ Стоп,
            // плеер — нода quit-app («Выход» в меню) / крестик окна.
            return;
        }
        if let PhysicalKey::Code(code) = physical_key {
            let chord = Chord::key(
                code,
                self.mods.control_key(),
                self.mods.shift_key(),
                self.mods.alt_key(),
            );
            if let Some(action) =
                crate::editor_hotkeys::match_action(chord, self.hotkey_rebinds(), true)
            {
                self.run_editor_action(action);
            }
        }
    }

    /// Захват клавиши окнами «Ввод» (.geim) и «Настройки» (аккорды
    /// хоткеев): пока цель захвата жива, нажатие становится привязкой/
    /// аккордом и событие съедается целиком (до хоткеев и Play-ввода).
    /// Esc отменяет. true — событие поглощено.
    pub(super) fn input_capture_key(
        &mut self,
        pressed: bool,
        repeat: bool,
        physical_key: PhysicalKey,
        key: &Key,
    ) -> bool {
        let capturing = self.editor.as_ref().is_some_and(|e| {
            e.session.input_capture.is_some() || e.session.hotkey_capture.is_some()
        });
        if !capturing {
            return false;
        }
        if pressed && *key == Key::Named(NamedKey::Escape) {
            if let Some(editor) = &mut self.editor {
                editor.session.input_capture = None;
                editor.session.hotkey_capture = None;
            }
            return true;
        }
        // Отпускания и авто-повтор глотаем молча — ждём чистое нажатие.
        if !pressed || repeat {
            return true;
        }
        if let (Some(editor), PhysicalKey::Code(code)) = (&mut self.editor, physical_key) {
            if editor.session.input_capture.is_some() {
                let target = editor
                    .session
                    .input_capture
                    .take()
                    .unwrap_or_else(|| crate::input_window::CaptureTarget::cancel());
                crate::input_window::apply_capture(
                    &mut self.input,
                    &mut editor.session,
                    target,
                    crate::input::Binding::Key(code),
                );
            } else {
                let target = editor
                    .session
                    .hotkey_capture
                    .take()
                    .unwrap_or_else(|| crate::editor_hotkeys::HotkeyCaptureTarget::cancel());
                crate::editor_hotkeys::apply_binding_capture(
                    &mut editor.session,
                    target,
                    crate::input::Binding::Key(code),
                    self.mods.control_key(),
                    self.mods.shift_key(),
                    self.mods.alt_key(),
                );
            }
        }
        true
    }

    /// Захват кнопки мыши (ЛКМ/ПКМ/СКМ — привязки «Mouse» и мышиные
    /// аккорды хоткеев с модификаторами).
    pub(super) fn input_capture_mouse(&mut self, pressed: bool, button: MouseButton) -> bool {
        let capturing = self.editor.as_ref().is_some_and(|e| {
            e.session.input_capture.is_some() || e.session.hotkey_capture.is_some()
        });
        if !capturing {
            return false;
        }
        if !pressed {
            return true;
        }
        if let Some(editor) = &mut self.editor {
            if editor.session.input_capture.is_some() {
                let target = editor
                    .session
                    .input_capture
                    .take()
                    .unwrap_or_else(|| crate::input_window::CaptureTarget::cancel());
                crate::input_window::apply_capture(
                    &mut self.input,
                    &mut editor.session,
                    target,
                    crate::input::Binding::Mouse(button),
                );
            } else {
                let target = editor
                    .session
                    .hotkey_capture
                    .take()
                    .unwrap_or_else(|| crate::editor_hotkeys::HotkeyCaptureTarget::cancel());
                crate::editor_hotkeys::apply_binding_capture(
                    &mut editor.session,
                    target,
                    crate::input::Binding::Mouse(button),
                    self.mods.control_key(),
                    self.mods.shift_key(),
                    self.mods.alt_key(),
                );
            }
        }
        true
    }

    /// Захват шага колеса (привязки WheelUp/WheelDown и аккорды колеса).
    pub(super) fn input_capture_wheel(&mut self, up: bool) -> bool {
        let capturing = self.editor.as_ref().is_some_and(|e| {
            e.session.input_capture.is_some() || e.session.hotkey_capture.is_some()
        });
        if !capturing {
            return false;
        }
        if let Some(editor) = &mut self.editor {
            let binding = if up {
                crate::input::Binding::WheelUp
            } else {
                crate::input::Binding::WheelDown
            };
            if editor.session.input_capture.is_some() {
                let target = editor
                    .session
                    .input_capture
                    .take()
                    .unwrap_or_else(|| crate::input_window::CaptureTarget::cancel());
                crate::input_window::apply_capture(
                    &mut self.input,
                    &mut editor.session,
                    target,
                    binding,
                );
            } else {
                let target = editor
                    .session
                    .hotkey_capture
                    .take()
                    .unwrap_or_else(|| crate::editor_hotkeys::HotkeyCaptureTarget::cancel());
                crate::editor_hotkeys::apply_binding_capture(
                    &mut editor.session,
                    target,
                    binding,
                    self.mods.control_key(),
                    self.mods.shift_key(),
                    self.mods.alt_key(),
                );
            }
        }
        true
    }

    /// Esc вне Play (жёстко, вне карты): отпускает захват курсора, закрывает
    /// попап ленты, отменяет attach-pick. Выхода из приложения нет — крестик
    /// окна/CloseRequested: сессия редактора не должна теряться по клавише.
    pub(super) fn viewport_esc(&mut self) {
        if self.grab != Grab::None {
            if let Some(window) = self.window.clone() {
                Self::release_cursor(&window, self);
            }
            return;
        }
        // Лента (этап 3): Esc закрывает её попап и отменяет выбор цели
        // привязки.
        if let Some(editor) = &mut self.editor {
            let s = &mut editor.session;
            if s.ribbon.popup.is_some() {
                s.ribbon.popup = None;
                s.ribbon.popup_just_opened = false;
            } else if s.attach_pick {
                s.attach_pick = false;
                s.add_toast(
                    crate::toast::Kind::Warn,
                    "Выбор цели привязки отменён (Esc)",
                );
            }
        }
    }

    /// true, когда клавиатурная команда принадлежит канвасу `.gui`:
    /// глобальная сцена такое событие не дублирует.
    fn ui_canvas_has_keyboard(&self) -> bool {
        self.editor.as_ref().is_some_and(|editor| {
            let session = &editor.session;
            if !session.ui_editor_open || !session.visible {
                return false;
            }
            let pointer = editor.ctx.input(|i| i.pointer.latest_pos());
            pointer.is_some_and(|pos| session.ui_panel.canvas_accepts_edit_input(pos))
        })
    }

    /// Обработчик действия карты хоткеев: тела бывших match-рук
    /// editor_ctrl_key/viewport_key/app.rs, перенесённые без изменения
    /// логики (гейты SG-панели, grab, pointer-over-egui — на местах).
    /// true — ввод съеден (колесо кисти — только в инструменте «Расселение»,
    /// иначе шаг доезжает до зума, как до карты).
    fn run_editor_action(&mut self, action: EditorAction) -> bool {
        match action {
            EditorAction::SaveScene => {
                if let Some(editor) = &mut self.editor {
                    let s = &mut editor.session;
                    // SG24a: панель шейдер-графа перехватывает Ctrl+S —
                    // кнопка в ней подписана «Сохранить (Ctrl+S)», а
                    // сохранение сцены затирало бы .gsg смысл хоткея.
                    // «Новый несохранённый» не перехватывает.
                    if s.dock_pane_visible(crate::editor::DockPane::UiEditor)
                        && s.ui_editing.is_some()
                        && s.ui_panel.dirty
                    {
                        match s.save_active_ui(&mut self.world) {
                            Ok(rel) => s.add_toast(
                                crate::toast::Kind::Success,
                                format!("Интерфейс сохранён: {rel}"),
                            ),
                            Err(e) => s.add_toast(
                                crate::toast::Kind::Error,
                                format!("Сохранение интерфейса не удалось: {e}"),
                            ),
                        }
                    } else if s.dock_pane_visible(crate::editor::DockPane::Shader)
                        && s.shader_editing.is_some()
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
            EditorAction::LoadScene => {
                // Ctrl+O — файловый диалог выбора сцены (rfd); загрузка по
                // пути из поля «Файл» осталась кнопке «открыть» ленты.
                if let Some(editor) = &mut self.editor {
                    editor.session.browse_and_load_scene(&mut self.world);
                }
            }
            EditorAction::LoadSceneAdditive => {
                // Аддитивное открытие (мультисцена, МС-2): сцена
                // присоединяется к живому миру.
                if let Some(editor) = &mut self.editor {
                    editor.session.browse_and_load_additive(&mut self.world);
                }
            }
            EditorAction::NewScene => {
                if let Some(editor) = &mut self.editor {
                    editor.session.new_scene(&mut self.world);
                }
            }
            EditorAction::Undo => {
                if let Some(editor) = &mut self.editor {
                    editor.session.undo(&mut self.world);
                }
            }
            EditorAction::Redo => {
                if let Some(editor) = &mut self.editor {
                    editor.session.redo(&mut self.world);
                }
            }
            EditorAction::Copy | EditorAction::Paste | EditorAction::Duplicate => {
                if self.ui_canvas_has_keyboard() {
                    return true;
                }
                if let Some(editor) = &mut self.editor {
                    let session = &mut editor.session;
                    // При открытом графе не передаём эти команды объектам сцены.
                    if session.dock_pane_visible(crate::editor::DockPane::Shader)
                        && session.shader_editing.is_some()
                    {
                        return true;
                    }
                    match action {
                        EditorAction::Copy => session.copy_selected(&mut self.world),
                        EditorAction::Paste => session.paste_clipboard(&mut self.world),
                        EditorAction::Duplicate => session.duplicate_selected(&mut self.world),
                        _ => unreachable!(),
                    }
                }
            }
            EditorAction::DeleteSelected => {
                if self.ui_canvas_has_keyboard() {
                    return true;
                }
                // Открытая SG-панель перехватывает (удаление нод в её
                // холсте). Курсор над панелью (ui_rects) или окном egui
                // (плавающий браузер, модальные диалоги) — Delete принадлежит
                // им: браузер открывает удаление ассетов, сущность сцены не
                // трогаем (иначе одно нажатие удаляло бы и то, и другое).
                let over_ui = self.editor.as_ref().is_some_and(|ed| {
                    ed.ctx.input(|i| i.pointer.latest_pos()).is_some_and(|p| {
                        ed.ctx.is_pointer_over_egui()
                            || ed.session.ui_rects.iter().any(|r| r.contains(p))
                    })
                });
                if let Some(editor) = &mut self.editor {
                    let sg_editing = editor
                        .session
                        .dock_pane_visible(crate::editor::DockPane::Shader)
                        && editor.session.shader_editing.is_some();
                    if !sg_editing && !over_ui {
                        editor.session.delete_selected(&mut self.world);
                    }
                }
            }
            EditorAction::ToggleUi => {
                // F1: и в редакторе, и в Play (живёт в обоих контекстах).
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
            EditorAction::ToggleFullscreen => {
                // Alt+Enter: окно ↔ полный экран. Редактор и плеер (в Play
                // прилетает через play_key — контекст Both), состояние уходит
                // в editor_settings.yaml / player.cfg при выходе.
                self.toggle_window_mode();
            }
            EditorAction::ToggleRibbon => {
                // Ctrl+F1 — сворачивание ribbon-ленты (редизайн панели,
                // этап 3): F1 без Ctrl прячет весь UI редактора, лента под
                // Ctrl+F1 сворачивает только своё тело.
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
            EditorAction::ToggleConsole => {
                // Backquote (`) — окно «Консоль» (как в Unity).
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
            EditorAction::ToggleContentBrowser => {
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
            EditorAction::ToggleOutliner => {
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
            EditorAction::ToggleDetails => {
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
            EditorAction::ToggleRenderGraph => {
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
            EditorAction::ToggleShaderGraph => {
                // Шейдер-граф (SG6): редактор узлов. Выключение при
                // несохранённых правках — в страж закрытия (модалка).
                if let Some(editor) = &mut self.editor {
                    let s = &mut editor.session;
                    s.toggle_shader_panel();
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
            EditorAction::ToggleAudioMixer => {
                // Микшер (аудио-шины/группы): тоггл окна.
                if let Some(editor) = &mut self.editor {
                    let s = &mut editor.session;
                    s.audio_mixer_open = !s.audio_mixer_open;
                    log::info!(
                        "микшер: {}",
                        if s.audio_mixer_open {
                            "вкл"
                        } else {
                            "выкл"
                        }
                    );
                }
            }
            EditorAction::TogglePlayCamera => {
                // Смотреть через камеру (35c): тоггл просмотра — активная
                // камера Play (или первая), повтор — назад к редакторской.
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
            EditorAction::GizmoMulti
            | EditorAction::GizmoMove
            | EditorAction::GizmoRotate
            | EditorAction::GizmoScale => {
                // Q/W/E/R — режимы гизмо. Повтор активной клавиши возвращает
                // Combined «все ручки на пивоте» — прежнее поведение терять
                // нельзя. Ребинд: действия независимы, переназначаются
                // по одному.
                use crate::editor::GizmoMode;
                let mode = match action {
                    EditorAction::GizmoMulti => GizmoMode::Multi,
                    EditorAction::GizmoMove => GizmoMode::Move,
                    EditorAction::GizmoRotate => GizmoMode::Rotate,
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
            EditorAction::GizmoToggleLocal => {
                // X — режим осей гизмо Local/World (40b, как в
                // Unity/Blender): раскладконезависимый PhysicalKey.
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
            EditorAction::ToolBrush => {
                // P — кисть/выбор (П5b); Shift+P — ручное фото (отдельное
                // действие manual_photo).
                if let Some(editor) = &mut self.editor {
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
            EditorAction::ManualPhoto => self.manual_photo(),
            EditorAction::ToolScatter => {
                // G — расселение/выбор (Э1+Э7): кисть слоёв расселения.
                if let Some(editor) = &mut self.editor {
                    let turned_on = editor.session.tool != Tool::Scatter;
                    editor.session.tool = if turned_on {
                        Tool::Scatter
                    } else {
                        Tool::Select
                    };
                    if turned_on {
                        // Окно инструмента переоткрывается с инструментом.
                        editor.session.scatter_window_open = true;
                    }
                    log::info!(
                        "инструмент: {}",
                        if turned_on {
                            "расселение (G — сажать/вырывать)"
                        } else {
                            "выбор"
                        }
                    );
                }
            }
            EditorAction::PhotoSeries => self.start_photo_series(),
            EditorAction::AnimPause => {
                // Space — пауза анимаций (фото A/B сравнимы).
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
            EditorAction::FocusSelection => {
                if self.ui_canvas_has_keyboard() {
                    return true;
                }
                // F — фокус камеры на выделенном: любые типы + мультиселект
                // (объединённая сфера), дистанция по FOV. Просмотр через
                // камеру-сущность сбрасываем, иначе картинка останется её,
                // а free_cam уедет.
                if let Some(editor) = self.editor.as_ref() {
                    if let Some((center, radius)) =
                        editor.session.selection_focus_bounds(&self.world)
                    {
                        self.world.begin_editor_navigation();
                        self.world.focus_camera_on(center, radius);
                    }
                }
            }
            EditorAction::CameraShiftUp
            | EditorAction::CameraShiftDown
            | EditorAction::CameraShiftLeft
            | EditorAction::CameraShiftRight => {
                // Стрелки работают только со свободной камерой (после
                // захвата ЛКМ), как и WASD-полёт.
                if self.grab != Grab::None {
                    let (dx, dy) = match action {
                        EditorAction::CameraShiftUp => (SHIFT_UNITS, 0.0),
                        EditorAction::CameraShiftDown => (-SHIFT_UNITS, 0.0),
                        EditorAction::CameraShiftLeft => (0.0, -SHIFT_UNITS),
                        _ => (0.0, SHIFT_UNITS),
                    };
                    self.world.shift_camera(dx, dy);
                }
            }
            EditorAction::BookmarkSave(slot) => self.camera_bookmark_save(slot),
            EditorAction::BookmarkRestore(slot) => self.camera_bookmark_restore(slot),
            EditorAction::TogglePlay => {
                if let Some(editor) = &mut self.editor {
                    editor.session.toggle_play(&mut self.world);
                }
            }
            EditorAction::SimPause => {
                self.world.paused = !self.world.paused;
                // Пауза отдаёт курсор пользователю (клик по панелям редактора
                // под паузой), снятие возвращает захват, если он был. Графы
                // на паузе не тикают — заявок ui-cursor-captured не прилетит.
                if let Some(window) = self.window.clone() {
                    if self.world.paused {
                        if self.grab != Grab::None {
                            Self::release_cursor(&window, self);
                            self.pause_grabbed = true;
                        }
                    } else if self.pause_grabbed && self.grab == Grab::None {
                        Self::capture_cursor_centered(&window, self);
                        self.pause_grabbed = false;
                    }
                }
            }
            EditorAction::StepFrame => {
                self.world.paused = true;
                self.world.step_frames += 1;
            }
            EditorAction::BrushRadiusDec | EditorAction::BrushRadiusInc => {
                // Ctrl+колесо в режиме «Расселение» — радиус кисти (порт
                // референса), зум камеры не трогается. Вне инструмента
                // шаг НЕ съедаем — уходит в зум, как до карты хоткеев.
                let dec = action == EditorAction::BrushRadiusDec;
                if let Some(editor) = &mut self.editor {
                    if editor.session.tool == Tool::Scatter {
                        let g = &mut editor.session.grass;
                        let d = if dec { -24.0 } else { 24.0 };
                        g.radius_px = (g.radius_px + d).clamp(8.0, 512.0);
                        return true;
                    }
                }
                return false;
            }
            // Held-действия (полёт камеры) сюда не доходят: их спрос —
            // hotkey_held в frame(). Рука на случай прямого вызова: no-op.
            EditorAction::CameraSpeedPreset(slot) => {
                if let Some(editor) = &mut self.editor {
                    if let Some(speed) = editor.session.editor_cam.speed_presets.get(slot) {
                        editor.session.editor_cam.speed = speed.clamp(0.05, 1000.0);
                    }
                }
            }
            EditorAction::CameraAscend | EditorAction::CameraDescend | EditorAction::CameraForward
            | EditorAction::CameraLeft
            | EditorAction::CameraBack
            | EditorAction::CameraRight => {}
        }
        true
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

#[cfg(test)]
mod tree_shortcut_tests {
    use super::*;

    #[test]
    fn editor_camera_shift_flight_order_and_gizmo_context() {
        use winit::keyboard::KeyCode;
        for code in [KeyCode::KeyW,KeyCode::KeyQ,KeyCode::KeyE] {
            let plain=Chord::key(code,false,false,false); let shifted=Chord {shift:true,..plain};
            assert!(App::flight_binding_matches(plain,plain)); // Shift pressed after movement
            assert!(App::flight_binding_matches(plain,shifted)); // Shift already down
            assert!(!App::flight_binding_matches(plain,Chord{ctrl:true,..plain}));
            assert!(!App::flight_binding_matches(plain,Chord{alt:true,..plain}));
        }
        let edge=|code| crate::editor_hotkeys::match_action(Chord::key(code,false,false,false),None,false);
        assert!(matches!(edge(KeyCode::KeyQ), Some(EditorAction::GizmoMulti)));
        assert_eq!(edge(KeyCode::KeyE),Some(EditorAction::GizmoRotate));
        assert_eq!(edge(KeyCode::KeyG),Some(EditorAction::ToolScatter));
        assert!(crate::editor_hotkeys::conflicts(None).is_empty());
    }
    #[test]
    fn focused_tree_only_routes_global_commands_and_hierarchy_clipboard() {
        use EditorAction::*;
        use TreeOwner::*;
        for owner in [Outliner, AssetBrowser, UiEditor] {
            for action in [SaveScene, Undo, Redo] {
                assert_eq!(focused_tree_action(owner, action), Some(action));
            }
            for action in [Copy, Paste] {
                assert_eq!(
                    focused_tree_action(owner, action),
                    (owner == Outliner).then_some(action)
                );
            }
            for action in [
                Duplicate,
                DeleteSelected,
                GizmoMove,
                ToggleUi,
                FocusSelection,
            ] {
                assert_eq!(focused_tree_action(owner, action), None);
            }
        }
    }

    #[test]
    fn tree_shortcut_owner_requires_real_focus_and_visible_panel() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.visible = true;
        session.outliner.open = true;
        session.outliner.docked = false;
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640., 480.),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input(), |ui| {
            TreeFocus::new(ui, TreeOwner::Outliner.id()).claim(ui);
        });
        output.textures_delta.clear();
        assert_eq!(
            visible_tree_owner(&ctx, &session),
            Some(TreeOwner::Outliner)
        );
        session.outliner.open = false;
        assert_eq!(visible_tree_owner(&ctx, &session), None);
        session.outliner.open = true;
        let mut output = ctx.run_ui(input(), |ui| {
            let mut text = String::new();
            ui.text_edit_singleline(&mut text).request_focus();
        });
        output.textures_delta.clear();
        assert_eq!(visible_tree_owner(&ctx, &session), None);
    }
}
