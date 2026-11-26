//! Абстракция геймплей-ввода: [`InputState`] — снимок за кадр, собирает
//! [`crate::input_map::InputManager`] из winit-событий по карте ввода (.geim)
//! и уходит в мир одним снимком за кадр — симуляция не знает ни про winit,
//! ни про раскладку.
//!
//! Клавиши разбираются ТОЛЬКО по `PhysicalKey::Code` (русская раскладка не
//! должна ломать WASD), дельты мыши — raw `DeviceEvent::MouseMotion`.

use std::collections::HashMap;

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

/// Имя дискретного действия. Раньше был enum'ом из 6 значений; строка из
/// карты ввода (.geim) читает старые ноды (`action: jump`) без миграции.
pub type GameAction = String;

/// Привязка ввода из карты: физическая клавиша, кнопка мыши, шаг колеса
/// или геймпад (кнопка / аналоговая ось — стики и триггеры). Сериализуются
/// ПРОСТЫМИ строками (`KeyW`, `Space`, `MouseLeft`, `WheelUp`, `PadSouth`,
/// `PadAxisLeftStickX`) — .geim правится руками; KeyCode/MouseButton
/// кодируются через их serde из winit (фича `serde`), префиксы `Mouse`/
/// `Pad*` не пересекаются с именами KeyCode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Binding {
    Key(KeyCode),
    Mouse(MouseButton),
    WheelUp,
    WheelDown,
    /// Кнопка геймпада (включая цифровой крестовину и триггеры как кнопки).
    Pad(gilrs::Button),
    /// Аналоговая ось геймпада: стики (X/Y отдельно) и триггеры как оси
    /// (LeftZ/RightZ, нажатие ≈ +1). В действии — held по порогу 0.5,
    /// в оси — аналоговый вклад (полный геймпад-инпут, волна 4.14).
    PadAxis(gilrs::Axis),
}

/// Имена кнопок геймпада для токенов .geim (паритет Debug-имён gilrs).
fn pad_button_name(b: gilrs::Button) -> Option<&'static str> {
    Some(match b {
        gilrs::Button::South => "South",
        gilrs::Button::East => "East",
        gilrs::Button::North => "North",
        gilrs::Button::West => "West",
        gilrs::Button::C => "C",
        gilrs::Button::Z => "Z",
        gilrs::Button::LeftTrigger => "LeftTrigger",
        gilrs::Button::LeftTrigger2 => "LeftTrigger2",
        gilrs::Button::RightTrigger => "RightTrigger",
        gilrs::Button::RightTrigger2 => "RightTrigger2",
        gilrs::Button::Select => "Select",
        gilrs::Button::Start => "Start",
        gilrs::Button::Mode => "Mode",
        gilrs::Button::LeftThumb => "LeftThumb",
        gilrs::Button::RightThumb => "RightThumb",
        gilrs::Button::DPadUp => "DPadUp",
        gilrs::Button::DPadDown => "DPadDown",
        gilrs::Button::DPadLeft => "DPadLeft",
        gilrs::Button::DPadRight => "DPadRight",
        _ => return None,
    })
}

fn pad_button_from_name(name: &str) -> Option<gilrs::Button> {
    Some(match name {
        "South" => gilrs::Button::South,
        "East" => gilrs::Button::East,
        "North" => gilrs::Button::North,
        "West" => gilrs::Button::West,
        "C" => gilrs::Button::C,
        "Z" => gilrs::Button::Z,
        "LeftTrigger" => gilrs::Button::LeftTrigger,
        "LeftTrigger2" => gilrs::Button::LeftTrigger2,
        "RightTrigger" => gilrs::Button::RightTrigger,
        "RightTrigger2" => gilrs::Button::RightTrigger2,
        "Select" => gilrs::Button::Select,
        "Start" => gilrs::Button::Start,
        "Mode" => gilrs::Button::Mode,
        "LeftThumb" => gilrs::Button::LeftThumb,
        "RightThumb" => gilrs::Button::RightThumb,
        "DPadUp" => gilrs::Button::DPadUp,
        "DPadDown" => gilrs::Button::DPadDown,
        "DPadLeft" => gilrs::Button::DPadLeft,
        "DPadRight" => gilrs::Button::DPadRight,
        _ => return None,
    })
}

