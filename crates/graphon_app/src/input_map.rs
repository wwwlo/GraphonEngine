//! Ассет карты ввода `.geim`: действия → привязки (клавиши/кнопки/колесо),
//! оси → пары привязок «плюс/минус». Активная карта проекта назначается в
//! project.gproj (`input_map`); поверх неё ложатся per-user оверрайды
//! ребиндинга ([`crate::input_overrides`]) — [`InputManager`] работает с
//! эффективной картой и собирает [`InputState`] за кадр.
//!
//! Формат нативный (файл = рантайм), каноническая запись — `to_geim_string`.
//! Имена действий — строки: старые ноды .geb (`action: jump`) читаются без
//! миграции.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use crate::input::{Binding, InputState};

/// Версия формата .geim (записывается в файл; чтение tolerate).
pub const GEIM_VERSION: u32 = 1;

fn geim_version() -> u32 {
    GEIM_VERSION
}

/// Ассет `.geim`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct InputMapAsset {
    #[serde(default = "geim_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<InputAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<InputAxis>,
}

/// Дискретное действие: зажато, пока зажата хотя бы одна привязка.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct InputAction {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<Binding>,
}

/// Ось: значение = (зажата ли любая «плюс») − (зажата ли любая «минус»).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct InputAxis {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub positive: Vec<Binding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub negative: Vec<Binding>,
}

