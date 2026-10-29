//! Рельсы-вкладки у левого и правого края окна (образец — вертикальные
//! мини-тулбары Substance Painter): узкая колонка иконок, клик тогглит
//! соответствующую док-панель, активная вкладка подсвечена акцентом.
//!
//! Рельсы — обычные egui::Panel из док-блока (НЕ Area): левая показывается
//! первой, поэтому левые доки начинаются правее неё; правая — до правых
//! доков, поэтому прилегает к правому краю. Видны всегда — панель открыта,
//! закрыта или плавает.

use egui::{vec2, Rect, Sense, Stroke, StrokeKind};

use crate::editor::EditorSession;
use crate::theme::{ACCENT, HOVER_BG};

/// Ширина рельсы (28px вкладка + поля панели).
const RAIL_W: f32 = 40.0;
const TAB: f32 = 28.0;

/// Левая рельса: вкладка «Параметры».
pub fn left_rail_ui(ui: &mut egui::Ui, session: &mut EditorSession) -> Option<Rect> {
    let resp = egui::Panel::left("rail_left")
        .resizable(false)
        .exact_size(RAIL_W)
        .show(ui, |ui| {
            ui.add_space(4.0);
            if rail_tab_ui(
                ui,
                "Параметры (Ctrl+I)",
                session.details.open,
                crate::details::paint_sliders_icon,
            ) {
                session.details.open = !session.details.open;
            }
        });
    Some(resp.response.rect)
}

/// Правая рельса: вкладка «Иерархия». Показывается ДО правых доков —
/// прилегает к правому краю, доки открываются левее неё.
pub fn right_rail_ui(ui: &mut egui::Ui, session: &mut EditorSession) -> Option<Rect> {
    let resp = egui::Panel::right("rail_right")
        .resizable(false)
        .exact_size(RAIL_W)
        .show(ui, |ui| {
            ui.add_space(4.0);
            if rail_tab_ui(
                ui,
                "Иерархия (Ctrl+H)",
                session.outliner.open,
                crate::outliner::paint_hierarchy_icon,
            ) {
                session.outliner.open = !session.outliner.open;
            }
            ui.add_space(4.0);
            // Тогглы окон редактора — теми же вкладками (раньше Area у
            // правого края наезжала на рельсу).
            crate::editor::window_toggles_rail_ui(ui, session);
        });
    // egui 0.36: response.rect правых панелей — OUTER (с маржиной рамки,
    // ~5px за краем экрана); раскладка и клип при этом корректны.
    Some(resp.response.rect)
}

/// Квадратная вкладка-иконка рельсы; true — клик. Рисование — паттерн
/// вкладок «Параметров» (details::tab_button_ui): ховер-подложка, акцентная
/// рамка у активной, иконка красится по флагу.
pub(crate) fn rail_tab_ui(
    ui: &mut egui::Ui,
    tooltip: &str,
    active: bool,
    paint: impl FnOnce(&egui::Painter, Rect, bool),
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(TAB, TAB), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, HOVER_BG);
    }
    if active {
        ui.painter()
            .rect_stroke(rect, 4.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
    }
    paint(ui.painter(), rect, active);
    resp.on_hover_text(tooltip).clicked()
}

#[cfg(test)]
mod tests {
    /// Страж раскладки рельс: левая — у левого края ПОД лентой ribbon,
    /// правая — полосой у правого края (± маржина рамки: response.rect
    /// правых панелей в egui 0.36 шире тела на ~5px); док-панели прилегают
    /// к своим рельсам («Параметры» правее левой, «Иерархия» левее правой,
    /// в правой части).
    #[test]
    fn rails_flank_screen_and_panels_attach() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.outliner.open = true;
        session.outliner.docked = true;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut full = ctx.run_ui(raw, |ui| {
            // Как в док-блоке frame.rs: панели в КОРНЕВОМ ui, без CentralPanel
            // (его поля сдвигают края — рельса должна прилегать к экрану).
            let ribbon = crate::ribbon::ribbon_ui(ui, &mut world, &mut session, false)
                .expect("ленту ribbon");
            let rail_left = super::left_rail_ui(ui, &mut session).expect("левая рельса");
            let details = crate::details::docked_ui(ui, &mut world, &mut session)
                .expect("«Параметры» в доке");
            let rail_right = super::right_rail_ui(ui, &mut session).expect("правая рельса");
            let outliner =
                crate::outliner::docked_ui(ui, &mut world, &mut session).expect("Иерархия");
            let screen = ui.ctx().viewport_rect();

            assert!(
                rail_left.left() == 0.0 && rail_left.top() >= ribbon.bottom() - 1.0,
                "левая рельса не у края/под лентой: {rail_left:?}, лента {ribbon:?}"
            );
            // Полоса RAIL_W у правого края; response.rect правых панелей
            // шире тела на маржину рамки (~5px за краем) — допуск.
            assert!(
                (rail_right.right() - screen.right()).abs() <= 6.0
                    && rail_right.left() >= screen.right() - super::RAIL_W - 6.0,
                "правая рельса не у правого края: {rail_right:?}, экран {screen:?}"
            );
            assert!(
                details.left() >= rail_left.right() - 1.0,
                "«Параметры» не прилегает к левой рельсе: {details:?} vs {rail_left:?}"
            );
            assert!(
                outliner.right() <= rail_right.left() + 1.0,
                "«Иерархия» не прилегает к правой рельсе: {outliner:?} vs {rail_right:?}"
            );
            assert!(
                outliner.left() > details.right(),
                "«Иерархия» не в правой половине: {outliner:?} vs {details:?}"
            );
        });
        full.textures_delta.clear();
    }
}
