//! Мелкие UI-виджеты: пин-оверлей и пин-кнопка (этап 29),
//! рисованные иконки окон.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

pub(crate) const WINDOW_TOGGLE_ACCENT: egui::Color32 = crate::theme::ACCENT;
pub(crate) const WINDOW_TOGGLE_GHOST: egui::Color32 = crate::theme::GHOST;
pub(crate) const WINDOW_TOGGLE_HOVER: egui::Color32 = crate::theme::HOVER_BG;

/// Пин-оверлей поверх заголовка плавающего окна или угла прикреплённой
/// панели (этап 29). Рисуется тем же кадром, что rect (после Window::show,
/// который уже применил драг) — кнопка следует за окном без лага. Area
/// создан после окна — забирает клики в своей зоне, драг заголовка там не
/// начинается. `off_x` — отступ правого края кнопки от правого края rect.
/// true — клик.
pub(crate) fn pin_overlay_ui(
    ctx: &egui::Context,
    id: &str,
    rect: egui::Rect,
    docked: bool,
    tooltip: &str,
    off_x: f32,
) -> bool {
    let pos = rect.right_top() + egui::vec2(-(off_x + 18.0), 4.0);
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, 4.0, WINDOW_TOGGLE_HOVER);
            }
            paint_pin_icon(ui.painter(), r, docked);
            resp.on_hover_text(tooltip).clicked()
        })
        .inner
}

/// Инлайн-пин для строк-тулбаров тел окон (браузер и др.): обычный виджет
/// в потоке UI. Клик переключает прикрепление.
pub(crate) fn pin_button_ui(ui: &mut egui::Ui, docked: &mut bool, name: &str) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, WINDOW_TOGGLE_HOVER);
    }
    paint_pin_icon(ui.painter(), rect, *docked);
    let tooltip = if *docked {
        format!("Открепить «{name}»")
    } else {
        format!("Прикрепить «{name}»")
    };
    if resp.on_hover_text(tooltip).clicked() {
        *docked = !*docked;
    }
}

/// Пин-«канцелярская кнопка»: головка, фланец и игла. Прикреплено —
/// акцентная заливка, плавает — контур-призрак.
pub(crate) fn paint_pin_icon(p: &egui::Painter, rect: egui::Rect, docked: bool) {
    let color = if docked {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    if docked {
        p.circle_filled(egui::pos2(c.x, c.y - 2.5), 3.5, color);
    } else {
        p.circle_stroke(
            egui::pos2(c.x, c.y - 2.5),
            3.5,
            egui::Stroke::new(1.5, color),
        );
    }
    // Фланец под головкой.
    p.add(egui::Shape::line_segment(
        [
            egui::pos2(c.x - 4.0, c.y + 1.0),
            egui::pos2(c.x + 4.0, c.y + 1.0),
        ],
        egui::Stroke::new(1.5, color),
    ));
    // Игла.
    p.add(egui::Shape::line_segment(
        [egui::pos2(c.x, c.y + 1.0), egui::pos2(c.x, c.y + 7.0)],
        egui::Stroke::new(1.5, color),
    ));
}

/// «Частицы»: язычок пламени с двумя искрами.
pub(crate) fn paint_particles_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    let base = egui::pos2(c.x, c.y + 7.0);
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 4.5, base.y),
            egui::pos2(c.x + 4.5, base.y),
            egui::pos2(c.x, base.y - 10.0),
        ],
        color,
        egui::Stroke::NONE,
    ));
    p.circle_filled(egui::pos2(c.x - 7.5, c.y - 1.0), 1.5, color);
    p.circle_filled(egui::pos2(c.x + 7.5, c.y - 1.0), 1.5, color);
}

/// Окно-«монитор»: рамка с полосой заголовка.
pub(crate) fn paint_window_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let body = rect.shrink(4.0);
    p.rect_stroke(
        body,
        2.0,
        egui::Stroke::new(1.5, color),
        egui::StrokeKind::Inside,
    );
    let bar = egui::Rect::from_min_max(body.left_top(), egui::pos2(body.right(), body.top() + 5.0));
    p.rect_filled(bar, 0.0, color);
}