impl InputMapAsset {
    /// Каноническая запись .geim (byte-stable диффы в git, как у .ges/.gecv).
    pub fn to_geim_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_geim_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }

    /// Действие по имени.
    pub fn action(&self, name: &str) -> Option<&InputAction> {
        self.actions.iter().find(|a| a.name == name)
    }

    pub fn axis(&self, name: &str) -> Option<&InputAxis> {
        self.axes.iter().find(|a| a.name == name)
    }

    /// Дефолтная карта: ровно тот маппинг, что был зашит в коде до карты
    /// ввода (input.rs/hotkeys.rs) — имена совпадают со старым enum
    /// GameAction, fps_controller.geb и fly-камера Play работают без правок.
    pub fn default_map() -> Self {
        Self {
            version: GEIM_VERSION,
            actions: vec![
                InputAction {
                    name: "jump".into(),
                    bindings: vec![Binding::Key(KeyCode::Space)],
                },
                InputAction {
                    name: "sprint".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::ShiftLeft),
                        Binding::Key(KeyCode::ShiftRight),
                    ],
                },
                InputAction {
                    name: "crouch".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::ControlLeft),
                        Binding::Key(KeyCode::ControlRight),
                    ],
                },
                InputAction {
                    name: "interact".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::KeyE),
                        Binding::Pad(gilrs::Button::West),
                    ],
                },
                InputAction {
                    name: "vehicle_exit".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::KeyF),
                        Binding::Pad(gilrs::Button::East),
                    ],
                },
                InputAction {
                    name: "vehicle_handbrake".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::Space),
                        Binding::Pad(gilrs::Button::South),
                    ],
                },
                InputAction {
                    name: "vehicle_shift_up".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::KeyR),
                        Binding::Pad(gilrs::Button::RightTrigger),
                    ],
                },
                InputAction {
                    name: "vehicle_shift_down".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::KeyQ),
                        Binding::Pad(gilrs::Button::LeftTrigger),
                    ],
                },
                InputAction {
                    name: "vehicle_toggle_awd".into(),
                    bindings: vec![Binding::Key(KeyCode::KeyZ)],
                },
                InputAction {
                    name: "vehicle_toggle_diff_lock".into(),
                    bindings: vec![Binding::Key(KeyCode::KeyX)],
                },
                InputAction {
                    name: "vehicle_toggle_parking_brake".into(),
                    bindings: vec![Binding::Key(KeyCode::KeyP)],
                },
                InputAction {
                    name: "vehicle_advanced".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::KeyM),
                        Binding::Pad(gilrs::Button::North),
                    ],
                },
                InputAction {
                    name: "vehicle_advanced_prev".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::ArrowUp),
                        Binding::Key(KeyCode::ArrowLeft),
                        Binding::Pad(gilrs::Button::DPadUp),
                        Binding::Pad(gilrs::Button::DPadLeft),
                    ],
                },
                InputAction {
                    name: "vehicle_advanced_next".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::ArrowDown),
                        Binding::Key(KeyCode::ArrowRight),
                        Binding::Pad(gilrs::Button::DPadDown),
                        Binding::Pad(gilrs::Button::DPadRight),
                    ],
                },
                InputAction {
                    name: "vehicle_advanced_accept".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::Enter),
                        Binding::Pad(gilrs::Button::South),
                    ],
                },
                InputAction {
                    name: "vehicle_advanced_cancel".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::Backspace),
                        Binding::Pad(gilrs::Button::East),
                    ],
                },
                // Режим осмотра: имена и привязки изменяются через .geim;
                // конкретный предмет может переназначить action в Inspect.gcs.
                InputAction {
                    name: "inspect_exit".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::Backspace),
                        Binding::Pad(gilrs::Button::East),
                    ],
                },
                InputAction {
                    name: "inspect_zoom_in".into(),
                    bindings: vec![Binding::WheelUp],
                },
                InputAction {
                    name: "inspect_zoom_out".into(),
                    bindings: vec![Binding::WheelDown],
                },
                InputAction {
                    name: "inspect_hotspot_next".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::ArrowRight),
                        Binding::Pad(gilrs::Button::DPadRight),
                    ],
                },
                InputAction {
                    name: "inspect_hotspot_prev".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::ArrowLeft),
                        Binding::Pad(gilrs::Button::DPadLeft),
                    ],
                },
                InputAction {
                    name: "inspect_hotspot_activate".into(),
                    bindings: vec![
                        Binding::Key(KeyCode::Enter),
                        Binding::Pad(gilrs::Button::South),
                    ],
                },
                InputAction {
                    name: "inspect_roll_left".into(),
                    bindings: vec![Binding::Key(KeyCode::KeyQ)],
                },
                InputAction {
                    name: "inspect_roll_right".into(),
                    bindings: vec![Binding::Key(KeyCode::KeyR)],
                },
                InputAction {
                    name: "fire".into(),
                    bindings: vec![Binding::Mouse(MouseButton::Left)],
                },
                InputAction {
                    name: "reload".into(),
                    bindings: vec![Binding::Key(KeyCode::KeyR)],
                },
                // Политика захвата курсора (docs/ui.md): первый Esc отпускает
                // мышь — графы узнают об этом через on-key/`pause`.
                InputAction {
                    name: "pause".into(),
                    bindings: vec![Binding::Key(KeyCode::Escape)],
                },
            ],
            axes: vec![
                InputAxis {
                    name: "move_forward".into(),
                    positive: vec![Binding::Key(KeyCode::KeyW)],
                    negative: vec![Binding::Key(KeyCode::KeyS)],
                },
                InputAxis {
                    name: "move_strafe".into(),
                    positive: vec![Binding::Key(KeyCode::KeyD)],
                    negative: vec![Binding::Key(KeyCode::KeyA)],
                },
                // Как раньше: Space − Ctrl (принимает Jump/Crouch по умолчанию).
                InputAxis {
                    name: "move_up".into(),
                    positive: vec![Binding::Key(KeyCode::Space)],
                    negative: vec![
                        Binding::Key(KeyCode::ControlLeft),
                        Binding::Key(KeyCode::ControlRight),
                    ],
                },
                InputAxis {
                    name: "vehicle_throttle".into(),
                    positive: vec![
                        Binding::Key(KeyCode::KeyW),
                        Binding::PadAxis(gilrs::Axis::RightZ),
                    ],
                    negative: vec![],
                },
                InputAxis {
                    name: "vehicle_brake".into(),
                    positive: vec![
                        Binding::Key(KeyCode::KeyS),
                        Binding::PadAxis(gilrs::Axis::LeftZ),
                    ],
                    negative: vec![],
                },
                InputAxis {
                    name: "vehicle_camera_orbit_x".into(),
                    positive: vec![
                        Binding::Key(KeyCode::KeyL),
                        Binding::PadAxis(gilrs::Axis::RightStickX),
                    ],
                    negative: vec![
                        Binding::Key(KeyCode::KeyJ),
                        Binding::PadAxis(gilrs::Axis::RightStickX),
                    ],
                },
                InputAxis {
                    name: "vehicle_camera_orbit_y".into(),
                    positive: vec![
                        Binding::Key(KeyCode::KeyI),
                        Binding::PadAxis(gilrs::Axis::RightStickY),
                    ],
                    negative: vec![
                        Binding::Key(KeyCode::KeyK),
                        Binding::PadAxis(gilrs::Axis::RightStickY),
                    ],
                },
                InputAxis {
                    name: "vehicle_steer".into(),
                    positive: vec![
                        Binding::Key(KeyCode::KeyD),
                        Binding::PadAxis(gilrs::Axis::LeftStickX),
                    ],
                    negative: vec![
                        Binding::Key(KeyCode::KeyA),
                        Binding::PadAxis(gilrs::Axis::LeftStickX),
                    ],
                },
            ],
        }
    }
}

