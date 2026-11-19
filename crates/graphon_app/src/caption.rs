//! Кастомный кэпшен рамлесс-окна: строка заголовка живёт в строке табов
//! ленты, невидимые грипсы ресайза — по краям экрана.
//!
//! Окно создаётся без рамки (`with_decorations(false)` в main.rs;
//! `window.native_frame: true` в YAML настроек — откат к рамке ОС, тогда
//! этот модуль не работает). Управление окном — через
//! `egui::ViewportCommand`: egui-winit сам исполняет StartDrag /
//! BeginResize / Minimized / Maximized, но ViewportCommand::Close лишь
//! ставит флаг `close_requested` — реальное закрытие делает main.rs после
//! кадра (тем же путём, что обработчик CloseRequested).

use crate::editor::EditorSession;
use crate::theme;
use crate::world::World;
use egui::{Align2, CursorIcon, ViewportCommand};

/// Красная подсветка кнопки «Закрыть» (как у нативного кэпшена Windows).
const CLOSE_HOVER: egui::Color32 = egui::Color32::from_rgb(0xc4, 0x3c, 0x3c);
/// Подсветка min/max — общий hover-фон темы.
const BTN_HOVER: egui::Color32 = theme::HOVER_BG;
/// Ширина кнопок кэпшена (как в нативной рамке).
const BTN_W: f32 = 46.0;
/// Толщина грипс-полосы ресайза у краёв экрана (points).
const GRIP: f32 = 5.0;

/// Полоса кэпшена: вызывается из строки табов ленты при рамлесс-окне и
/// забирает весь остаток строки. Свободное место — мишень перетаскивания
/// окна (двойной клик — максимизация/возврат), имя сцены по центру,
/// справа — кнопки сворачивания ленты и min/max/close.
pub fn caption_strip_ui(ui: &mut egui::Ui, world: &World, session: &mut EditorSession) {
    let strip = ui.available_rect_before_wrap();
    let (strip, drag) = ui.allocate_exact_size(strip.size(), egui::Sense::click_and_drag());
    let ctx = ui.ctx().clone();

    // Имя сцены по центру: заголовок окна ОС виден только в панели задач.
    // ● — несохранённые правки (любой сцены набора), +N — аддитивный
    // набор мультисцены (МС-4).
    if strip.width() > 120.0 {
        let scene = std::path::Path::new(&world.scene_path)
            .file_stem()
            .map_or_else(
                || "нет сцены".to_string(),
                |s| s.to_string_lossy().into_owned(),
            );
        let scene = if session.scenes.len() > 1 {
            format!("{scene} +{}", session.scenes.len() - 1)
        } else {
            scene
        };
        let scene = if session.any_dirty() {
            format!("{scene} ●")
        } else {
            scene
        };
        ui.painter().text(
            strip.center(),
            Align2::CENTER_CENTER,
            scene,
            egui::FontId::proportional(12.0),
            theme::ICON_FAINT,
        );
    }

    if drag.drag_started() {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if drag.double_clicked() {
        toggle_maximize(&ctx);
    }
    drag.on_hover_text("Перетащить окно · двойной клик — развернуть/вернуть");

    // Кнопки поверх полосы драга: дочерний Ui на том же rect — в egui
    // последняя добавленная мишень перекрывает родительскую, поэтому клик
    // по кнопке не драгает окно. right_to_left: первой у правого края —
    // «Закрыть», последней — сворачивание ленты.
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(strip)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            caption_btn(ui, "✕", "Закрыть", CLOSE_HOVER, |ctx| {
                ctx.send_viewport_cmd(ViewportCommand::Close)
            });
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            let (label, tip) = if maximized {
                ("❐", "Вернуть размер окна")
            } else {
                ("▢", "Развернуть окно")
            };
            caption_btn(ui, label, tip, BTN_HOVER, move |ctx| {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized))
            });
            caption_btn(ui, "—", "Свернуть", BTN_HOVER, |ctx| {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true))
            });
            crate::ribbon::collapse_btn(ui, session);
        },
    );
}