/// Имена осей геймпада для токенов .geim.
fn pad_axis_name(a: gilrs::Axis) -> Option<&'static str> {
    Some(match a {
        gilrs::Axis::LeftStickX => "LeftStickX",
        gilrs::Axis::LeftStickY => "LeftStickY",
        gilrs::Axis::LeftZ => "LeftZ",
        gilrs::Axis::RightStickX => "RightStickX",
        gilrs::Axis::RightStickY => "RightStickY",
        gilrs::Axis::RightZ => "RightZ",
        gilrs::Axis::DPadX => "DPadX",
        gilrs::Axis::DPadY => "DPadY",
        _ => return None,
    })
}

fn pad_axis_from_name(name: &str) -> Option<gilrs::Axis> {
    Some(match name {
        "LeftStickX" => gilrs::Axis::LeftStickX,
        "LeftStickY" => gilrs::Axis::LeftStickY,
        "LeftZ" => gilrs::Axis::LeftZ,
        "RightStickX" => gilrs::Axis::RightStickX,
        "RightStickY" => gilrs::Axis::RightStickY,
        "RightZ" => gilrs::Axis::RightZ,
        "DPadX" => gilrs::Axis::DPadX,
        "DPadY" => gilrs::Axis::DPadY,
        _ => return None,
    })
}

impl Binding {
    /// Токен файла .geim: `KeyW` / `MouseLeft` / `WheelUp` / `PadSouth` /
    /// `PadAxisLeftStickX`.
    fn token(&self) -> String {
        match self {
            Binding::Key(code) => serde_yaml_ng::to_string(code)
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| format!("{code:?}")),
            Binding::Mouse(btn) => {
                let name = match btn {
                    MouseButton::Left => "Left",
                    MouseButton::Right => "Right",
                    MouseButton::Middle => "Middle",
                    MouseButton::Back => "Back",
                    MouseButton::Forward => "Forward",
                    other => return format!("Mouse{other:?}"),
                };
                format!("Mouse{name}")
            }
            Binding::WheelUp => "WheelUp".into(),
            Binding::WheelDown => "WheelDown".into(),
            Binding::Pad(b) => pad_button_name(*b)
                .map(|n| format!("Pad{n}"))
                .unwrap_or_else(|| format!("Pad{:?}", b)),
            Binding::PadAxis(a) => pad_axis_name(*a)
                .map(|n| format!("PadAxis{n}"))
                .unwrap_or_else(|| format!("PadAxis{:?}", a)),
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        match token {
            "WheelUp" => return Some(Binding::WheelUp),
            "WheelDown" => return Some(Binding::WheelDown),
            _ => {}
        }
        // Порядок важен: «PadAxis…» начинается с «Pad».
        if let Some(rest) = token.strip_prefix("PadAxis") {
            return pad_axis_from_name(rest).map(Binding::PadAxis);
        }
        if let Some(rest) = token.strip_prefix("Pad") {
            return pad_button_from_name(rest).map(Binding::Pad);
        }
        if let Some(rest) = token.strip_prefix("Mouse") {
            let btn = match rest {
                "Left" => MouseButton::Left,
                "Right" => MouseButton::Right,
                "Middle" => MouseButton::Middle,
                "Back" => MouseButton::Back,
                "Forward" => MouseButton::Forward,
                _ => return None,
            };
            return Some(Binding::Mouse(btn));
        }
        serde_yaml_ng::from_str::<KeyCode>(token)
            .ok()
            .map(Binding::Key)
    }
}

impl serde::Serialize for Binding {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.token())
    }
}

impl<'de> serde::Deserialize<'de> for Binding {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let token = String::deserialize(d)?;
        Self::from_token(&token)
            .ok_or_else(|| serde::de::Error::custom(format!("неизвестная привязка ввода: {token}")))
    }
}

impl Binding {
    /// Короткая подпись для чипов окна «Ввод».
    pub fn label(&self) -> String {
        match self {
            Binding::Key(code) => key_label(*code),
            Binding::Mouse(btn) => match btn {
                MouseButton::Left => "ЛКМ".into(),
                MouseButton::Right => "ПКМ".into(),
                MouseButton::Middle => "СКМ".into(),
                MouseButton::Back => "MouseBack".into(),
                MouseButton::Forward => "MouseForward".into(),
                _ => format!("Mouse{btn:?}"),
            },
            Binding::WheelUp => "Колесо ▲".into(),
            Binding::WheelDown => "Колесо ▼".into(),
            Binding::Pad(b) => format!("Pad · {b:?}"),
            Binding::PadAxis(a) => format!("PadAxis · {a:?}"),
        }
    }
}