/// Рантайм-менеджер ввода: держит эффективную карту (ассет + оверрайды),
/// следит за зажатыми привязками и собирает [`InputState`] снимком за кадр.
/// Живёт в App; тикает только в Play. Геймпад (волна 4.14): кнопки —
/// бинарно, оси (`PadAxis`) — аналогово с мёртвой зоной; ось в действии
/// держится по порогу 0.5 (триггер как «кнопка» без отдельной привязки).
pub struct InputManager {
    map: InputMapAsset,
    /// Зажатые привязки — источник истины для пересчёта действий/осей.
    held: HashSet<Binding>,
    /// Привязки колеса: импульс на кадр, отпускаются в `end_frame`.
    wheel_pulse: Vec<Binding>,
    /// Последние значения аналоговых осей геймпада (`PadAxis`), −1..1.
    analog: HashMap<Binding, f32>,
    state: InputState,
}

/// Мёртвая зона стиков (|v| ниже — ноль); ниже порога действия с
/// `PadAxis`-привязкой не считаются зажатыми.
const PAD_DEADZONE: f32 = 0.15;
const PAD_HELD_THRESHOLD: f32 = 0.5;

impl InputManager {
    pub fn new(map: InputMapAsset) -> Self {
        let mut m = Self {
            map,
            held: HashSet::new(),
            wheel_pulse: Vec::new(),
            analog: HashMap::new(),
            state: InputState::default(),
        };
        m.rebuild();
        m
    }

    /// Эффективная карта (ассет с наложенными оверрайдами).
    pub fn map(&self) -> &InputMapAsset {
        &self.map
    }

    /// Замена карты (смена назначения, реимпорт, rebuild оверрайдов):
    /// зажатости теряются, индекс слотов строится заново.
    pub fn set_map(&mut self, map: InputMapAsset) {
        self.map = map;
        self.rebuild();
    }

    /// Текущий снимок (в `play_update` уходит по ссылке).
    pub fn state(&self) -> &InputState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut InputState {
        &mut self.state
    }

    pub fn set_key(&mut self, code: KeyCode, pressed: bool) {
        self.apply(Binding::Key(code), pressed);
    }

    pub fn set_mouse(&mut self, button: MouseButton, pressed: bool) {
        self.apply(Binding::Mouse(button), pressed);
    }

    /// Кнопка геймпада — бинарно, как клавиша.
    pub fn set_pad_button(&mut self, b: gilrs::Button, pressed: bool) {
        self.apply(Binding::Pad(b), pressed);
    }

    /// Аналоговая ось геймпада (стик/триггер): запоминается сырым
    /// значением, мёртвая зона применяется на чтении. Отпускание кнопок-
    /// триггеров шлёт value 0 — отдельного снятия не нужно.
    pub fn set_pad_axis(&mut self, a: gilrs::Axis, v: f32) {
        self.analog.insert(Binding::PadAxis(a), v.clamp(-1.0, 1.0));
        self.recompute();
    }

    /// Шаг колеса: импульс — «нажатие» на этот кадр, отпускание делает
    /// `end_frame` (действие/ось тикают гранью ровно один кадр).
    pub fn wheel(&mut self, up: bool) {
        let b = if up {
            Binding::WheelUp
        } else {
            Binding::WheelDown
        };
        if !self.wheel_pulse.contains(&b) {
            self.wheel_pulse.push(b);
        }
        self.apply(b, true);
    }

