//! Панель «Сведения» (этап 11): аналог Details из Unreal Engine — приколотый
//! слева док со свойствами выделенного объекта (имя, трансформ, материал —
//! прежний инспектор [`inspect_object`]), с подсказкой при пустом выделении.
//!
//! Иконка-переключатель в левом верхнем углу видна всегда (панель открыта
//! или нет) — клик тогглит панель. Иконка рисуется ПОСЛЕ панели и потому
//! забирает клики в своём углу.

use egui::{Align2, Color32, Id, Rect, Sense, Stroke, StrokeKind, vec2};

use crate::editor::{
    EditorSession, inspect_camera, inspect_decal, inspect_emitter, inspect_group, inspect_light,
    inspect_object, inspect_particles,
};
use crate::world::{EntitySlot, World};

const ACCENT: Color32 = Color32::from_rgb(0x38, 0xa0, 0xff);
const GHOST: Color32 = Color32::from_rgb(0x8a, 0x8e, 0x96);
const HOVER_BG: Color32 = Color32::from_rgb(0x37, 0x39, 0x3d);

/// Состояние панели «Сведения» (живёт в EditorSession).
#[derive(Default)]
pub struct Details {
    /// Панель показана (Ctrl+I / иконка в левом верхнем углу).
    pub open: bool,
    /// Прикреплена левым доком (этап 29); false — плавающее окно.
    pub docked: bool,
}

impl Details {
    /// Панель открыта и прикреплена по умолчанию — преемник плавающего
    /// инспектора.
    pub fn new() -> Self {
        Self { open: true, docked: true }
    }
}

/// Кадр «Сведений» из док-блока (этап 29): левый док, вызывается ДО любых
/// Areas. None — панель не прикреплена (или закрыта) и здесь не рисуется.
pub fn docked_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) -> Option<egui::Rect> {
    if !(session.details.open && session.details.docked) {
        return None;
    }
    let resp = egui::Panel::left("details_panel")
        .resizable(true)
        .default_size(260.0)
        .min_size(180.0)
        .show(ui, |ui| body_ui(ui, world, session));
    Some(resp.response.rect)
}

/// Плавающее окно «Сведения» (этап 29) — из плавающей секции, после Areas.
pub fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    if !(session.details.open && !session.details.docked) {
        return;
    }
    let mut open = session.details.open;
    let resp = egui::Window::new("Сведения")
        .open(&mut open)
        .collapsible(false)
        .default_width(280.0)
        .default_pos([300.0, 80.0])
        .show(ui, |ui| body_ui(ui, world, session));
    session.details.open = open;
    // Пин в заголовке: прикрепить левым доком.
    if let Some(rect) = resp.map(|r| r.response.rect) {
        if crate::editor::pin_overlay_ui(ui, "pin_details_float", rect, false, "Прикрепить «Сведения»", 52.0) {
            session.details.docked = true;
        }
    }
}

fn body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    ui.horizontal(|ui| {
        // Слева в углу — иконка-тоггл (Area поверх панели): отступ.
        ui.add_space(26.0);
        ui.label(egui::RichText::new("Сведения").strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Место под угловую иконку-переключатель и пин открепления
            // (рисуются поверх; в доке — шире).
            ui.add_space(if session.details.docked { 40.0 } else { 26.0 });
            // «Висячие» индексы (узел удалён) снимаются до диспетчера.
            session.clear_stale_selection(world);
            match session.anchor_slot(world).and_then(|s| {
                world.get_entity(s).map(|v| (s, v.id()))
            }) {
                Some((slot, id)) => {
                    ui.small(format!("[{}] id {}", slot_index(slot), id));
                }
                None => {
                    ui.small("нет выбора");
                }
            }
        });
    });
    ui.separator();

    // Диспетчер (этап 26): якорь любого из семи типов.
    match session.anchor_slot(world) {
        Some(EntitySlot::Object(idx)) => inspect_object(ui, world, idx, session),
        Some(EntitySlot::Group(gi)) => inspect_group(ui, world, gi, session),
        Some(EntitySlot::Light(li)) => inspect_light(ui, world, li, session),
        Some(EntitySlot::Emitter(ei)) => inspect_emitter(ui, world, ei, session),
        Some(EntitySlot::Particles(pi)) => inspect_particles(ui, world, pi, session),
        Some(EntitySlot::Decal(di)) => inspect_decal(ui, world, di, session),
        Some(EntitySlot::Camera(ci)) => inspect_camera(ui, world, ci, session),
        None => {
            ui.add_space(8.0);
            ui.small("Выберите объект —");
            ui.small("ЛКМ по вьюпорту или");
            ui.small("строка в «Иерархии».");
        }
    }
}

/// Индекс сущности внутри слота — для заголовка панели.
fn slot_index(slot: EntitySlot) -> usize {
    match slot {
        EntitySlot::Object(i)
        | EntitySlot::Light(i)
        | EntitySlot::Decal(i)
        | EntitySlot::Emitter(i)
        | EntitySlot::Particles(i)
        | EntitySlot::Group(i)
        | EntitySlot::Camera(i) => i,
    }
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