/// Подпись физической клавиши: латинская буква/DigitN — как есть, прочее —
/// Debug-имя winit (Space, ShiftLeft, ArrowLeft — стабильны).
fn key_label(code: KeyCode) -> String {
    let dbg = format!("{:?}", code);
    if let Some(l) = dbg.strip_prefix("Key") {
        l.to_string()
    } else if let Some(d) = dbg.strip_prefix("Digit") {
        d.to_string()
    } else if let Some(d) = dbg.strip_prefix("Numpad") {
        format!("Num{d}")
    } else {
        dbg
    }
}

/// Снимок ввода за кадр. Оси нормированы в −1..1, `look` — сырые пиксели
/// мыши за кадр (гасятся потребителем). Слоты действий/осей строит менеджер
/// из активной карты — по имени обращаются и поведения, и камера Play.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InputState {
    /// Легаси-зеркала осей из карты: читает встроенная fly-камера Play и
    /// нода MoveInput. Менеджер копирует их из `axes` каждым пересчётом.
    pub move_forward: f32,
    pub move_strafe: f32,
    pub move_up: f32,
    /// Дельта мыши за кадр (px); сбрасывается [`InputState::end_frame`].
    pub look: (f32, f32),
    /// Значения осей карты (имя → −1..1).
    axes: HashMap<String, f32>,
    actions: Vec<bool>,
    /// Нажатия-за-кадр (грань «не зажато → зажато»): авто-повтор и удержание
    /// не тикают. Сбрасываются [`InputState::end_frame`].
    pressed: Vec<bool>,
    /// Имя → слот в `actions` (порядок — как в карте ввода).
    index: HashMap<String, usize>,
}

impl InputState {
    /// Снимок под карту из `names` (действия в этом порядке).
    pub fn with_actions(names: Vec<String>) -> Self {
        let index = names.iter().cloned().zip(0..).collect();
        Self {
            index,
            actions: vec![false; names.len()],
            pressed: vec![false; names.len()],
            ..Self::default()
        }
    }

    /// Имена действий (порядок слотов) — для пикеров нод.
    pub fn action_names(&self) -> Vec<String> {
        let mut names: Vec<(usize, &String)> = self.index.iter().map(|(n, i)| (*i, n)).collect();
        names.sort_by_key(|(i, _)| *i);
        names.into_iter().map(|(_, n)| n.clone()).collect()
    }

    pub fn action(&self, a: &str) -> bool {
        self.index.get(a).is_some_and(|&i| self.actions[i])
    }

    /// Действие нажато ИМЕННО в этом кадре (для OnKey визуальных скриптов).
    pub fn pressed(&self, a: &str) -> bool {
        self.index.get(a).is_some_and(|&i| self.pressed[i])
    }

    pub fn axis(&self, name: &str) -> f32 {
        self.axes.get(name).copied().unwrap_or(0.0)
    }

    /// Слот ← зажатость; грань pressed ставится по переходу (авто-повтор
    /// клавиши грань не даёт). Зовёт менеджер.
    pub(crate) fn set_slot(&mut self, i: usize, held: bool) {
        let Some(slot) = self.actions.get_mut(i) else {
            return;
        };
        if held && !*slot {
            if let Some(p) = self.pressed.get_mut(i) {
                *p = true;
            }
        }
        *slot = held;
    }

    /// Действие ← зажатость по имени; имя при необходимости регистрируется
    /// (динамический индекс). Используется тестами, smoke и программным
    /// управлением; оконный ввод идёт через `with_actions` + `set_slot`.
    pub fn set_action(&mut self, name: &str, pressed: bool) {
        let i = match self.index.get(name) {
            Some(&i) => i,
            None => {
                let i = self.actions.len();
                self.index.insert(name.to_string(), i);
                self.actions.push(false);
                self.pressed.push(false);
                i
            }
        };
        self.set_slot(i, pressed);
    }

    pub(crate) fn set_axis(&mut self, name: &str, v: f32) {
        self.axes.insert(name.to_string(), v);
    }