    /// Сброс покадровых величин: грани, дельта мыши, импульсы колеса.
    pub fn end_frame(&mut self) {
        self.state.end_frame();
        for b in self.wheel_pulse.drain(..) {
            self.held.remove(&b);
        }
        self.recompute();
    }

    /// Полный сброс (потеря фокуса, выход из Play, отключение геймпада).
    pub fn release_all(&mut self) {
        self.held.clear();
        self.wheel_pulse.clear();
        self.analog.clear();
        self.state.release_all();
    }

    fn apply(&mut self, b: Binding, pressed: bool) {
        if pressed {
            self.held.insert(b);
        } else {
            self.held.remove(&b);
        }
        self.recompute();
    }

    /// Значение `PadAxis`-привязки с мёртвой зоной (0.0 внутри).
    fn analog_value(&self, b: &Binding) -> f32 {
        let v = self.analog.get(b).copied().unwrap_or(0.0);
        if v.abs() < PAD_DEADZONE {
            0.0
        } else {
            v
        }
    }

    /// Зажатость привязки: бинарные — по `held`, `PadAxis` — по порогу
    /// (триггер 0.6 — «зажато», 0.3 — уже нет).
    fn binding_held(&self, b: &Binding) -> bool {
        match b {
            Binding::PadAxis(_) => self.analog_value(b).abs() >= PAD_HELD_THRESHOLD,
            _ => self.held.contains(b),
        }
    }

    /// Пересчёт действий/осей от зажатых привязок + легаси-зеркала.
    /// Оси: вклад «плюс» = max по positive-привязкам, «минус» = max по
    /// negative; `PadAxis` вклад аналоговый (знаковый — в «плюс» идёт
    /// max(v,0), в «минус» max(−v,0)), бинарные — 1.0/0.0.
    fn recompute(&mut self) {
        for (i, act) in self.map.actions.iter().enumerate() {
            let held_now = act.bindings.iter().any(|b| self.binding_held(b));
            self.state.set_slot(i, held_now);
        }
        for ax in &self.map.axes {
            // Vehicle-specific deadzone/response is applied by the physics
            // controller in FixedPre, so preserve raw analog precision here.
            // Non-vehicle axes retain the legacy manager deadzone (0.15).
            let analog_axis = |binding: &Binding| {
                if ax.name.starts_with("vehicle_") {
                    self.analog.get(binding).copied().unwrap_or(0.0)
                } else {
                    self.analog_value(binding)
                }
            };
            let mut pos = 0.0f32;
            let mut neg = 0.0f32;
            for b in &ax.positive {
                let v = match b {
                    Binding::PadAxis(_) => analog_axis(b).max(0.0),
                    _ => {
                        if self.held.contains(b) {
                            1.0
                        } else {
                            0.0
                        }
                    }
                };
                pos = pos.max(v);
            }
            for b in &ax.negative {
                let v = match b {
                    Binding::PadAxis(_) => (-analog_axis(b)).max(0.0),
                    _ => {
                        if self.held.contains(b) {
                            1.0
                        } else {
                            0.0
                        }
                    }
                };
                neg = neg.max(v);
            }
            self.state.set_axis(&ax.name, (pos - neg).clamp(-1.0, 1.0));
        }
        self.state.move_forward = self.state.axis("move_forward");
        self.state.move_strafe = self.state.axis("move_strafe");
        self.state.move_up = self.state.axis("move_up");
    }

    /// Индекс слотов под новую карту.
    fn rebuild(&mut self) {
        let names: Vec<String> = self.map.actions.iter().map(|a| a.name.clone()).collect();
        self.state = InputState::with_actions(names);
        self.recompute();
    }
}

/// Оркестратор привязок ввода: чистый ассет карты + per-user оверрайды →
/// эффективная карта в менеджере. Живёт в App; окно «Ввод» мутирует
/// структуру целиком (правка ассета, ребиндинг — оба кончаются `sync`).
pub struct InputBindings {
    /// Активная карта из project.gproj: rel-путь от корня assets
    /// ("input/default.geim"). None — встроенный дефолт.
    map_rel: Option<String>,
    /// Чистый ассет (без оверрайдов); файл на диске — источник истины.
    asset: InputMapAsset,
    pub overrides: crate::input_overrides::InputOverrides,
    pub manager: InputManager,
    /// Принудительная пересборка (реимпорт вотчером).
    dirty: bool,
}

