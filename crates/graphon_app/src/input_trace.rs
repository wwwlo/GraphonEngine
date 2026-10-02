//! Трасса ввода мыши (диагностика этапа 30): куда уходят события и что их
//! глотает. Включается переменной окружения `GRAPHON_INPUT_TRACE=1` — вне
//! смоков ни одной лишней строки в логе.
//!
//! Три среза: `window_event` (кнопка/точка/флаг egui `consumed`), полный
//! гейт-срез на ПКМ-press (interact_pos, верхний слой в точке, флаги
//! wants/over/using) и `dump_areas` (все egui-Area с прямоугольниками).

use std::sync::OnceLock;

/// Трасса включена (`GRAPHON_INPUT_TRACE=1`). Читается один раз.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("GRAPHON_INPUT_TRACE").as_deref() == Ok("1"))
}

/// Известные Id Area (создатели в коде) — для читаемости дампа.
const KNOWN_AREAS: &[(&str, &str)] = &[
    ("editor_gizmo", "gizmo"),
    ("editor_icons", "icons"),
    ("editor_box_select", "box_select"),
    ("window_toggles", "toggles"),
    ("details_toggle", "details_toggle"),
    ("outliner_toggle", "outliner_toggle"),
    ("GraphonEngine", "win_main"),
    ("История", "win_history"),
    ("Освещение", "win_lights"),
    ("Звук", "win_sound"),
    ("Анимация", "win_anim"),
    ("Параметры", "win_details"),
    ("Иерархия", "win_outliner"),
    ("Ассеты", "win_browser"),
    ("Частицы", "win_particles"),
    ("Переименовать", "win_rename"),
];

fn known_name(id: egui::Id) -> String {
    let s = id.short_debug_format().to_string();
    for (raw, name) in KNOWN_AREAS {
        if egui::Id::new(*raw).short_debug_format().to_string() == s {
            return name.to_string();
        }
    }
    s
}

/// Срез события окна: только мышиные — остальные шум не создают.
/// `grab`/`playing` — состояние камеры-приложения на момент события.
/// На ПКМ-press дополнительно печатается полный срез гейта egui.
pub fn window_event(
    ctx: Option<&egui::Context>,
    event: &winit::event::WindowEvent,
    consumed: bool,
    grab: &str,
    playing: bool,
) {
    if !enabled() {
        return;
    }
    use winit::event::ElementState::Pressed;
    use winit::event::MouseButton::Right;
    use winit::event::WindowEvent as E;
    match event {
        E::MouseInput { state, button, .. } => {
            log::info!(
                "[input] MouseInput {button:?} {state:?} consumed={consumed} grab={grab} playing={playing}"
            );
            if *state == Pressed && *button == Right {
                if let Some(ctx) = ctx {
                    pointer_slice(ctx);
                }
            }
        }
        E::MouseWheel { delta, .. } => log::info!(
            "[input] MouseWheel {delta:?} consumed={consumed} grab={grab} playing={playing}"
        ),
        E::CursorMoved { position, .. } => log::info!(
            "[input] CursorMoved {:.0},{:.0} consumed={consumed} grab={grab}",
            position.x,
            position.y
        ),
        _ => {}
    }
}

/// Полный срез гейта egui в момент события: позиция указателя, верхний
/// слой в точке (имя/порядок/rect), флаги wants/over/using.
fn pointer_slice(ctx: &egui::Context) {
    let pos = ctx.input(|i| i.pointer.interact_pos());
    let latest = ctx.input(|i| i.pointer.latest_pos());
    let any_down = ctx.input(|i| i.pointer.any_down());
    let layer = pos.and_then(|p| ctx.layer_id_at(p));
    let layer_desc = layer.map(|l| {
        let rect = egui::AreaState::load(ctx, l.id).map(|s| s.rect());
        match rect {
            Some(r) => format!(
                "{}({:?}) {:.0}x{:.0}@{:.0},{:.0}",
                known_name(l.id),
                l.order,
                r.width(),
                r.height(),
                r.min.x,
                r.min.y
            ),
            None => format!("{}({:?}) без rect", known_name(l.id), l.order),
        }
    });
    log::info!(
        "[input] slice: interact={pos:?} latest={latest:?} any_down={any_down} layer_at={layer_desc:?} over_egui={} using_pointer={} wants_pointer={}",
        ctx.is_pointer_over_egui(),
        ctx.egui_is_using_pointer(),
        ctx.egui_wants_pointer_input()
    );
}

/// Дамп всех egui-Area прошлого кадра: имя, порядок, прямоугольник,
/// интерактивность. Панели egui 0.36 (тулбар, доки) — НЕ Area и в списке
/// не появятся: их съедание видно по `consumed` в `window_event`.
pub fn dump_areas(ctx: &egui::Context) {
    if !enabled() {
        return;
    }
    let wants_pointer = ctx.egui_wants_pointer_input();
    let ids: Vec<_> = ctx.memory(|m| m.layer_ids().collect());
    let mut rows: Vec<String> = Vec::new();
    for layer in &ids {
        let Some(state) = egui::AreaState::load(ctx, layer.id) else {
            continue;
        };
        let r = state.rect();
        rows.push(format!(
            "{}({:?}) {:.0}x{:.0}@{:.0},{:.0} inter={}",
            known_name(layer.id),
            layer.order,
            r.width(),
            r.height(),
            r.min.x,
            r.min.y,
            state.interactable
        ));
    }
    rows.sort();
    log::info!(
        "[input] areas ({}): {}; wants_pointer={wants_pointer}",
        rows.len(),
        rows.join(" | ")
    );
}
