//! Тосты редактора: краткие уведомления (save/spawn/import) в углу экрана.
//!
//! Модель «выстрелил и живёт»: тост появляется на [`TTL_S`] секунд, легко
//! гаснет и уходит; максимум [`CAP`] на экране. Логи остаются системным
//! каналом отчётности — тосты лишь дублируют видимые пользователю исходы,
//! которые раньше уходили только в лог и требовали открытия окна.

use egui::{Align2, RichText, Stroke};

/// Тип тоста — цветной маркер слева.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Зелёный «✓»: сохранение, спавн, импорт прошли.
    Success,
    /// Жёлтый «⚠»: операция прошла с оговорками.
    Warn,
    /// Красный «✕»: операция не удалась.
    Error,
}

impl Kind {
    fn marker(self) -> &'static str {
        match self {
            Kind::Success => "✓",
            Kind::Warn => "⚠",
            Kind::Error => "✕",
        }
    }

    fn color(self) -> egui::Color32 {
        match self {
            Kind::Success => crate::theme::STATUS_OK,
            Kind::Warn => crate::theme::STATUS_WARN,
            Kind::Error => crate::theme::STATUS_ERROR,
        }
    }
}

/// Тост: тип, текст, момент рождения (TTL лениво чистится при пуше).
#[derive(Clone)]
pub struct Toast {
    kind: Kind,
    text: String,
    born: std::time::Instant,
}

/// Время жизни тоста, сек.
const TTL_S: f64 = 3.0;
/// Максимум тостов на экране: новые вытесняют старые.
const CAP: usize = 5;

impl Toast {
    /// Добавить тост в список: истёкшие убираются, лишние вытесняются.
    pub fn push(list: &mut Vec<Toast>, kind: Kind, text: impl Into<String>) {
        let text = text.into().trim().to_string();
        // Ленивая уборка — без таймера в обновлении: кадр без тостов
        // ничего не стоит.
        list.retain(|t| t.born.elapsed().as_secs_f64() < TTL_S);
        list.push(Toast {
            kind,
            text,
            born: std::time::Instant::now(),
        });
        if list.len() > CAP {
            list.drain(..list.len() - CAP);
        }
    }
}

/// Отрисовка тостов поверх всего UI (в конце кадра): стопка от правого
/// нижнего угла вверх, последняя — ближе к углу. Плашка полупрозрачного
/// фона окна с цветной обводкой статуса — ядро репозитория egui dark.
pub fn draw_toasts(ctx: &egui::Context, toasts: &mut Vec<Toast>) {
    toasts.retain(|t| t.born.elapsed().as_secs_f64() < TTL_S);
    if toasts.is_empty() {
        return;
    }
    egui::Area::new(egui::Id::new("editor_toasts"))
        .order(egui::Order::Foreground)
        .anchor(Align2::RIGHT_BOTTOM, [-24.0, -24.0])
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for t in toasts.iter().rev() {
                // Лёгкое выцветание на последней секунде жизни.
                let left = (TTL_S - t.born.elapsed().as_secs_f64()).max(0.0) as f32;
                let alpha = (left / 0.8).min(1.0);
                let color = t.kind.color().gamma_multiply(alpha);
                egui::Frame::NONE
                    .fill(ui.visuals().window_fill.gamma_multiply(0.92 * alpha))
                    .stroke(Stroke::new(1.0, color))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(t.kind.marker())
                                    .color(color)
                                    .size(15.0),
                            );
                            ui.label(
                                RichText::new(&t.text)
                                    .color(crate::theme::TEXT_STRONG.gamma_multiply(alpha))
                                    .size(13.0),
                            );
                        });
                    });
            }
        });
}