impl InputBindings {
    pub fn new() -> Self {
        let asset = InputMapAsset::default_map();
        let manager = InputManager::new(asset.clone());
        Self {
            map_rel: None,
            asset,
            overrides: crate::input_overrides::InputOverrides::load(),
            manager,
            dirty: false,
        }
    }

    pub fn map_rel(&self) -> Option<&str> {
        self.map_rel.as_deref()
    }

    /// Смена назначения из project.gproj: true — карта поменялась и будет
    /// перечитана при ближайшем `sync`.
    pub fn assign_if_changed(&mut self, rel: Option<&str>) -> bool {
        if self.map_rel.as_deref() == rel {
            return false;
        }
        self.map_rel = rel.map(str::to_string);
        self.dirty = true;
        true
    }

    pub fn request_sync(&mut self) {
        self.dirty = true;
    }

    pub fn needs_sync(&self) -> bool {
        self.dirty
    }

    /// Перечитать ассет с диска (если назначен) и пересобрать эффективную
    /// карту в менеджере. Битый/отсутствующий файл — предупреждение,
    /// прежний ассет живёт (как реимпорт кривых).
    pub fn sync(&mut self) {
        self.dirty = false;
        if let Some(rel) = self.map_rel.clone() {
            let path = format!("{}/{}", crate::content_browser::ROOT, rel);
            match std::fs::read_to_string(&path) {
                Ok(text) => match InputMapAsset::from_geim_str(&text) {
                    Ok(m) => self.asset = m,
                    Err(e) => log::warn!("карта ввода «{rel}»: парсинг: {e}"),
                },
                Err(e) => log::warn!("карта ввода «{rel}»: чтение: {e}"),
            }
        }
        let eff = match &self.map_rel {
            Some(rel) => self.overrides.apply(rel, &self.asset),
            None => self.asset.clone(),
        };
        self.manager.set_map(eff);
    }

    /// Эффективная карта (то, с чем работает менеджер) — для окна «Ввод».
    pub fn effective_map(&self) -> &InputMapAsset {
        self.manager.map()
    }

    /// Чистый ассет без оверрайдов (режим «Правка карты» стартует с него).
    pub fn asset_map(&self) -> &InputMapAsset {
        &self.asset
    }

    /// Правка ассета из окна «Ввод»: каноника → диск → .meta → ресинк.
    pub fn save_asset(&mut self, map: &InputMapAsset) {
        let Some(rel) = self.map_rel.clone() else {
            return;
        };
        let path = format!("{}/{}", crate::content_browser::ROOT, rel);
        let text = match map.to_geim_string() {
            Ok(t) => t,
            Err(e) => {
                log::warn!("карта ввода «{rel}»: сериализация: {e}");
                return;
            }
        };
        if let Err(e) = std::fs::write(&path, &text) {
            log::warn!("карта ввода «{rel}»: запись: {e}");
            return;
        }
        self.asset = map.clone();
        crate::asset_ids::refresh_meta(
            std::path::Path::new(&path),
            crate::asset_ids::MetaKind::InputMap,
        );
        self.sync();
    }
}

impl Default for InputBindings {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geim_round_trip() {
        let a = InputMapAsset::default_map();
        let s = a.to_geim_string().unwrap();
        let b = InputMapAsset::from_geim_str(&s).unwrap();
        assert_eq!(a, b);
        assert!(s.starts_with("version: 1"), "{s}");
    }