/// «История»: круг часов со стрелками.
pub(crate) fn paint_history_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    p.circle_stroke(c, 7.0, egui::Stroke::new(1.5, color));
    p.add(egui::Shape::line_segment(
        [c, egui::pos2(c.x, c.y - 4.5)],
        egui::Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [c, egui::pos2(c.x + 3.5, c.y + 1.5)],
        egui::Stroke::new(1.5, color),
    ));
}

/// «Шейдер-граф»: три узла, связанные рёбрами (выходной — контуром).
pub(crate) fn paint_shader_graph_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    let a = egui::pos2(c.x - 5.5, c.y - 4.5);
    let b = egui::pos2(c.x - 5.5, c.y + 4.5);
    let d = egui::pos2(c.x + 5.5, c.y);
    p.add(egui::Shape::line_segment(
        [a, d],
        egui::Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [b, d],
        egui::Stroke::new(1.5, color),
    ));
    p.circle_filled(a, 2.5, color);
    p.circle_filled(b, 2.5, color);
    p.circle_stroke(d, 3.5, egui::Stroke::new(1.5, color));
}

/// «Визуальный скрипт»: блок-схема — рамка исполнения со стрелкой в узел.
pub(crate) fn paint_behavior_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    let body = egui::Rect::from_center_size(egui::pos2(c.x - 3.5, c.y), egui::vec2(8.0, 12.0));
    p.rect_stroke(
        body,
        2.0,
        egui::Stroke::new(1.5, color),
        egui::StrokeKind::Inside,
    );
    p.add(egui::Shape::line_segment(
        [egui::pos2(body.right(), c.y), egui::pos2(c.x + 6.5, c.y)],
        egui::Stroke::new(1.5, color),
    ));
    p.circle_filled(egui::pos2(c.x + 6.5, c.y), 2.0, color);
}

/// «Освещение»: солнце — диск и восемь лучей.
pub(crate) fn paint_lights_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    p.circle_filled(c, 3.5, color);
    for i in 0..8 {
        let (s, co) = (i as f32 * std::f32::consts::TAU / 8.0).sin_cos();
        p.add(egui::Shape::line_segment(
            [
                c + egui::vec2(co * 5.5, s * 5.5),
                c + egui::vec2(co * 8.0, s * 8.0),
            ],
            egui::Stroke::new(1.5, color),
        ));
    }
}

/// «Звук»: динамик — корпус, рупор и две волны (уголки).
pub(crate) fn paint_sound_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    // Корпус и рупор двумя выпуклыми фигурами: общий контур вогнут.
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(c.x - 7.0, c.y - 3.0),
            egui::pos2(c.x - 3.0, c.y + 3.0),
        ),
        1.0,
        color,
    );
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 3.0, c.y - 3.0),
            egui::pos2(c.x + 1.0, c.y - 7.0),
            egui::pos2(c.x + 1.0, c.y + 7.0),
            egui::pos2(c.x - 3.0, c.y + 3.0),
        ],
        color,
        egui::Stroke::NONE,
    ));
    let wave = |p: &egui::Painter, dx: f32, dy: f32| {
        p.add(egui::Shape::line(
            vec![
                egui::pos2(c.x + dx, c.y - dy),
                egui::pos2(c.x + dx + 2.0, c.y),
                egui::pos2(c.x + dx, c.y + dy),
            ],
            egui::Stroke::new(1.5, color),
        ));
    };
    wave(p, 3.0, 2.5);
    wave(p, 6.0, 4.5);
}

/// «Анимация»: кадр плёнки с треугольником плейбека.
pub(crate) fn paint_anim_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    let body = rect.shrink(4.0);
    p.rect_stroke(
        body,
        2.0,
        egui::Stroke::new(1.5, color),
        egui::StrokeKind::Inside,
    );
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 2.0, c.y - 4.0),
            egui::pos2(c.x - 2.0, c.y + 4.0),
            egui::pos2(c.x + 5.0, c.y),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

/// «Ассеты»: папка — язычок и корпус (двумя прямоугольниками).
pub(crate) fn paint_browser_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    p.rect_filled(
        egui::Rect::from_min_size(egui::pos2(c.x - 7.0, c.y - 6.0), egui::vec2(6.0, 3.5)),
        1.0,
        color,
    );
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(c.x - 7.0, c.y - 4.0),
            egui::pos2(c.x + 7.0, c.y + 6.0),
        ),
        1.0,
        color,
    );
}
