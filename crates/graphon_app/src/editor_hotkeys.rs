//! Редакторские хоткеи: ребиндимая карта действий (этап «Редакторские
//! хоткеи»). Игровой ввод ребиндится через .geim + per-user оверрайды —
//! этот модуль переносит тот же UX на редактор: действие из фиксированного
//! реестра ([`EditorAction`]), аккорд = привязка ([`crate::input::Binding`])
//! + модификаторы. Дефолтные аккорды — в коде ([`default_chords`]);
//! пользовательские ребинды — per-user: рабочая копия в сессии (как
//! editor_cam), на диск сливает App::sync_settings (секция `hotkeys:`
//! editor_settings.yaml). Геймпад в аккордах не поддерживаем (shortcut:
//! не было ни одного запроса; захват и YAML его отвергают — диспетчер
//! строит аккорды только из клавиатуры/мыши/колеса, аккорд с Pad просто
//! никогда не сматчится — upgrade: добавить вариант в ChordKey и фиды
//! gilrs, если появится нужда).
//!
//! Esc — вне карты жёстко (безопасность): выход из захвата курсора/Play,
//! выход из player.exe. Остальные ~45 хоткеев (Ctrl-команды, гизмо, полёт,
//! закладки камеры, F5/F6/F10/F1 в Play) — обычные действия реестра.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use crate::input::Binding;

/// Аккорд: привязка + модификаторы. Диспетчеризация — exact-match по всем
/// четырём полям: Ctrl+KeyS и KeyS — разные аккорды, Ctrl+Alt+KeyS — третий.
/// Win/Super в аккорд не входит (системный резерв).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub key: Binding,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Chord {
    /// Клавиатурный аккорд (диспетчер и дефолтная карта).
    pub fn key(code: KeyCode, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self {
            key: Binding::Key(code),
            ctrl,
            shift,
            alt,
        }
    }

    /// Мышиный аккорд.
    pub fn mouse(btn: MouseButton, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self {
            key: Binding::Mouse(btn),
            ctrl,
            shift,
            alt,
        }
    }

    /// Аккорд колеса.
    pub fn wheel(up: bool, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self {
            key: if up {
                Binding::WheelUp
            } else {
                Binding::WheelDown
            },
            ctrl,
            shift,
            alt,
        }
    }

    /// Аккорд из захваченной привязки: геймпад отвергаем (см. шапку модуля).
    pub fn new(key: Binding, ctrl: bool, shift: bool, alt: bool) -> Option<Self> {
        match key {
            Binding::Pad(_) | Binding::PadAxis(_) => None,
            _ => Some(Self {
                key,
                ctrl,
                shift,
                alt,
            }),
        }
    }

    /// Токен YAML: `Ctrl+Shift+KeyS`, `KeyS`, `Shift+WheelUp`. Порядок
    /// модификаторов фиксирован (Ctrl, Shift, Alt) — детерминированные
    /// диффы в git.
    pub fn token(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        s.push_str(
            &serde_yaml_ng::to_string(&self.key)
                .map(|t| t.trim().to_string())
                .unwrap_or_default(),
        );
        s
    }

    pub fn from_token(token: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let parts: Vec<&str> = token.split('+').collect();
        let (last, mods) = parts.split_last()?;
        for m in mods {
            match *m {
                "Ctrl" if !ctrl => ctrl = true,
                "Shift" if !shift => shift = true,
                "Alt" if !alt => alt = true,
                _ => return None,
            }
        }
        let key: Binding = serde_yaml_ng::from_str(last).ok()?;
        Self::new(key, ctrl, shift, alt)
    }

    /// Подпись чипа: `Ctrl+Shift+S`, `ЛКМ`, `Колесо ▲` (модификаторы —
    /// латиницей, как везде в UI).
    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        s.push_str(&self.key.label());
        s
    }
}

impl serde::Serialize for Chord {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.token())
    }
}

impl<'de> serde::Deserialize<'de> for Chord {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let token = String::deserialize(d)?;
        Self::from_token(&token)
            .ok_or_else(|| serde::de::Error::custom(format!("неизвестный аккорд хоткея: {token}")))
    }
}

/// Контекст действия: где оно диспатчится.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionContext {
    /// Только вне Play (редакторские команды).
    Editor,
    /// Только в Play (пауза симуляции/шаг кадра — в редакторе не работают).
    Play,
    /// В обоих (Play-тоггл, видимость UI).
    Both,
}

