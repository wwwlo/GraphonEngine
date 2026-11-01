//! Ассет карты ввода `.geim`: действия → привязки (клавиши/кнопки/колесо),
//! оси → пары привязок «плюс/минус». Активная карта проекта назначается в
//! project.gproj (`input_map`); поверх неё ложатся per-user оверрайды
//! ребиндинга ([`crate::input_overrides`]) — [`InputManager`] работает с
//! эффективной картой и собирает [`InputState`] за кадр.
//!
//! Формат нативный (файл = рантайм), каноническая запись — `to_geim_string`.
//! Имена действий — строки: старые ноды .geb (`action: jump`) читаются без
//! миграции.

use std::collections::HashSet;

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
                    bindings: vec![Binding::Key(KeyCode::KeyE)],
                },
                InputAction {
                    name: "fire".into(),
                    bindings: vec![Binding::Mouse(MouseButton::Left)],
                },
                InputAction {
                    name: "reload".into(),
                    bindings: vec![Binding::Key(KeyCode::KeyR)],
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
            ],
        }
    }
}

/// Рантайм-менеджер ввода: держит эффективную карту (ассет + оверрайды),
/// следит за зажатыми привязками и собирает [`InputState`] снимком за кадр.
/// Живёт в App; тикает только в Play.
pub struct InputManager {
    map: InputMapAsset,
    /// Зажатые привязки — источник истины для пересчёта действий/осей.
    held: HashSet<Binding>,
    /// Привязки колеса: импульс на кадр, отпускаются в `end_frame`.
    wheel_pulse: Vec<Binding>,
    state: InputState,
}

impl InputManager {
    pub fn new(map: InputMapAsset) -> Self {
        let mut m = Self {
            map,
            held: HashSet::new(),
            wheel_pulse: Vec::new(),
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

    /// Шаг колеса: импульс — «нажатие» на этот кадр, отпускание делает
    /// `end_frame` (действие/ось тикают гранью ровно один кадр).
    pub fn wheel(&mut self, up: bool) {
        let b = if up { Binding::WheelUp } else { Binding::WheelDown };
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

    /// Полный сброс (потеря фокуса, выход из Play).
    pub fn release_all(&mut self) {
        self.held.clear();
        self.wheel_pulse.clear();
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

    /// Пересчёт действий/осей от зажатых привязок + легаси-зеркала.
    fn recompute(&mut self) {
        for (i, act) in self.map.actions.iter().enumerate() {
            let held_now = act.bindings.iter().any(|b| self.held.contains(b));
            self.state.set_slot(i, held_now);
        }
        for ax in &self.map.axes {
            let pos = ax.positive.iter().any(|b| self.held.contains(b));
            let neg = ax.negative.iter().any(|b| self.held.contains(b));
            self.state
                .set_axis(&ax.name, pos as i32 as f32 - neg as i32 as f32);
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

    /// Дефолтная карта — ровно бывший хардкод: 6 действий со старыми именами.
    #[test]
    fn default_map_matches_legacy_actions() {
        let m = InputMapAsset::default_map();
        for name in ["jump", "sprint", "crouch", "interact", "fire", "reload"] {
            assert!(m.action(name).is_some(), "нет действия {name}");
        }
        for name in ["move_forward", "move_strafe", "move_up"] {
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
            vec!["jump", "sprint", "crouch", "interact", "fire", "reload"]
        );
        m.set_key(KeyCode::Space, true);
        assert!(m.state().action("jump"));
    }

    /// Мышь: fire по ЛКМ из дефолтной карты.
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
}
