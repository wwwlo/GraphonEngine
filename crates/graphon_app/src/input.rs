//! Абстракция геймплей-ввода (этап 21b): [`InputState`] собирается в
//! main.rs из winit-событий и уходит в мир одним снимком за кадр —
//! симуляция (сейчас fly-камера Play, позже поведения и физика) не знает
//! ни про winit, ни про раскладку.
//!
//! Клавиши разбираются ТОЛЬКО по `PhysicalKey::Code` (русская раскладка не
//! должна ломать WASD), дельты мыши — raw `DeviceEvent::MouseMotion`.

use winit::keyboard::{KeyCode, PhysicalKey};

/// Дискретные действия (уровень «кнопка зажата»; нажатие-события — этап 23).
/// Serialize — поле ноды `on-key` визуальных скриптов (этап 23b).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameAction {
    Jump,
    Sprint,
    Crouch,
    Interact,
    Fire,
}

/// Все действия одним массивом (обход EnumSet-зависимостей).
pub const ALL_ACTIONS: [GameAction; 5] = [
    GameAction::Jump,
    GameAction::Sprint,
    GameAction::Crouch,
    GameAction::Interact,
    GameAction::Fire,
];

/// Снимок ввода за кадр. Оси нормированы в −1..1 (ходьба — W/S и A/D),
/// `look` — сырые пиксели мыши за кадр (гасятся потребителем).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputState {
    pub move_forward: f32,
    pub move_strafe: f32,
    /// Вверх/вниз для летящих контроллеров: Space − Ctrl.
    pub move_up: f32,
    /// Дельта мыши за кадр (px); сбрасывается [`InputState::end_frame`].
    pub look: (f32, f32),
    actions: [bool; ALL_ACTIONS.len()],
}

impl InputState {
    pub fn action(&self, a: GameAction) -> bool {
        self.actions[ALL_ACTIONS.iter().position(|&x| x == a).unwrap_or(0)]
    }

    pub fn set_action(&mut self, a: GameAction, pressed: bool) {
        if let Some(i) = ALL_ACTIONS.iter().position(|&x| x == a) {
            self.actions[i] = pressed;
        }
    }

    /// Физическая клавиша → действие (раскладконезависимо).
    /// Shift/Ctrl также читаются как модификаторы полёта — здесь именно
    /// действия, дублирование осей не заводим.
    pub fn key_action(key: PhysicalKey) -> Option<GameAction> {
        let PhysicalKey::Code(code) = key else { return None };
        match code {
            KeyCode::Space => Some(GameAction::Jump),
            KeyCode::ShiftLeft | KeyCode::ShiftRight => Some(GameAction::Sprint),
            KeyCode::ControlLeft | KeyCode::ControlRight => Some(GameAction::Crouch),
            KeyCode::KeyE => Some(GameAction::Interact),
            _ => None,
        }
    }

    /// Сброс покадровых величин (дельты мыши). Зажатые оси/действия живут
    /// до отпускания клавиш — их сбрасывает [`InputState::release_all`].
    pub fn end_frame(&mut self) {
        self.look = (0.0, 0.0);
    }

    /// Полный сброс (выход из Play, потеря фокуса окна): залипшие клавиши
    /// не должны вести камеру после возврата.
    pub fn release_all(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::PhysicalKey;

    fn key(code: KeyCode) -> PhysicalKey {
        PhysicalKey::Code(code)
    }

    /// Маппинг раскладконезависимый: WASD не в действиях (оси собирает
    /// main.rs), Space/Shift/Ctrl/E — действия.
    #[test]
    fn key_action_mapping() {
        assert_eq!(InputState::key_action(key(KeyCode::Space)), Some(GameAction::Jump));
        assert_eq!(
            InputState::key_action(key(KeyCode::ShiftLeft)),
            Some(GameAction::Sprint)
        );
        assert_eq!(
            InputState::key_action(key(KeyCode::ShiftRight)),
            Some(GameAction::Sprint)
        );
        assert_eq!(
            InputState::key_action(key(KeyCode::ControlLeft)),
            Some(GameAction::Crouch)
        );
        assert_eq!(InputState::key_action(key(KeyCode::KeyE)), Some(GameAction::Interact));
        assert_eq!(InputState::key_action(key(KeyCode::KeyW)), None);
        // Не-физическая клавиша (IME/прочее) — None без паники.
        assert_eq!(InputState::key_action(PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Unidentified)), None);
    }

    /// Установка/снятие действия и полный сброс.
    #[test]
    fn actions_set_and_reset() {
        let mut input = InputState::default();
        assert!(!input.action(GameAction::Jump));
        input.set_action(GameAction::Jump, true);
        assert!(input.action(GameAction::Jump));
        input.look = (3.0, -4.0);
        input.end_frame();
        assert_eq!(input.look, (0.0, 0.0));
        input.release_all();
        assert!(!input.action(GameAction::Jump));
        assert_eq!(input, InputState::default());
    }

    /// Оси — обычные поля: значения проходят как есть (нормализацию осей
    /// делает тот, кто их собирает).
    #[test]
    fn axes_pass_through() {
        let mut input = InputState::default();
        input.move_forward = 1.0;
        input.move_strafe = -0.5;
        input.move_up = 1.0;
        assert_eq!(input.move_forward, 1.0);
        assert_eq!(input.move_strafe, -0.5);
        assert_eq!(input.move_up, 1.0);
    }
}
