//! Тосты редактора: краткие уведомления (save/spawn/import) в углу экрана.
//!
//! Модель «выстрелил и живёт»: тост появляется на [`TTL`], легко
//! гаснет и уходит; максимум [`CAP`] на экране. Логи остаются системным
//! каналом отчётности — тосты лишь дублируют видимые пользователю исходы,
//! которые раньше уходили только в лог и требовали открытия окна.

use egui::{Align2, RichText, Stroke};
use std::time::{Duration, Instant};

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
    born: Instant,
}

/// Время жизни тоста (включая переходы).
const TTL: Duration = Duration::from_secs(3);
/// Максимум тостов на экране: новые вытесняют старые.
const CAP: usize = 5;

impl Toast {
    /// Добавить тост в список: истёкшие убираются, лишние вытесняются.
    pub fn push(list: &mut Vec<Toast>, kind: Kind, text: impl Into<String>) {
        let text = text.into().trim().to_string();
        // Ленивая уборка — без таймера в обновлении: кадр без тостов
        // ничего не стоит.
        let now = Instant::now();
        list.retain(|t| now.duration_since(t.born) < TTL);
        list.push(Toast {
            kind,
            text,
            born: now,
        });
        if list.len() > CAP {
            list.drain(..list.len() - CAP);
        }
    }
}

/// A per-toast paint envelope. A toast added to an already visible stack gets its own
/// entrance; neither the galley cache key nor widget geometry depends on the phase.
#[derive(Clone, Copy)]
struct ToastMotion {
    enter: Duration,
    exit: Duration,
}

impl ToastMotion {
    fn new(animation_time: f32) -> Self {
        // Keep feedback quick even with a very slow global animation preference.
        let unit = Duration::try_from_secs_f32(animation_time.min(0.2)).unwrap_or_default();
        Self {
            enter: unit.mul_f32(0.6),
            exit: unit * 4,
        }
    }

    /// Returns paint opacity and time until another sample is needed.
    /// At zero motion we keep the message fully readable until its removal.
    fn sample(self, age: Duration) -> (f32, Duration) {
        use egui_animation::easing::{cubic_out, quad_in_out};
        const TICK: Duration = Duration::from_millis(17);

        let remaining = TTL.saturating_sub(age);
        if age < self.enter {
            let t = age.as_secs_f32() / self.enter.as_secs_f32();
            (cubic_out(t), TICK.min(self.enter - age))
        } else if !self.exit.is_zero() && remaining <= self.exit {
            let t = remaining.as_secs_f32() / self.exit.as_secs_f32();
            (quad_in_out(t), TICK.min(remaining))
        } else {
            (1.0, remaining.saturating_sub(self.exit))
        }
    }
}

/// Отрисовка тостов поверх всего UI. Плашки не перехватывают мышь.
pub fn draw_toasts(ctx: &egui::Context, toasts: &mut Vec<Toast>) {
    if toasts.is_empty() {
        return;
    }
    let now = Instant::now();
    toasts.retain(|t| now.duration_since(t.born) < TTL);
    if toasts.is_empty() {
        return;
    }

    egui::Area::new(egui::Id::new("editor_toasts"))
        .order(egui::Order::Foreground)
        .anchor(Align2::RIGHT_BOTTOM, [-24.0, -24.0])
        .interactable(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            let motion = ToastMotion::new(ui.style().animation_time);
            let mut next_wake = Duration::MAX;
            for toast in toasts.iter().rev() {
                let age = now.duration_since(toast.born);
                let (opacity, tick) = motion.sample(age);
                let rect = draw_toast(ui, toast, opacity);
                let delay = if ui.is_rect_visible(rect) {
                    tick
                } else {
                    TTL - age
                };
                next_wake = next_wake.min(delay);
            }
            ctx.request_repaint_after(next_wake);
        });
}

fn draw_toast(ui: &mut egui::Ui, toast: &Toast, opacity: f32) -> egui::Rect {
    let color = toast.kind.color();
    egui::Frame::NONE
        .fill(ui.visuals().window_fill.gamma_multiply(0.92 * opacity))
        .stroke(Stroke::new(1.0, color.gamma_multiply(opacity)))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                paint_label(
                    ui,
                    RichText::new(toast.kind.marker()).size(15.0),
                    color.gamma_multiply(opacity),
                );
                paint_label(
                    ui,
                    RichText::new(&toast.text).size(13.0),
                    crate::theme::TEXT_STRONG.gamma_multiply(opacity),
                );
            });
        })
        .response
        .rect
}

/// Keep color out of the text layout key. Setting opacity on the whole Ui
/// would clone and recolor cached glyph meshes as well (egui 0.36).
fn paint_label(ui: &mut egui::Ui, text: RichText, color: egui::Color32) {
    let (pos, galley, response) = egui::Label::new(text).selectable(false).layout_in_ui(ui);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), galley.text())
    });
    if ui.is_rect_visible(response.rect) {
        ui.painter()
            .galley_with_override_text_color(pos, galley, color);
    }
}

#[cfg(test)]
mod tests;
