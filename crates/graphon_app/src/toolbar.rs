//! Верхняя панель-тулбар (этап 28): кнопка входа/выхода из игрового режима.
//!
//! Панель постоянная — без флага видимости и без записи в настройки:
//! F1 (`session.visible`) прячет её вместе со всем UI редактора.

use crate::editor::EditorSession;
use crate::world::World;

const HINT: &str = "идёт игра: WASD+мышь (ПКМ), Esc — выход";

/// Кнопка «Играть/Стоп» по центру верхней полосы экрана. Возвращает
/// прямоугольник панели (пойнты egui) — для гейта мыши ui_rects (30b).
pub fn toolbar_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    let resp = egui::Panel::top("play_toolbar")
        .resizable(false)
        .exact_size(30.0)
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                let playing = world.playing;
                let label = if playing { "⏹ Стоп" } else { "▶ Играть" };

                // Центрирование по горизонтали — вручную: в egui 0.36
                // main_align горизонтальных раскладок игнорируется, Placer
                // жёстко ставит LEFT (layout.rs, next_frame_ignore_wrap).
                // Ширина ряда — по галеям текста (strong не меняет ширину).
                let button_font = ui.style().text_styles[&egui::TextStyle::Button].clone();
                let button_w = ui
                    .painter()
                    .layout_no_wrap(label.to_owned(), button_font, egui::Color32::WHITE)
                    .size()
                    .x
                    + 2.0 * ui.spacing().button_padding.x;
                let row_w = if playing {
                    let body_font = ui.style().text_styles[&egui::TextStyle::Body].clone();
                    let hint_w = ui
                        .painter()
                        .layout_no_wrap(HINT.to_owned(), body_font, egui::Color32::WHITE)
                        .size()
                        .x;
                    button_w + ui.spacing().item_spacing.x + hint_w
                } else {
                    button_w
                };
                let offset = ((ui.available_width() - row_w) / 2.0).max(0.0);
                ui.add_space(offset);

                let mut button = egui::Button::new(egui::RichText::new(label).strong());
                if playing {
                    button = button.fill(egui::Color32::from_rgb(0x1e, 0x60, 0x9e));
                }
                if ui
                    .add(button)
                    .on_hover_text("F5 — переключить · Esc — выход в редактор")
                    .clicked()
                {
                    session.toggle_play(world);
                }
                if playing {
                    ui.colored_label(egui::Color32::from_rgb(0x38, 0xa0, 0xff), HINT);
                }
            });
        });
    Some(resp.response.rect)
}