    /// Накопить ввод для fixed-графов: held-состояние обновляется сразу,
    /// а грани и mouse delta живут до первого фактического fixed-шага.
    pub(crate) fn latch_fixed_frame(&mut self, frame: &Self) {
        self.move_forward = frame.move_forward;
        self.move_strafe = frame.move_strafe;
        self.move_up = frame.move_up;
        self.look.0 += frame.look.0;
        self.look.1 += frame.look.1;
        self.axes = frame.axes.clone();
        self.index = frame.index.clone();
        self.actions = frame.actions.clone();
        self.pressed.resize(frame.pressed.len(), false);
        for (latched, incoming) in self.pressed.iter_mut().zip(&frame.pressed) {
            *latched |= *incoming;
        }
    }

    /// Сброс покадровых величин (дельты мыши, нажатия-грани, импульсы
    /// колеса). Зажатые оси/действия живут до отпускания — их сбрасывает
    /// [`InputState::release_all`].
    pub fn end_frame(&mut self) {
        self.look = (0.0, 0.0);
        self.pressed.fill(false);
    }

    /// Полный сброс значений (выход из Play, потеря фокуса): залипшие
    /// клавиши не должны вести камеру после возврата. Индекс слотов
    /// сохраняется — карта та же.
    pub fn release_all(&mut self) {
        self.move_forward = 0.0;
        self.move_strafe = 0.0;
        self.move_up = 0.0;
        self.look = (0.0, 0.0);
        self.axes.clear();
        self.actions.fill(false);
        self.pressed.fill(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::PhysicalKey;

    fn key(code: KeyCode) -> PhysicalKey {
        PhysicalKey::Code(code)
    }

    /// Установка/снятие действия и полный сброс (слоты — от карты).
    #[test]
    fn actions_set_and_reset() {
        let mut input = InputState::with_actions(vec!["jump".to_string()]);
        assert!(!input.action("jump"));
        input.set_slot(0, true);
        assert!(input.action("jump"));
        assert!(input.pressed("jump"), "первое нажатие — грань");
        // Повторное «нажатие» в том же кадре новой грани не даёт.
        input.set_slot(0, true);
        assert!(input.pressed("jump"));
        input.look = (3.0, -4.0);
        input.end_frame();
        assert_eq!(input.look, (0.0, 0.0));
        assert!(!input.pressed("jump"));
        assert!(input.action("jump"), "зажатие живёт до отпускания");
        input.set_slot(0, false);
        input.set_slot(0, true);
        assert!(input.pressed("jump"), "новое нажатие после отпускания");
        input.release_all();
        assert!(!input.action("jump"));
        assert!(!input.pressed("jump"));
        assert_eq!(input.axis("move_forward"), 0.0);
    }

    /// release_all стирает грань кадра — повторное нажатие её восстанавливает.
    /// Механизм Esc-политики (docs/ui.md): отпускание курсора в play_key
    /// зовёт release_all и тут же восстанавливает грань Escape, чтобы графы
    /// увидели нажатие в этом же кадре и открыли меню.
    #[test]
    fn release_all_then_reset_restores_edge() {
        let mut input = InputState::with_actions(vec!["pause".to_string()]);
        input.set_slot(0, true);
        assert!(input.pressed("pause"));
        input.release_all();
        assert!(!input.pressed("pause"), "release_all стирает грань кадра");
        input.set_slot(0, true);
        assert!(input.pressed("pause"), "повторное нажатие возвращает грань");
        assert!(input.action("pause"));
    }

    /// Неизвестное действие/ось — тихий false/0.0 без паники.
    #[test]
    fn unknown_names_are_quiet() {
        let input = InputState::with_actions(vec!["jump".to_string()]);
        assert!(!input.action("fire"));
        assert!(!input.pressed("fire"));
        assert_eq!(input.axis("nope"), 0.0);
    }

    /// Оси проходят как есть (нормализацию делает менеджер).
    #[test]
    fn axes_pass_through() {
        let mut input = InputState::default();
        input.set_axis("move_forward", 1.0);
        input.set_axis("move_strafe", -0.5);
        assert_eq!(input.axis("move_forward"), 1.0);
        assert_eq!(input.axis("move_strafe"), -0.5);
    }

    #[test]
    fn fixed_latch_holds_edge_until_consumed_once() {
        let mut frame = InputState::with_actions(vec!["jump".to_string()]);
        frame.set_slot(0, true);
        frame.look = (2.0, -3.0);
        let mut fixed = InputState::default();
        fixed.latch_fixed_frame(&frame);
        assert!(fixed.pressed("jump"));
        assert_eq!(fixed.look, (2.0, -3.0));

        // Кадр без fixed-шага: покадровый ввод очищен, latch сохраняет грань.
        frame.end_frame();
        fixed.latch_fixed_frame(&frame);
        assert!(fixed.pressed("jump"), "грань ждёт fixed-шаг");
        assert_eq!(fixed.look, (2.0, -3.0), "mouse delta не удвоена");
        fixed.end_frame();
        assert!(!fixed.pressed("jump"));
        assert_eq!(fixed.look, (0.0, 0.0));
        assert!(fixed.action("jump"), "held-состояние остаётся");

        // Следующий fixed-шаг того же render frame грань не повторяет.
        fixed.latch_fixed_frame(&frame);
        assert!(!fixed.pressed("jump"));
    }

    /// Биндинги сериализуются читаемыми строками (winit serde внутри).
    #[test]
    fn binding_strings() {
        let yaml = serde_yaml_ng::to_string(&vec![
            Binding::Key(KeyCode::KeyW),
            Binding::Key(KeyCode::Space),
            Binding::Mouse(MouseButton::Left),
            Binding::WheelUp,
        ])
        .unwrap();
        assert!(yaml.contains("- KeyW"), "{yaml}");
        assert!(yaml.contains("- Space"), "{yaml}");
        assert!(yaml.contains("- MouseLeft"), "{yaml}");
        assert!(yaml.contains("- WheelUp"), "{yaml}");
        let back: Vec<Binding> = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(
            back,
            vec![
                Binding::Key(KeyCode::KeyW),
                Binding::Key(KeyCode::Space),
                Binding::Mouse(MouseButton::Left),
                Binding::WheelUp,
            ]
        );
        // Неизвестный токен — ошибка, не паника.
        assert!(serde_yaml_ng::from_str::<Vec<Binding>>("- NoSuchThing").is_err());
    }

    /// Геймпад-биндинги: кнопки и оси круг-трип по токенам .geim.
    #[test]
    fn pad_binding_strings() {
        let yaml = serde_yaml_ng::to_string(&vec![
            Binding::Pad(gilrs::Button::South),
            Binding::Pad(gilrs::Button::RightTrigger2),
            Binding::Pad(gilrs::Button::DPadUp),
            Binding::PadAxis(gilrs::Axis::LeftStickX),
            Binding::PadAxis(gilrs::Axis::LeftZ),
        ])
        .unwrap();
        for tok in [
            "- PadSouth",
            "- PadRightTrigger2",
            "- PadDPadUp",
            "- PadAxisLeftStickX",
            "- PadAxisLeftZ",
        ] {
            assert!(yaml.contains(tok), "{tok} в {yaml}");
        }
        let back: Vec<Binding> = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(
            back,
            vec![
                Binding::Pad(gilrs::Button::South),
                Binding::Pad(gilrs::Button::RightTrigger2),
                Binding::Pad(gilrs::Button::DPadUp),
                Binding::PadAxis(gilrs::Axis::LeftStickX),
                Binding::PadAxis(gilrs::Axis::LeftZ),
            ]
        );
        // Битые токены — ошибка.
        assert!(serde_yaml_ng::from_str::<Vec<Binding>>("- PadNope").is_err());
        assert!(serde_yaml_ng::from_str::<Vec<Binding>>("- PadAxisNope").is_err());
        // «PadAxis» проверяется раньше «Pad» (префикс!) — токен оси парсится.
        assert_eq!(
            serde_yaml_ng::from_str::<Vec<Binding>>("- PadAxisLeftZ").unwrap(),
            vec![Binding::PadAxis(gilrs::Axis::LeftZ)]
        );
    }

    /// key() жив для предупреждения об unused в тестах выше.
    #[test]
    fn key_helper() {
        assert_eq!(key(KeyCode::KeyW), PhysicalKey::Code(KeyCode::KeyW));
    }
}

// ─── Ввод как снимок для ядра behavior-графов (BgInput) ──────────────────

impl crate::behavior_graph::BgInput for InputState {
    fn action_down(&self, name: &str) -> bool {
        self.action(name)
    }

    fn action_pressed(&self, name: &str) -> bool {
        self.pressed(name)
    }

    fn axis(&self, name: &str) -> f32 {
        self.axis(name)
    }

    fn look(&self) -> (f32, f32) {
        self.look
    }

    fn move_axes(&self) -> [f32; 3] {
        [self.move_forward, self.move_strafe, self.move_up]
    }
}