    /// Дефолтная карта — бывший хардкод (6 действий) + `pause` на Esc
    /// (политика захвата курсора, docs/ui.md).
    #[test]
    fn default_map_matches_legacy_actions() {
        let m = InputMapAsset::default_map();
        for name in [
            "jump",
            "sprint",
            "crouch",
            "interact",
            "vehicle_exit",
            "vehicle_handbrake",
            "vehicle_shift_up",
            "vehicle_shift_down",
            "vehicle_toggle_awd",
            "vehicle_toggle_diff_lock",
            "vehicle_toggle_parking_brake",
            "vehicle_advanced",
            "vehicle_advanced_prev",
            "vehicle_advanced_next",
            "vehicle_advanced_accept",
            "vehicle_advanced_cancel",
            "inspect_exit",
            "inspect_zoom_in",
            "inspect_zoom_out",
            "inspect_hotspot_next",
            "inspect_hotspot_prev",
            "inspect_hotspot_activate",
            "inspect_roll_left",
            "inspect_roll_right",
            "fire",
            "reload",
            "pause",
        ] {
            assert!(m.action(name).is_some(), "нет действия {name}");
        }
        for name in [
            "move_forward",
            "move_strafe",
            "move_up",
            "vehicle_throttle",
            "vehicle_brake",
            "vehicle_steer",
        ] {
            assert!(m.axis(name).is_some(), "нет оси {name}");
        }
    }

    /// Менеджер: зажатие клавиши → действие/ось, грань ровно один кадр.
    #[test]
    fn manager_edges_and_axes() {
        let mut m = InputManager::new(InputMapAsset::default_map());
        assert!(!m.state().action("jump"));
        m.set_key(KeyCode::Space, true);
        assert!(m.state().action("jump"));
        assert!(m.state().pressed("jump"), "грань первого нажатия");
        // Ось move_up: Space — «плюс».
        assert_eq!(m.state().axis("move_up"), 1.0);
        assert_eq!(m.state().move_up, 1.0, "легаси-зеркало");
        m.end_frame();
        assert!(!m.state().pressed("jump"), "грань живёт кадр");
        assert!(m.state().action("jump"), "зажатие живёт");
        m.set_key(KeyCode::Space, false);
        assert!(!m.state().action("jump"));
        assert_eq!(m.state().axis("move_up"), 0.0);
    }

    /// Авто-повтор (повторный Pressed без Released) грань не даёт.
    #[test]
    fn manager_repeat_press_no_edge() {
        let mut m = InputManager::new(InputMapAsset::default_map());
        m.set_key(KeyCode::Space, true);
        m.end_frame();
        m.set_key(KeyCode::Space, true);
        assert!(!m.state().pressed("jump"));
    }

    /// Ось = плюс − минус; WASD даёт обе оси сразу.
    #[test]
    fn manager_axis_plus_minus() {
        let mut m = InputManager::new(InputMapAsset::default_map());
        m.set_key(KeyCode::KeyW, true);
        m.set_key(KeyCode::KeyA, true);
        assert_eq!(m.state().axis("move_forward"), 1.0);
        assert_eq!(m.state().axis("move_strafe"), -1.0);
        m.set_key(KeyCode::KeyS, true);
        assert_eq!(m.state().axis("move_forward"), 0.0, "W и S взаимно гасят");
    }

    /// Колесо: импульс тикает кадр и отпускается сам.
    #[test]
    fn inspect_actions_use_input_map_and_are_rebindable() {
        let mut manager = InputManager::new(InputMapAsset::default_map());
        manager.wheel(true);
        assert!(manager.state().pressed("inspect_zoom_in"));
        manager.end_frame();
        manager.set_key(KeyCode::Backspace, true);
        assert!(manager.state().pressed("inspect_exit"));

        let mut map = InputMapAsset::default_map();
        map.actions
            .iter_mut()
            .find(|action| action.name == "inspect_exit")
            .unwrap()
            .bindings = vec![Binding::Key(KeyCode::KeyX)];
        manager.set_map(map);
        manager.set_key(KeyCode::Backspace, false);
        manager.set_key(KeyCode::KeyX, true);
        assert!(manager.state().pressed("inspect_exit"));
    }

    #[test]
    fn manager_wheel_pulse() {
        let mut map = InputMapAsset::default_map();
        map.actions.push(InputAction {
            name: "next".into(),
            bindings: vec![Binding::WheelUp],
        });
        let mut m = InputManager::new(map);
        m.wheel(true);
        assert!(m.state().action("next"));
        assert!(m.state().pressed("next"));
        m.end_frame();
        assert!(!m.state().action("next"), "импульс отпущен end_frame");
    }