/// Невидимые грипсы ресайза по краям окна: у рамлесс нет рамки ОС, ресайз
/// дают полосы-мишени с курсорами-стрелками; драг шлёт
/// ViewportCommand::BeginResize (winit drag_resize_window). В maximized /
/// fullscreen не рисуются: грани прижаты к экрану, ресайз бессмысленен.
/// Area в Order::Middle (ниже Foreground-попапов и тостов; панели-доки —
/// корневой слой, Areas всегда над ними). Добавляется в кадре после
/// плавающих окон и до попапов: у попапа у экранного края грипс перекроет
/// его краевые 5px — допустимо.
pub fn resize_grips_ui(ctx: &egui::Context) {
    let (maximized, fullscreen) = ctx.input(|i| (i.viewport().maximized, i.viewport().fullscreen));
    if maximized.unwrap_or(false) || fullscreen.unwrap_or(false) {
        return;
    }
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let (g, min) = (GRIP, screen.min);
    let (w, h) = (screen.width(), screen.height());
    use egui::viewport::ResizeDirection as Rd;
    let grips: [(egui::Rect, CursorIcon, Rd); 8] = [
        (
            egui::Rect::from_min_size(min + egui::vec2(g, 0.0), egui::vec2(w - 2.0 * g, g)),
            CursorIcon::ResizeNorth,
            Rd::North,
        ),
        (
            egui::Rect::from_min_size(min + egui::vec2(g, h - g), egui::vec2(w - 2.0 * g, g)),
            CursorIcon::ResizeSouth,
            Rd::South,
        ),
        (
            egui::Rect::from_min_size(min + egui::vec2(0.0, g), egui::vec2(g, h - 2.0 * g)),
            CursorIcon::ResizeWest,
            Rd::West,
        ),
        (
            egui::Rect::from_min_size(min + egui::vec2(w - g, g), egui::vec2(g, h - 2.0 * g)),
            CursorIcon::ResizeEast,
            Rd::East,
        ),
        (
            egui::Rect::from_min_size(min, egui::vec2(g, g)),
            CursorIcon::ResizeNorthWest,
            Rd::NorthWest,
        ),
        (
            egui::Rect::from_min_size(min + egui::vec2(w - g, 0.0), egui::vec2(g, g)),
            CursorIcon::ResizeNorthEast,
            Rd::NorthEast,
        ),
        (
            egui::Rect::from_min_size(min + egui::vec2(0.0, h - g), egui::vec2(g, g)),
            CursorIcon::ResizeSouthWest,
            Rd::SouthWest,
        ),
        (
            egui::Rect::from_min_size(min + egui::vec2(w - g, h - g), egui::vec2(g, g)),
            CursorIcon::ResizeSouthEast,
            Rd::SouthEast,
        ),
    ];
    egui::Area::new(egui::Id::new("chrome_resize_grips"))
        .order(egui::Order::Middle)
        .interactable(true)
        .fixed_pos(min)
        .show(ctx, |ui| {
            for (i, (rect, cursor, dir)) in grips.iter().enumerate() {
                let resp = ui.interact(*rect, ui.id().with(i), egui::Sense::click_and_drag());
                let resp = resp.on_hover_cursor(*cursor);
                if resp.drag_started() {
                    ctx.send_viewport_cmd(ViewportCommand::BeginResize(*dir));
                }
            }
        });
}

/// Максимизация/возврат: текущее состояние — из ViewportInfo (обновляет
/// egui-winit по событиям окна), команда — ViewportCommand::Maximized.
fn toggle_maximize(ctx: &egui::Context) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
}