/// Редакторское действие — единица ребиндимой карты хоткеев. 1:1 с бывшими
/// match-руками app/hotkeys.rs (Ctrl-команды, viewport-клавиши, закладки
/// камеры, Play-клавиши, полёт) и воронками app.rs (WASD-полёт, F-фокус,
/// Ctrl+колесо кисти). Обработчики — App::run_editor_action (app/hotkeys.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditorAction {
    SaveScene,
    LoadScene,
    LoadSceneAdditive,
    NewScene,
    Undo,
    Redo,
    Copy,
    Paste,
    Duplicate,
    DeleteSelected,
    ToggleUi,
    ToggleFullscreen,
    ToggleConsole,
    ToggleContentBrowser,
    ToggleOutliner,
    ToggleDetails,
    ToggleRenderGraph,
    ToggleShaderGraph,
    ToggleAudioMixer,
    TogglePlayCamera,
    ToggleRibbon,
    GizmoMulti,
    GizmoMove,
    GizmoRotate,
    GizmoScale,
    GizmoToggleLocal,
    ToolBrush,
    ToolScatter,
    ManualPhoto,
    PhotoSeries,
    AnimPause,
    FocusSelection,
    CameraSpeedPreset(usize),
    CameraAscend,
    CameraDescend,
    CameraForward,
    CameraLeft,
    CameraBack,
    CameraRight,
    CameraShiftUp,
    CameraShiftDown,
    CameraShiftLeft,
    CameraShiftRight,
    BookmarkSave(usize),
    BookmarkRestore(usize),
    TogglePlay,
    SimPause,
    StepFrame,
    BrushRadiusDec,
    BrushRadiusInc,
}

/// Описание действия в реестре: имя (ключ ребинда в YAML), группа и
/// подпись для окна «Настройки», контекст, held-семантика.
pub struct ActionSpec {
    pub action: EditorAction,
    pub name: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub context: ActionContext,
    /// Held-семантика (полёт камеры): не edge-диспатч, а спрос в held-сете
    /// на каждом кадре. Held-аккорд может совпадать с edge-аккордом другого
    /// действия (W = гизмо Move при нажатии + камера вперёд пока зажата).
    pub held: bool,
}

const G_FILE: &str = "Файл";
const G_EDIT: &str = "Правка";
const G_VIEW: &str = "Вид";
const G_TOOLS: &str = "Инструменты";
const G_CAMERA: &str = "Камера";
const G_PLAY: &str = "Play";