    /// release_all гасит зажатое; смена карты сохраняет рабочий индекс.
    #[test]
    fn manager_release_and_rebuild() {
        let mut m = InputManager::new(InputMapAsset::default_map());
        m.set_key(KeyCode::Space, true);
        m.release_all();
        assert!(!m.state().action("jump"));
        assert_eq!(m.state().axis("move_up"), 0.0);
        m.set_map(InputMapAsset::default_map());
        assert!(m.state().action("jump") == false);
        assert_eq!(
            m.state().action_names(),
            vec![
                "jump",
                "sprint",
                "crouch",
                "interact",
                "vehicle_exit",
                "vehicle_handbrake",
                "vehicle_shift_up",
                "vehicle_shift_down",
                "vehicle_toggle_awd",
                "vehicle_toggle_diff_lock",
                "vehicle_toggle_parking_brake",
                "vehicle_advanced",
                "vehicle_advanced_prev",
                "vehicle_advanced_next",
                "vehicle_advanced_accept",
                "vehicle_advanced_cancel",
                "inspect_exit",
                "inspect_zoom_in",
                "inspect_zoom_out",
                "inspect_hotspot_next",
                "inspect_hotspot_prev",
                "inspect_hotspot_activate",
                "inspect_roll_left",
                "inspect_roll_right",
                "fire",
                "reload",
                "pause",
            ]
        );
        m.set_key(KeyCode::Space, true);
        assert!(m.state().action("jump"));
    }

    /// Мышь: fire по ЛКМ из дефолтной карты.
    #[test]
    fn vehicle_advanced_keyboard_and_gamepad_share_named_actions() {
        let mut manager = InputManager::new(InputMapAsset::default_map());
        manager.set_key(KeyCode::KeyM, true);
        assert!(manager.state().pressed("vehicle_advanced"));
        manager.release_all();
        manager.set_pad_button(gilrs::Button::North, true);
        assert!(manager.state().pressed("vehicle_advanced"));
        manager.set_pad_button(gilrs::Button::DPadDown, true);
        assert!(manager.state().pressed("vehicle_advanced_next"));
        manager.set_pad_button(gilrs::Button::South, true);
        assert!(manager.state().pressed("vehicle_advanced_accept"));
        manager.set_pad_button(gilrs::Button::East, true);
        assert!(manager.state().pressed("vehicle_advanced_cancel"));
        manager.end_frame();
        assert!(!manager.state().pressed("vehicle_advanced_accept"));
        assert!(manager.state().action("vehicle_advanced_accept"));
    }

    #[test]
    fn manager_mouse_binding() {
        let mut m = InputManager::new(InputMapAsset::default_map());
        m.set_mouse(MouseButton::Left, true);
        assert!(m.state().action("fire"));
        m.end_frame();
        assert!(!m.state().pressed("fire"));
        m.set_mouse(MouseButton::Left, false);
        assert!(!m.state().action("fire"));
    }

    #[test]
    fn vehicle_axes_preserve_raw_values_for_controller_deadzone() {
        let mut m = InputManager::new(InputMapAsset::default_map());
        m.set_pad_axis(gilrs::Axis::LeftStickX, 0.08);
        assert!((m.state().axis("vehicle_steer") - 0.08).abs() < 1e-4);
        m.set_pad_axis(gilrs::Axis::LeftStickX, -0.02);
        assert!((m.state().axis("vehicle_steer") + 0.02).abs() < 1e-4);
    }

    #[test]
    fn default_vehicle_steering_uses_same_keyboard_and_analog_axis() {
        let mut m = InputManager::new(InputMapAsset::default_map());
        m.set_pad_axis(gilrs::Axis::LeftStickX, 0.6);
        assert!((m.state().axis("vehicle_steer") - 0.6).abs() < 1e-4);
        m.set_key(KeyCode::KeyD, true);
        assert!((m.state().axis("vehicle_steer") - 1.0).abs() < 1e-4);
        m.set_key(KeyCode::KeyD, false);
        m.set_pad_axis(gilrs::Axis::LeftStickX, 0.0);
        assert_eq!(m.state().axis("vehicle_steer"), 0.0);
        m.set_key(KeyCode::KeyW, true);
        assert_eq!(m.state().axis("vehicle_throttle"), 1.0);
        m.set_key(KeyCode::KeyW, false);
        m.set_pad_axis(gilrs::Axis::RightZ, 0.55);
        assert!((m.state().axis("vehicle_throttle") - 0.55).abs() < 1e-4);
    }