/// Кнопка кэпшена: ручная отрисовка — заливка ховера рисуется в том же
/// кадре, без лага (отклик как у нативных кнопок ОС).
fn caption_btn(
    ui: &mut egui::Ui,
    label: &str,
    tip: &str,
    hover_fill: egui::Color32,
    on_click: impl FnOnce(&egui::Context),
) {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(BTN_W, ui.available_height()),
        egui::Sense::click(),
    );
    if ui.is_rect_visible(rect) {
        if resp.hovered() || resp.is_pointer_button_down_on() {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::ZERO, hover_fill);
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(13.0),
            if resp.hovered() {
                theme::TEXT_STRONG
            } else {
                theme::GHOST
            },
        );
    }
    let resp = resp.on_hover_text(tip);
    if resp.clicked() {
        on_click(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    //! Страж кастомного кэпшена: синтетические события указателя по
    //! координатам кнопок — без оконной системы. Проверяет, что мишени
    //! кнопок перекрывают полосу драга (hit-test egui) и что в выводе
    //! кадра появляются нужные ViewportCommand (egui-winit их исполнит).

    use super::*;

    const W: f32 = 1600.0;
    const H: f32 = 900.0;

    fn screen() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(W, H))
    }

    /// ViewportCommand кадра: egui 0.36 кладёт их в вывод корневого вьюпорта.
    fn cmds(full: &egui::FullOutput) -> &[egui::ViewportCommand] {
        &full.viewport_output[&egui::ViewportId::ROOT].commands
    }

    /// Кадр с дропом дельт текстур (textures_delta обязан быть обработан;
    /// в тесте рендера нет — чистим, как в стражах ribbon/rails).
    fn run(
        ctx: &egui::Context,
        raw: egui::RawInput,
        mut f: impl FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        let mut full = ctx.run_ui(raw, f);
        full.textures_delta.clear();
        full
    }

    fn click_events(x: f32, y: f32) -> Vec<egui::Event> {
        let pos = egui::pos2(x, y);
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    /// Кнопки кэпшена: «✕»/«▢»/«—» у правого края строки табов шлют
    /// Close/Maximized/Minimized; двойной клик по свободной полосе —
    /// Maximized(true) (в тесте окно не максимизировано).
    /// Координаты кликов — центры кнопок шириной BTN_W=46, уложенных
    /// right_to_left от правого края полосы (W-8) с питчем BTN_W +
    /// item_spacing.x строки табов (10): «✕» в W-31, «▢» в W-87,
    /// «—» в W-143. Смена спейсинга строки сдвигает кнопки — поправь
    /// и эти константы.
    #[test]
    fn caption_buttons_send_viewport_commands() {
        let mut session = crate::editor::test_session();
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        // Кадр 0: мишени кнопок регистрируются в памяти egui.
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(screen());
        run(&ctx, raw, |ui| {
            crate::ribbon::ribbon_ui(ui, &mut world, &mut session, true);
        });

        let clicks: Vec<(f32, f32, fn(&egui::ViewportCommand) -> bool, &str)> = vec![
            (
                W - 31.0,
                15.0,
                |c| matches!(c, egui::ViewportCommand::Close),
                "«✕» → Close",
            ),
            (
                W - 87.0,
                15.0,
                |c| matches!(c, egui::ViewportCommand::Maximized(true)),
                "«▢» → Maximized(true)",
            ),
            (
                W - 143.0,
                15.0,
                |c| matches!(c, egui::ViewportCommand::Minimized(true)),
                "«—» → Minimized(true)",
            ),
        ];
        for (i, (x, y, pred, what)) in clicks.iter().enumerate() {
            // Сначала ховер-кадр (мишень кнопки активна), затем клик-кадр.
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(screen());
            raw.time = Some(1.0 + i as f64);
            raw.events = vec![egui::Event::PointerMoved(egui::pos2(*x, *y))];
            run(&ctx, raw, |ui| {
                crate::ribbon::ribbon_ui(ui, &mut world, &mut session, true);
            });
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(screen());
            raw.time = Some(1.5 + i as f64);
            raw.events = click_events(*x, *y);
            let full = run(&ctx, raw, |ui| {
                crate::ribbon::ribbon_ui(ui, &mut world, &mut session, true);
            });
            assert!(
                cmds(&full).iter().any(pred),
                "{what}: команда не пришла (cmds {:?})",
                cmds(&full)
            );
        }

        // Двойной клик по свободной полосе (между командами и кнопками):
        // press/release ×2 в пределах окна мультиклика egui.
        // Координаты НЕ должны пересекаться с табами/кнопками при W=1600.
        let pos = egui::pos2(W - 400.0, 15.0);
        let seq = [true, false, true, false];
        let mut full = None;
        for (i, pressed) in seq.into_iter().enumerate() {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(screen());
            raw.time = Some(10.0 + i as f64 * 0.08);
            raw.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            full = Some(run(&ctx, raw, |ui| {
                crate::ribbon::ribbon_ui(ui, &mut world, &mut session, true);
            }));
        }
        let full = full.unwrap();
        assert!(
            cmds(&full)
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::Maximized(true))),
            "двойной клик по полосе: Maximized(true) не пришёл ({:?})",
            cmds(&full)
        );
    }

    /// Грипсы ресайза: нажатие у правого края + движение → BeginResize(East);
    /// при maximized грипсы не рисуются и команда не уходит.
    #[test]
    fn grips_begin_resize_and_hide_when_maximized() {
        let ctx = egui::Context::default();
        let draw = |ctx: &egui::Context| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(screen());
            run(ctx, raw, |ui| resize_grips_ui(ui.ctx()));
        };
        draw(&ctx);
        // Наведение + нажатие у правого края.
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(screen());
        raw.events = vec![egui::Event::PointerMoved(egui::pos2(W - 2.0, H / 2.0))];
        run(&ctx, raw, |ui| resize_grips_ui(ui.ctx()));
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(screen());
        let pos = egui::pos2(W - 2.0, H / 2.0);
        raw.events = vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }];
        run(&ctx, raw, |ui| resize_grips_ui(ui.ctx()));
        // Движение с зажатой кнопкой → drag_started → BeginResize.
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(screen());
        raw.events = vec![
            egui::Event::PointerMoved(egui::pos2(W + 20.0, H / 2.0)),
            egui::Event::PointerMoved(egui::pos2(W + 40.0, H / 2.0)),
        ];
        let full = run(&ctx, raw, |ui| resize_grips_ui(ui.ctx()));
        assert!(
            cmds(&full).iter().any(|c| matches!(
                c,
                egui::ViewportCommand::BeginResize(egui::viewport::ResizeDirection::East)
            )),
            "BeginResize(East) не пришёл ({:?})",
            cmds(&full)
        );

        // Maximised: грипсов нет — та же серия не даёт команды.
        let ctx = egui::Context::default();
        let maximized_raw = || {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(screen());
            raw.viewports.insert(
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    maximized: Some(true),
                    ..Default::default()
                },
            );
            raw
        };
        run(&ctx, maximized_raw(), |ui| resize_grips_ui(ui.ctx()));
        let mut raw = maximized_raw();
        raw.events = vec![egui::Event::PointerMoved(egui::pos2(W - 2.0, H / 2.0))];
        run(&ctx, raw, |ui| resize_grips_ui(ui.ctx()));
        let mut raw = maximized_raw();
        raw.events = vec![egui::Event::PointerMoved(egui::pos2(W + 30.0, H / 2.0))];
        let full = run(&ctx, raw, |ui| resize_grips_ui(ui.ctx()));
        assert!(
            !cmds(&full)
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::BeginResize(_))),
            "при maximized BeginResize не должен уходить"
        );
    }
}