/// Реестр действий: фиксированный порядок = детерминированная
/// диспетчеризация (первый матч; UI подсвечивает конфликты).
pub fn registry() -> &'static [ActionSpec] {
    static REG: OnceLock<Vec<ActionSpec>> = OnceLock::new();
    REG.get_or_init(|| {
        let mut v = vec![
            spec(
                EditorAction::SaveScene,
                "save_scene",
                G_FILE,
                "Сохранить сцену",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::LoadScene,
                "load_scene",
                G_FILE,
                "Открыть сцену",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::LoadSceneAdditive,
                "load_scene_additive",
                G_FILE,
                "Открыть сцену аддитивно",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::NewScene,
                "new_scene",
                G_FILE,
                "Новая сцена",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::Undo,
                "undo",
                G_EDIT,
                "Отменить",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::Redo,
                "redo",
                G_EDIT,
                "Повторить",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::Copy,
                "copy",
                G_EDIT,
                "Копировать",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::Paste,
                "paste",
                G_EDIT,
                "Вставить",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::Duplicate,
                "duplicate",
                G_EDIT,
                "Дублировать",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::DeleteSelected,
                "delete_selected",
                G_EDIT,
                "Удалить выделенное",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToggleUi,
                "toggle_ui",
                G_VIEW,
                "Панели редактора",
                ActionContext::Both,
                false,
            ),
            spec(
                EditorAction::ToggleFullscreen,
                "toggle_fullscreen",
                G_VIEW,
                "Полный экран (переключение)",
                ActionContext::Both,
                false,
            ),
            spec(
                EditorAction::ToggleRibbon,
                "toggle_ribbon",
                G_VIEW,
                "Сворачивание ленты",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToggleConsole,
                "toggle_console",
                G_VIEW,
                "Консоль",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToggleContentBrowser,
                "toggle_content_browser",
                G_VIEW,
                "Браузер ассетов",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToggleOutliner,
                "toggle_outliner",
                G_VIEW,
                "Иерархия",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToggleDetails,
                "toggle_details",
                G_VIEW,
                "Параметры",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToggleRenderGraph,
                "toggle_render_graph",
                G_VIEW,
                "Конвейер",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToggleShaderGraph,
                "toggle_shader_graph",
                G_VIEW,
                "Шейдер-граф",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToggleAudioMixer,
                "toggle_audio_mixer",
                G_VIEW,
                "Микшер",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::TogglePlayCamera,
                "toggle_play_camera",
                G_VIEW,
                "Смотреть через камеру Play",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::GizmoMulti,
                "gizmo_multi",
                G_VIEW,
                "Гизмо: мульти",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::GizmoMove,
                "gizmo_move",
                G_VIEW,
                "Гизмо: перенос",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::GizmoRotate,
                "gizmo_rotate",
                G_VIEW,
                "Гизмо: поворот",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::GizmoScale,
                "gizmo_scale",
                G_VIEW,
                "Гизмо: масштаб",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::GizmoToggleLocal,
                "gizmo_toggle_local",
                G_VIEW,
                "Гизмо: локальные оси",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToolBrush,
                "tool_brush",
                G_TOOLS,
                "Инструмент «Кисть»",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ToolScatter,
                "tool_scatter",
                G_TOOLS,
                "Инструмент «Расселение»",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::ManualPhoto,
                "manual_photo",
                G_TOOLS,
                "Ручное фото",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::PhotoSeries,
                "photo_series",
                G_TOOLS,
                "Фото-серия",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::AnimPause,
                "anim_pause",
                G_TOOLS,
                "Пауза анимаций",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::BrushRadiusDec,
                "brush_radius_dec",
                G_TOOLS,
                "Радиус кисти −",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::BrushRadiusInc,
                "brush_radius_inc",
                G_TOOLS,
                "Радиус кисти +",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::FocusSelection,
                "focus_selection",
                G_CAMERA,
                "Фокус на выделенном",
                ActionContext::Editor,
                false,
            ),
            spec(EditorAction::CameraAscend, "camera_ascend", G_CAMERA, "Полёт: вверх (ПКМ)", ActionContext::Editor, true),
            spec(EditorAction::CameraDescend, "camera_descend", G_CAMERA, "Полёт: вниз (ПКМ)", ActionContext::Editor, true),
            spec(EditorAction::CameraSpeedPreset(0), "camera_speed_1", G_CAMERA, "Скорость: пресет 1", ActionContext::Editor, false),
            spec(EditorAction::CameraSpeedPreset(1), "camera_speed_2", G_CAMERA, "Скорость: пресет 2", ActionContext::Editor, false),
            spec(EditorAction::CameraSpeedPreset(2), "camera_speed_3", G_CAMERA, "Скорость: пресет 3", ActionContext::Editor, false),
            spec(
                EditorAction::CameraForward,
                "camera_forward",
                G_CAMERA,
                "Камера: вперёд (удерж.)",
                ActionContext::Editor,
                true,
            ),
            spec(
                EditorAction::CameraLeft,
                "camera_left",
                G_CAMERA,
                "Камера: влево (удерж.)",
                ActionContext::Editor,
                true,
            ),
            spec(
                EditorAction::CameraBack,
                "camera_back",
                G_CAMERA,
                "Камера: назад (удерж.)",
                ActionContext::Editor,
                true,
            ),
            spec(
                EditorAction::CameraRight,
                "camera_right",
                G_CAMERA,
                "Камера: вправо (удерж.)",
                ActionContext::Editor,
                true,
            ),
            spec(
                EditorAction::CameraShiftUp,
                "camera_shift_up",
                G_CAMERA,
                "Сдвиг камеры вверх",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::CameraShiftDown,
                "camera_shift_down",
                G_CAMERA,
                "Сдвиг камеры вниз",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::CameraShiftLeft,
                "camera_shift_left",
                G_CAMERA,
                "Сдвиг камеры влево",
                ActionContext::Editor,
                false,
            ),
            spec(
                EditorAction::CameraShiftRight,
                "camera_shift_right",
                G_CAMERA,
                "Сдвиг камеры вправо",
                ActionContext::Editor,
                false,
            ),
        ];
        let digits = [
            (0usize, KeyCode::Digit1),
            (1, KeyCode::Digit2),
            (2, KeyCode::Digit3),
            (3, KeyCode::Digit4),
            (4, KeyCode::Digit5),
            (5, KeyCode::Digit6),
            (6, KeyCode::Digit7),
            (7, KeyCode::Digit8),
            (8, KeyCode::Digit9),
        ];
        for (slot, _) in digits {
            v.push(ActionSpec {
                action: EditorAction::BookmarkSave(slot),
                name: Box::leak(format!("bookmark_save_{}", slot + 1).into_boxed_str()),
                group: G_CAMERA,
                label: Box::leak(
                    format!("Закладка камеры: сохранить {}", slot + 1).into_boxed_str(),
                ),
                context: ActionContext::Editor,
                held: false,
            });
            v.push(ActionSpec {
                action: EditorAction::BookmarkRestore(slot),
                name: Box::leak(format!("bookmark_restore_{}", slot + 1).into_boxed_str()),
                group: G_CAMERA,
                label: Box::leak(format!("Закладка камеры: вернуть {}", slot + 1).into_boxed_str()),
                context: ActionContext::Editor,
                held: false,
            });
        }
        // Play — последняя группа: опорные подписи стража видимости
        // берутся снизу списка.
        v.push(spec(
            EditorAction::TogglePlay,
            "toggle_play",
            G_PLAY,
            "Play (старт/стоп)",
            ActionContext::Both,
            false,
        ));
        v.push(spec(
            EditorAction::SimPause,
            "sim_pause",
            G_PLAY,
            "Пауза симуляции",
            ActionContext::Play,
            false,
        ));
        v.push(spec(
            EditorAction::StepFrame,
            "step_frame",
            G_PLAY,
            "Шаг кадра",
            ActionContext::Play,
            false,
        ));
        v
    })
}

fn spec(
    action: EditorAction,
    name: &'static str,
    group: &'static str,
    label: &'static str,
    context: ActionContext,
    held: bool,
) -> ActionSpec {
    ActionSpec {
        action,
        name,
        group,
        label,
        context,
        held,
    }
}

