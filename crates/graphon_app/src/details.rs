//! Панель «Сведения» (этап 11): аналог Details из Unreal Engine — приколотый
//! слева док со свойствами выделенного объекта (имя, трансформ, материал —
//! прежний инспектор [`inspect_object`]), с подсказкой при пустом выделении.
//!
//! Иконка-переключатель в левом верхнем углу видна всегда (панель открыта
//! или нет) — клик тогглит панель. Иконка рисуется ПОСЛЕ панели и потому
//! забирает клики в своём углу.

use egui::{Align2, Color32, Id, Rect, Sense, Stroke, StrokeKind, vec2};

use crate::editor::{EditorSession, inspect_camera, inspect_group, inspect_object};
use crate::world::World;

const ACCENT: Color32 = Color32::from_rgb(0x38, 0xa0, 0xff);
const GHOST: Color32 = Color32::from_rgb(0x8a, 0x8e, 0x96);
const HOVER_BG: Color32 = Color32::from_rgb(0x37, 0x39, 0x3d);

/// Состояние панели «Сведения» (живёт в EditorSession).
#[derive(Default)]
pub struct Details {
    /// Панель показана (Ctrl+I / иконка в левом верхнем углу).
    pub open: bool,
}

impl Details {
    /// Панель открыта по умолчанию — преемник плавающего инспектора.
    pub fn new() -> Self {
        Self { open: true }
    }
}

/// Кадр панели «Сведения»: левый док (резервируется до гизмо и окон).
pub fn panel_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::Panel::left("details_panel")
        .resizable(true)
        .default_size(260.0)
        .min_size(180.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Слева в углу — иконка-тоггл (Area поверх панели): отступ.
                ui.add_space(26.0);
                ui.label(egui::RichText::new("Сведения").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Место под угловую иконку-переключатель (рисуется поверх).
                    ui.add_space(26.0);
                    match (session.selected, session.selected_group, session.selected_camera) {
                        (Some(idx), _, _) if idx < world.instances.len() => {
                            ui.small(format!("[{}] id {}", idx, world.instances[idx].id));
                        }
                        (None, Some(gi), _) if gi < world.groups.len() => {
                            ui.small(format!("[{}] id {}", gi, world.groups[gi].id));
                        }
                        (None, None, Some(ci)) if ci < world.cameras.len() => {
                            ui.small(format!("[{}] id {}", ci, world.cameras[ci].id));
                        }
                        _ => {
                            ui.small("нет выбора");
                        }
                    }
                });
            });
            ui.separator();

            // Невалидный индекс (узел удалён) — снять выделение.
            if let Some(idx) = session.selected {
                if idx >= world.instances.len() {
                    session.selected = None;
                }
            }
            if let Some(gi) = session.selected_group {
                if gi >= world.groups.len() {
                    session.selected_group = None;
                }
            }
            if let Some(ci) = session.selected_camera {
                if ci >= world.cameras.len() {
                    session.selected_camera = None;
                }
            }
            // Объект имеет приоритет: клик по вьюпорту всегда выделяет объект.
            match (session.selected, session.selected_group, session.selected_camera) {
                (Some(idx), _, _) => inspect_object(ui, world, idx, session),
                (None, Some(gi), _) => inspect_group(ui, world, gi, session),
                (None, None, Some(ci)) => inspect_camera(ui, world, ci, session),
                (None, None, None) => {
                    ui.add_space(8.0);
                    ui.small("Выберите объект —");
                    ui.small("ЛКМ по вьюпорту или");
                    ui.small("строка в «Иерархии».");
                }
            }
        });
}

/// Иконка-переключатель панели (левый верхний угол, видна всегда).
pub fn toggle_ui(ctx: &egui::Context, session: &mut EditorSession) {
    egui::Area::new(Id::new("details_toggle"))
        .anchor(Align2::LEFT_TOP, vec2(8.0, 8.0))
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, 4.0, HOVER_BG);
            }
            if session.details.open {
                ui.painter()
                    .rect_stroke(rect, 4.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
            }
            paint_sliders_icon(ui.painter(), rect, session.details.open);
            if resp.clicked() {
                session.details.open = !session.details.open;
            }
            resp.on_hover_text("Сведения (Ctrl+I)");
        });
}

/// Мини-иконка «ползунки» (Details): три линии с ручками на разных уровнях.
fn paint_sliders_icon(p: &egui::Painter, rect: Rect, active: bool) {
    let c = |x: f32, y: f32| egui::pos2(rect.left() + x, rect.top() + y);
    let color = if active { ACCENT } else { GHOST };
    let line = Stroke::new(1.5, color);
    for (i, y) in [6.0f32, 11.0, 16.0].into_iter().enumerate() {
        let knob_x = [7.0f32, 15.0, 10.0][i];
        p.add(egui::Shape::line_segment([c(4.0, y), c(18.0, y)], line));
        p.circle_filled(c(knob_x, y), 2.5, color);
    }
}