    /// Геймпад: кнопка — действие (грань ровно кадр, как у клавиши).
    #[test]
    fn manager_pad_button_action() {
        let mut map = InputMapAsset::default_map();
        map.actions.push(InputAction {
            name: "dash".into(),
            bindings: vec![Binding::Pad(gilrs::Button::West)],
        });
        let mut m = InputManager::new(map);
        m.set_pad_button(gilrs::Button::West, true);
        assert!(m.state().action("dash"));
        assert!(m.state().pressed("dash"));
        m.end_frame();
        assert!(m.state().action("dash"));
        assert!(!m.state().pressed("dash"), "грань один кадр");
        m.set_pad_button(gilrs::Button::West, false);
        assert!(!m.state().action("dash"));
    }

    /// Геймпад: стик как ось — аналоговый вклад, знак по полю, мёртвая
    /// зона, квантования нет (0.6 — это 0.6).
    #[test]
    fn manager_pad_axis_analog() {
        let mut map = InputMapAsset::default_map();
        map.axes.push(InputAxis {
            name: "look_x".into(),
            positive: vec![Binding::PadAxis(gilrs::Axis::RightStickX)],
            negative: vec![Binding::PadAxis(gilrs::Axis::RightStickX)],
        });
        let mut m = InputManager::new(map);
        m.set_pad_axis(gilrs::Axis::RightStickX, 0.6);
        assert!((m.state().axis("look_x") - 0.6).abs() < 1e-4, "в «плюс»");
        m.set_pad_axis(gilrs::Axis::RightStickX, -0.8);
        assert!((m.state().axis("look_x") + 0.8).abs() < 1e-4, "в «минус»");
        m.set_pad_axis(gilrs::Axis::RightStickX, 0.1);
        assert_eq!(m.state().axis("look_x"), 0.0, "мёртвая зона");
        m.set_pad_axis(gilrs::Axis::RightStickX, 0.0);
        assert_eq!(m.state().axis("look_x"), 0.0);
    }

    /// Геймпад: триггер (PadAxis в действии) — порог 0.5, отпускание
    /// событием со значением 0 (как шлют кнопки-триггеры).
    #[test]
    fn manager_pad_trigger_threshold() {
        let mut map = InputMapAsset::default_map();
        map.actions.push(InputAction {
            name: "aim".into(),
            bindings: vec![Binding::PadAxis(gilrs::Axis::LeftZ)],
        });
        let mut m = InputManager::new(map);
        m.set_pad_axis(gilrs::Axis::LeftZ, 0.6);
        assert!(m.state().action("aim"));
        assert!(m.state().pressed("aim"));
        m.end_frame();
        m.set_pad_axis(gilrs::Axis::LeftZ, 0.3);
        assert!(!m.state().action("aim"), "ниже порога — отпущено");
        m.set_pad_axis(gilrs::Axis::LeftZ, 0.0);
        assert!(!m.state().action("aim"));
    }

    /// Геймпад: триггер как аналоговая ось (0.7 — не 1.0) + гасится
    /// клавиатурой (max по веткам, pos−neg).
    #[test]
    fn manager_pad_axis_mixed_with_keys() {
        let mut map = InputMapAsset::default_map();
        map.axes.push(InputAxis {
            name: "throttle".into(),
            positive: vec![
                Binding::Key(KeyCode::KeyQ),
                Binding::PadAxis(gilrs::Axis::RightZ),
            ],
            negative: vec![Binding::Key(KeyCode::KeyE)],
        });
        let mut m = InputManager::new(map);
        m.set_pad_axis(gilrs::Axis::RightZ, 0.7);
        assert!((m.state().axis("throttle") - 0.7).abs() < 1e-4);
        m.set_key(KeyCode::KeyE, true);
        assert!((m.state().axis("throttle") + 0.3).abs() < 1e-4, "0.7 − 1.0");
        m.set_key(KeyCode::KeyQ, true);
        assert!((m.state().axis("throttle") - 0.0).abs() < 1e-4, "1.0 − 1.0");
        m.set_key(KeyCode::KeyE, false);
        assert!(
            (m.state().axis("throttle") - 1.0).abs() < 1e-4,
            "max(1,0.7)"
        );
    }
}