/// Дефолтная карта: точный перенос бывших match-рук hotkeys.rs/app.rs.
pub fn default_chords() -> &'static BTreeMap<&'static str, Vec<Chord>> {
    static MAP: OnceLock<BTreeMap<&'static str, Vec<Chord>>> = OnceLock::new();
    MAP.get_or_init(|| {
        let k = Chord::key;
        fn put(m: &mut BTreeMap<&'static str, Vec<Chord>>, name: &'static str, chords: Vec<Chord>) {
            m.insert(name, chords);
        }
        let mut m = BTreeMap::new();
        put(
            &mut m,
            "save_scene",
            vec![k(KeyCode::KeyS, true, false, false)],
        );
        put(
            &mut m,
            "load_scene",
            vec![k(KeyCode::KeyO, true, false, false)],
        );
        put(
            &mut m,
            "load_scene_additive",
            vec![k(KeyCode::KeyO, true, true, false)],
        );
        put(
            &mut m,
            "new_scene",
            vec![k(KeyCode::KeyN, true, false, false)],
        );
        put(&mut m, "undo", vec![k(KeyCode::KeyZ, true, false, false)]);
        put(&mut m, "redo", vec![k(KeyCode::KeyY, true, false, false)]);
        put(&mut m, "copy", vec![k(KeyCode::KeyC, true, false, false)]);
        put(&mut m, "paste", vec![k(KeyCode::KeyV, true, false, false)]);
        put(
            &mut m,
            "duplicate",
            vec![k(KeyCode::KeyD, true, false, false)],
        );
        put(
            &mut m,
            "delete_selected",
            vec![k(KeyCode::Delete, false, false, false)],
        );
        put(
            &mut m,
            "toggle_ui",
            vec![k(KeyCode::F1, false, false, false)],
        );
        put(
            &mut m,
            "toggle_fullscreen",
            vec![k(KeyCode::Enter, false, false, true)],
        );
        put(
            &mut m,
            "toggle_ribbon",
            vec![k(KeyCode::F1, true, false, false)],
        );
        put(
            &mut m,
            "toggle_console",
            vec![k(KeyCode::Backquote, true, false, false)],
        );
        put(
            &mut m,
            "toggle_content_browser",
            vec![k(KeyCode::KeyB, true, false, false)],
        );
        put(
            &mut m,
            "toggle_outliner",
            vec![k(KeyCode::KeyH, true, false, false)],
        );
        put(
            &mut m,
            "toggle_details",
            vec![k(KeyCode::KeyI, true, false, false)],
        );
        put(
            &mut m,
            "toggle_render_graph",
            vec![k(KeyCode::KeyR, true, false, false)],
        );
        put(
            &mut m,
            "toggle_shader_graph",
            vec![k(KeyCode::KeyG, true, false, false)],
        );
        put(
            &mut m,
            "toggle_audio_mixer",
            vec![k(KeyCode::KeyM, true, false, false)],
        );
        put(
            &mut m,
            "toggle_play_camera",
            vec![k(KeyCode::KeyE, true, false, false)],
        );
        put(
            &mut m,
            "gizmo_multi",
            vec![k(KeyCode::KeyQ, false, false, false)],
        );
        put(
            &mut m,
            "gizmo_move",
            vec![k(KeyCode::KeyW, false, false, false)],
        );
        put(
            &mut m,
            "gizmo_rotate",
            vec![k(KeyCode::KeyE, false, false, false)],
        );
        put(
            &mut m,
            "gizmo_scale",
            vec![k(KeyCode::KeyR, false, false, false)],
        );
        put(
            &mut m,
            "gizmo_toggle_local",
            vec![k(KeyCode::KeyX, false, false, false)],
        );
        put(
            &mut m,
            "tool_brush",
            vec![k(KeyCode::KeyP, false, false, false)],
        );
        put(
            &mut m,
            "manual_photo",
            vec![k(KeyCode::KeyP, false, true, false)],
        );
        put(
            &mut m,
            "tool_scatter",
            vec![k(KeyCode::KeyG, false, false, false)],
        );
        put(
            &mut m,
            "photo_series",
            vec![k(KeyCode::KeyT, false, false, false)],
        );
        put(
            &mut m,
            "anim_pause",
            vec![k(KeyCode::Space, false, false, false)],
        );
        put(
            &mut m,
            "brush_radius_dec",
            vec![Chord::wheel(true, true, false, false)],
        );
        put(
            &mut m,
            "brush_radius_inc",
            vec![Chord::wheel(false, true, false, false)],
        );
        put(
            &mut m,
            "focus_selection",
            vec![k(KeyCode::KeyF, false, false, false)],
        );
        put(&mut m, "camera_ascend", vec![k(KeyCode::KeyE, false, false, false)]);
        put(&mut m, "camera_descend", vec![k(KeyCode::KeyQ, false, false, false)]);
        put(&mut m, "camera_speed_1", vec![k(KeyCode::Digit1, true, false, true)]);
        put(&mut m, "camera_speed_2", vec![k(KeyCode::Digit2, true, false, true)]);
        put(&mut m, "camera_speed_3", vec![k(KeyCode::Digit3, true, false, true)]);
        put(
            &mut m,
            "camera_forward",
            vec![k(KeyCode::KeyW, false, false, false)],
        );
        put(
            &mut m,
            "camera_left",
            vec![k(KeyCode::KeyA, false, false, false)],
        );
        put(
            &mut m,
            "camera_back",
            vec![k(KeyCode::KeyS, false, false, false)],
        );
        put(
            &mut m,
            "camera_right",
            vec![k(KeyCode::KeyD, false, false, false)],
        );
        put(
            &mut m,
            "camera_shift_up",
            vec![k(KeyCode::ArrowUp, false, false, false)],
        );
        put(
            &mut m,
            "camera_shift_down",
            vec![k(KeyCode::ArrowDown, false, false, false)],
        );
        put(
            &mut m,
            "camera_shift_left",
            vec![k(KeyCode::ArrowLeft, false, false, false)],
        );
        put(
            &mut m,
            "camera_shift_right",
            vec![k(KeyCode::ArrowRight, false, false, false)],
        );
        put(
            &mut m,
            "toggle_play",
            vec![k(KeyCode::F5, false, false, false)],
        );
        put(
            &mut m,
            "sim_pause",
            vec![k(KeyCode::F6, false, false, false)],
        );
        put(
            &mut m,
            "step_frame",
            vec![k(KeyCode::F10, false, false, false)],
        );
        let digits = [
            (0usize, KeyCode::Digit1),
            (1, KeyCode::Digit2),
            (2, KeyCode::Digit3),
            (3, KeyCode::Digit4),
            (4, KeyCode::Digit5),
            (5, KeyCode::Digit6),
            (6, KeyCode::Digit7),
            (7, KeyCode::Digit8),
            (8, KeyCode::Digit9),
        ];
        for (slot, code) in digits {
            let name: &'static str = registry()
                .iter()
                .find(|s| s.action == EditorAction::BookmarkSave(slot))
                .map(|s| s.name)
                .unwrap_or("bookmark_save_1");
            put(&mut m, name, vec![k(code, true, false, false)]);
            let name: &'static str = registry()
                .iter()
                .find(|s| s.action == EditorAction::BookmarkRestore(slot))
                .map(|s| s.name)
                .unwrap_or("bookmark_restore_1");
            put(&mut m, name, vec![k(code, false, false, false)]);
        }
        m
    })
}

/// Тип per-user ребиндов: имя действия → его аккорды. Пустой список =
/// действие отвязано; отсутствие ключа = дефолт.
pub type Rebinds = BTreeMap<String, Vec<Chord>>;

/// Эффективные аккорды действия: ребинд из сессии, иначе дефолт.
/// rebinds = None — режим плеера (редакторской сессии нет): голые дефолты.
pub fn effective_chords(name: &str, rebinds: Option<&Rebinds>) -> Vec<Chord> {
    effective_chord_slice(name, rebinds).to_vec()
}

/// Frame-time polling must not clone six binding vectors on each mouse-look frame.
pub(crate) fn effective_chord_slice<'a>(name: &str, rebinds: Option<&'a Rebinds>) -> &'a [Chord] {
    rebinds.and_then(|m| m.get(name)).or_else(|| default_chords().get(name))
        .map(Vec::as_slice).unwrap_or_default()
}

/// Первое edge-действие, привязанное к аккорду (порядок реестра).
/// Held-действия пропускаются (они спрашиваются через held-сет).
pub fn match_action(
    chord: Chord,
    rebinds: Option<&Rebinds>,
    playing: bool,
) -> Option<EditorAction> {
    for s in registry() {
        if s.held {
            continue;
        }
        let active = match s.context {
            ActionContext::Both => true,
            ActionContext::Play => playing,
            ActionContext::Editor => !playing,
        };
        if active && effective_chords(s.name, rebinds).contains(&chord) {
            return Some(s.action);
        }
    }
    None
}

/// Аккорды, привязанные к нескольким edge-действиям одного контекста —
/// для красной подсветки конфликтов в окне «Настройки». Held-аккорды не
/// считаются: W у гизмо и у камеры-вперёд — штатная пара, не конфликт.
pub fn conflicts(rebinds: Option<&Rebinds>) -> std::collections::HashSet<Chord> {
    // Аккорд → имя действия-владельца. Конфликт = аккорд у двух РАЗНЫХ
    // edge-действий в одном контексте. Both-действие проходит оба контекста,
    // но с одним именем — само с собой не конфликтует.
    let mut owner: std::collections::HashMap<Chord, &str> = std::collections::HashMap::new();
    let mut out = std::collections::HashSet::new();
    for s in registry() {
        if s.held {
            continue;
        }
        for playing in [false, true] {
            let active = match s.context {
                ActionContext::Both => true,
                ActionContext::Play => playing,
                ActionContext::Editor => !playing,
            };
            if !active {
                continue;
            }
            for ch in effective_chords(s.name, rebinds) {
                match owner.get(&ch) {
                    Some(prev) if *prev != s.name => {
                        out.insert(ch);
                    }
                    Some(_) => {}
                    None => {
                        owner.insert(ch, s.name);
                    }
                }
            }
        }
    }
    out
}

/// Цель захвата аккорда окном «Настройки» (как input_window::CaptureTarget,
/// но пишет в session.hotkey_rebinds).
#[derive(Clone, PartialEq, Debug)]
pub struct HotkeyCaptureTarget {
    pub action: String,
    /// Заменяемый индекс в списке аккордов; None — добавить в конец.
    pub replace: Option<usize>,
}

impl HotkeyCaptureTarget {
    /// Заглушка для `take()` на пустом Option: apply_capture её игнорирует.
    pub fn cancel() -> Self {
        Self {
            action: String::new(),
            replace: None,
        }
    }
}

/// Применить захваченный аккорд: в рабочую копию ребиндов сессии.
/// Совпал с дефолтом — запись снимаем (нормализация: YAML хранит только
/// отличия от дефолта, как у input_overrides).
pub fn apply_capture(
    session: &mut crate::editor::EditorSession,
    target: HotkeyCaptureTarget,
    chord: Chord,
) {
    let name = target.action;
    if name.is_empty() {
        return;
    }
    let mut next = effective_chords(&name, Some(&session.hotkey_rebinds));
    match target.replace {
        Some(i) if i < next.len() => next[i] = chord,
        _ => next.push(chord),
    }
    let is_default = default_chords()
        .get(name.as_str())
        .map(|d| *d == next)
        .unwrap_or(false);
    if is_default {
        session.hotkey_rebinds.remove(&name);
    } else {
        session.hotkey_rebinds.insert(name, next);
    }
}

/// Что перезаписывает захват: удобная обёртка для веток input_capture_*.
pub fn apply_binding_capture(
    session: &mut crate::editor::EditorSession,
    target: HotkeyCaptureTarget,
    binding: Binding,
    ctrl: bool,
    shift: bool,
    alt: bool,
) {
    if let Some(chord) = Chord::new(binding, ctrl, shift, alt) {
        apply_capture(session, target, chord);
    }
}

enum PendingEdit {
    Set(String, Vec<Chord>),
    Reset(String),
}

/// Секция «Горячие клавиши» окна «Настройки»: поиск, группы, чипы аккордов
/// (по образцу rebind-режима окна «Ввод»). Клик по чипу/«+» — захват
/// следующего аккорда (app.rs input_capture_*); ✕ — убрать аккорд,
/// ↺ — сброс к дефолту, ● — действие ребинджено. Красный чип — конфликт:
/// аккорд у нескольких edge-действий одного контекста, побеждает первое
/// по списку. Правки пишутся сразу в рабочую копию сессии — на диск
/// сливает sync_settings при выходе.
pub fn settings_section_ui(ui: &mut egui::Ui, session: &mut crate::editor::EditorSession) {
    let rebinds = session.hotkey_rebinds.clone();
    let conflicts = conflicts(Some(&rebinds));
    ui.add(egui::TextEdit::singleline(&mut session.hotkey_filter).hint_text("Поиск действия…"));
    if session.hotkey_capture.is_some() {
        ui.colored_label(
            crate::theme::STATUS_WARN,
            "Нажмите клавишу, кнопку мыши или поверните колесо… (Esc — отмена)",
        );
    }
    let filter = session.hotkey_filter.trim().to_lowercase();
    let mut last_group = "";
    let mut pending: Option<PendingEdit> = None;
    for spec in registry() {
        if !filter.is_empty()
            && !spec.label.to_lowercase().contains(&filter)
            && !spec.name.contains(filter.as_str())
        {
            continue;
        }
        if spec.group != last_group {
            if !last_group.is_empty() {
                ui.separator();
            }
            ui.strong(spec.group);
            last_group = spec.group;
        }
        ui.horizontal_wrapped(|ui| {
            let overridden = session.hotkey_rebinds.contains_key(spec.name);
            ui.label(spec.label);
            if overridden {
                ui.colored_label(crate::theme::STATUS_WARN, "●");
            }
            let chords = effective_chords(spec.name, Some(&rebinds));
            for (i, ch) in chords.iter().enumerate() {
                let conflict = conflicts.contains(ch);
                let text = if conflict {
                    egui::RichText::new(ch.label()).color(crate::theme::STATUS_ERROR)
                } else {
                    egui::RichText::new(ch.label())
                };
                let hover = if conflict {
                    "Конфликт: аккорд у нескольких действий — сработает первое по списку"
                } else {
                    "Клик — заменить (захват клавиши)"
                };
                if ui
                    .selectable_label(false, text)
                    .on_hover_text(hover)
                    .clicked()
                {
                    session.hotkey_capture = Some(HotkeyCaptureTarget {
                        action: spec.name.to_string(),
                        replace: Some(i),
                    });
                }
                if ui.button("✕").on_hover_text("Убрать аккорд").clicked() {
                    let mut next = chords.clone();
                    next.remove(i);
                    pending = Some(PendingEdit::Set(spec.name.to_string(), next));
                }
            }
            if ui
                .button("+")
                .on_hover_text("Добавить аккорд (захват клавиши)")
                .clicked()
            {
                session.hotkey_capture = Some(HotkeyCaptureTarget {
                    action: spec.name.to_string(),
                    replace: None,
                });
            }
            if overridden && ui.button("↺").on_hover_text("Сбросить к дефолту").clicked()
            {
                pending = Some(PendingEdit::Reset(spec.name.to_string()));
            }
        });
    }
    match pending {
        Some(PendingEdit::Set(name, next)) => {
            let is_default = default_chords()
                .get(name.as_str())
                .map(|d| *d == next)
                .unwrap_or(false);
            // Совпало с дефолтом — не храним (нормализация, как apply_capture).
            if is_default {
                session.hotkey_rebinds.remove(&name);
            } else {
                session.hotkey_rebinds.insert(name, next);
            }
        }
        Some(PendingEdit::Reset(name)) => {
            session.hotkey_rebinds.remove(&name);
        }
        None => {}
    }
    ui.add_space(4.0);
    ui.small("● — ребинд от дефолта. Клик по аккорду — заменить, + добавить, ✕ убрать, ↺ дефолт.");
    ui.small("Красный аккорд — конфликт: сработает первое действие по списку.");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rebind(pairs: &[(&str, Vec<Chord>)]) -> Rebinds {
        pairs
            .iter()
            .map(|(n, c)| (n.to_string(), c.clone()))
            .collect()
    }

    #[test]
    fn chord_token_round_trip() {
        for ch in [
            Chord::key(KeyCode::KeyS, true, false, false),
            Chord::key(KeyCode::KeyO, true, true, false),
            Chord::key(KeyCode::F10, false, false, false),
            Chord::wheel(true, true, false, false),
            Chord::mouse(MouseButton::Back, false, true, true),
            Chord::key(KeyCode::Delete, false, false, false),
        ] {
            let token = ch.token();
            let back = Chord::from_token(&token).unwrap_or_else(|| panic!("разбор «{token}»"));
            assert_eq!(back, ch, "round-trip «{token}»");
        }
        // Порядок модификаторов канонический: Shift+Ctrl+KeyS == Ctrl+Shift+KeyS.
        let shuffled = Chord::from_token("Shift+Ctrl+KeyS").unwrap();
        assert_eq!(shuffled, Chord::key(KeyCode::KeyS, true, true, false));
        // Мусор не парсится.
        assert!(Chord::from_token("Ctrl+Ctrl+KeyS").is_none());
        assert!(Chord::from_token("Win+KeyS").is_none());
        assert!(Chord::from_token("Ctrl+").is_none());
        // Геймпад в аккордах не поддерживаем.
        assert!(Chord::from_token("PadSouth").is_none());
        assert!(Chord::new(Binding::Pad(gilrs::Button::South), false, false, false).is_none());
    }

    #[test]
    fn default_map_covers_registry_without_edge_conflicts() {
        for s in registry() {
            let chords = default_chords().get(s.name).cloned().unwrap_or_default();
            assert!(
                !chords.is_empty(),
                "у действия «{}» нет дефолтного аккорда",
                s.name
            );
        }
        // Дубль = один аккорд у двух edge-действий В ОДНОМ контексте.
        // Проверка посментно: Both-действия легально живут в обоих.
        for ctx in [false, true] {
            let mut seen: std::collections::HashSet<Chord> = std::collections::HashSet::new();
            for s in registry() {
                if s.held {
                    continue;
                }
                let active = match s.context {
                    ActionContext::Both => true,
                    ActionContext::Play => ctx,
                    ActionContext::Editor => !ctx,
                };
                if !active {
                    continue;
                }
                for ch in default_chords().get(s.name).cloned().unwrap_or_default() {
                    assert!(
                        seen.insert(ch),
                        "дубль аккорда {ch:?} у «{}» (контекст playing={ctx})",
                        s.name
                    );
                }
            }
        }
    }

    #[test]
    fn match_respects_modifiers_and_context() {
        let none = None::<&Rebinds>;
        // Exact-match: Ctrl+S ≠ S, Ctrl+Shift+O ≠ Ctrl+O.
        assert_eq!(
            match_action(Chord::key(KeyCode::KeyS, true, false, false), none, false),
            Some(EditorAction::SaveScene)
        );
        assert_eq!(
            match_action(Chord::key(KeyCode::KeyS, false, false, false), none, false),
            None
        );
        assert_eq!(
            match_action(Chord::key(KeyCode::KeyO, true, true, false), none, false),
            Some(EditorAction::LoadSceneAdditive)
        );
        // Контексты: пауза симуляции только в Play, сохранение сцены — только вне.
        assert_eq!(
            match_action(Chord::key(KeyCode::F6, false, false, false), none, true),
            Some(EditorAction::SimPause)
        );
        assert_eq!(
            match_action(Chord::key(KeyCode::F6, false, false, false), none, false),
            None
        );
        assert_eq!(
            match_action(Chord::key(KeyCode::KeyS, true, false, false), none, true),
            None
        );
        // Both: F1 в обоих, F5 в обоих.
        assert_eq!(
            match_action(Chord::key(KeyCode::F5, false, false, false), none, false),
            Some(EditorAction::TogglePlay)
        );
        assert_eq!(
            match_action(Chord::key(KeyCode::F5, false, false, false), none, true),
            Some(EditorAction::TogglePlay)
        );
        // Held не матчится edge-диспатчем (W = гизмо, камера — через held-сет).
        assert_eq!(
            match_action(Chord::key(KeyCode::KeyW, false, false, false), none, false),
            Some(EditorAction::GizmoMove)
        );
        // Колесо: Ctrl+WheelUp = радиус кисти −.
        assert_eq!(
            match_action(Chord::wheel(true, true, false, false), none, false),
            Some(EditorAction::BrushRadiusDec)
        );
        // Закладки: Ctrl+3 сохранить, 3 вернуть.
        assert_eq!(
            match_action(Chord::key(KeyCode::Digit3, true, false, false), none, false),
            Some(EditorAction::BookmarkSave(2))
        );
        assert_eq!(
            match_action(
                Chord::key(KeyCode::Digit3, false, false, false),
                none,
                false
            ),
            Some(EditorAction::BookmarkRestore(2))
        );
    }

    #[test]
    fn rebind_overrides_and_unbinds() {
        let r = rebind(&[(
            "save_scene",
            vec![Chord::key(KeyCode::KeyQ, true, true, false)],
        )]);
        assert_eq!(
            match_action(
                Chord::key(KeyCode::KeyQ, true, true, false),
                Some(&r),
                false
            ),
            Some(EditorAction::SaveScene)
        );
        // Старый дефолтный аккорд больше не работает.
        assert_eq!(
            match_action(
                Chord::key(KeyCode::KeyS, true, false, false),
                Some(&r),
                false
            ),
            None
        );
        // Пустой список = отвязано.
        let r = rebind(&[("save_scene", vec![])]);
        assert_eq!(
            match_action(
                Chord::key(KeyCode::KeyS, true, false, false),
                Some(&r),
                false
            ),
            None
        );
        // Неизвестное имя — игнор (дефолт).
        let r = rebind(&[("nope", vec![Chord::key(KeyCode::KeyS, true, false, false)])]);
        assert_eq!(
            match_action(
                Chord::key(KeyCode::KeyS, true, false, false),
                Some(&r),
                false
            ),
            Some(EditorAction::SaveScene)
        );
    }

    #[test]
    fn conflicts_flags_duplicates() {
        // Дефолты чисты.
        assert!(conflicts(None).is_empty());
        // Ребинд save_scene на аккорд undo → конфликт.
        let r = rebind(&[(
            "save_scene",
            vec![Chord::key(KeyCode::KeyZ, true, false, false)],
        )]);
        let c = conflicts(Some(&r));
        assert!(c.contains(&Chord::key(KeyCode::KeyZ, true, false, false)));
        // W у камеры (held) и у гизмо (edge) — не конфликт.
        assert!(!conflicts(None).contains(&Chord::key(KeyCode::KeyW, false, false, false)));
    }

    #[test]
    fn apply_capture_writes_and_normalizes() {
        let mut session = crate::editor::test_session();
        // Замена дефолтного Ctrl+S на Ctrl+Alt+Q.
        apply_capture(
            &mut session,
            HotkeyCaptureTarget {
                action: "save_scene".into(),
                replace: Some(0),
            },
            Chord::key(KeyCode::KeyQ, true, false, true),
        );
        assert_eq!(
            effective_chords("save_scene", Some(&session.hotkey_rebinds)),
            vec![Chord::key(KeyCode::KeyQ, true, false, true)]
        );
        // ↺: вернули Ctrl+S — запись должна исчезнуть (нормализация к дефолту).
        apply_capture(
            &mut session,
            HotkeyCaptureTarget {
                action: "save_scene".into(),
                replace: Some(0),
            },
            Chord::key(KeyCode::KeyS, true, false, false),
        );
        assert!(!session.hotkey_rebinds.contains_key("save_scene"));
        // Добавление второго аккорда (replace: None).
        apply_capture(
            &mut session,
            HotkeyCaptureTarget {
                action: "save_scene".into(),
                replace: None,
            },
            Chord::key(KeyCode::KeyQ, true, false, true),
        );
        assert_eq!(
            effective_chords("save_scene", Some(&session.hotkey_rebinds)).len(),
            2
        );
        // Пустая цель (заглушка cancel) — no-op.
        apply_capture(
            &mut session,
            HotkeyCaptureTarget::cancel(),
            Chord::key(KeyCode::KeyQ, false, false, false),
        );
        assert_eq!(
            effective_chords("save_scene", Some(&session.hotkey_rebinds)).len(),
            2
        );
    }

    #[test]
    fn settings_yaml_round_trip_with_rebinds() {
        let mut s = crate::editor_settings::EditorSettings::default();
        s.hotkeys = rebind(&[(
            "save_scene",
            vec![Chord::key(KeyCode::KeyQ, true, false, true)],
        )]);
        let yaml = serde_yaml_ng::to_string(&s).unwrap();
        assert!(
            yaml.contains("Ctrl+Alt+KeyQ"),
            "аккорд компактной строкой: {yaml}"
        );
        let back: crate::editor_settings::EditorSettings = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(back, s, "round-trip настроек с ребиндами");
        // Старый файл без секции hotkeys грузится с пустыми ребиндами.
        let old: crate::editor_settings::EditorSettings = serde_yaml_ng::from_str("{}\n").unwrap();
        assert!(old.hotkeys.is_empty());
    }
}
