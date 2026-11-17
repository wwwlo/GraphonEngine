//! Мелкие UI-виджеты: пин-оверлей и пин-кнопка (этап 29),
//! рисованные иконки окон.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

pub(crate) const WINDOW_TOGGLE_ACCENT: egui::Color32 = crate::theme::ACCENT;
pub(crate) const WINDOW_TOGGLE_GHOST: egui::Color32 = crate::theme::GHOST;
pub(crate) const WINDOW_TOGGLE_HOVER: egui::Color32 = crate::theme::HOVER_BG;

/// Пин-оверлей поверх заголовка плавающего окна или угла прикреплённой
/// панели (этап 29). Рисуется тем же кадром, что rect (после Window::show,
/// который уже применил драг) — кнопка следует за окном без лага.
///
/// Кнопка живёт в `layer` своего «хозяина» (плавающее окно — слой окна,
/// прикреплённая панель — корневой слой), а не в отдельной
/// Foreground-Area: чужое плавающее окно накрывает пин, иконка не
/// «плавает» поверх всего (регресс «пин поверх чужих окон»). Внутри
/// «хозяина» виджет регистрируется после контента — забирает клики в
/// своей зоне, драг заголовка там не начинается. `off_x` — отступ
/// правого края кнопки от правого края rect. true — клик.
pub(crate) fn pin_overlay_ui(
    ctx: &egui::Context,
    id: &str,
    rect: egui::Rect,
    layer: egui::LayerId,
    docked: bool,
    tooltip: &str,
    off_x: f32,
) -> bool {
    let pos = rect.right_top() + egui::vec2(-(off_x + 18.0), 4.0);
    let r = egui::Rect::from_min_size(pos, egui::vec2(18.0, 18.0));
    let mut ui = egui::Ui::new(
        ctx.clone(),
        egui::Id::new((id, "pin")),
        egui::UiBuilder::new().layer_id(layer).max_rect(r),
    );
    let (slot, resp) = ui.allocate_exact_size(r.size(), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(slot, 4.0, WINDOW_TOGGLE_HOVER);
    }
    paint_pin_icon(ui.painter(), slot, docked);
    resp.on_hover_text(tooltip).clicked()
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

/// Пин-«метка»: круглая головка с заострённым хвостом — единый силуэт
/// (одинаковая заливка/контур по всей фигуре). Прикреплено — акцентная
/// заливка, плавает — контур-призрак 1.5 px, как у прочих иконок вкладок
/// (widgets.rs). Хвост визуально продолжает головку (перекрытие 0.5 px),
/// иначе на малых размерах между ними просвечивает фон.
pub(crate) fn paint_pin_icon(p: &egui::Painter, rect: egui::Rect, docked: bool) {
    let color = if docked {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    let head = egui::pos2(c.x, c.y - 2.5);
    let base_l = egui::pos2(c.x - 3.5, c.y + 0.5);
    let base_r = egui::pos2(c.x + 3.5, c.y + 0.5);
    let tip = egui::pos2(c.x, c.y + 6.5);
    if docked {
        p.circle_filled(head, 3.5, color);
        p.add(egui::Shape::convex_polygon(
            vec![base_l, base_r, tip],
            color,
            egui::Stroke::NONE,
        ));
    } else {
        let stroke = egui::Stroke::new(1.5, color);
        p.circle_stroke(head, 3.5, stroke);
        p.add(egui::Shape::closed_line(vec![base_l, base_r, tip], stroke));
    }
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

/// «Консоль»: терминал — рамка с приглашением «>_».
pub(crate) fn paint_console_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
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
    // «>»: две короткие линии-шеврон.
    let x = body.left() + 3.0;
    let y_mid = body.top() + body.height() * 0.42;
    let stroke = egui::Stroke::new(1.4, color);
    p.add(egui::Shape::line_segment(
        [
            egui::pos2(x, body.top() + 3.0),
            egui::pos2(x + 3.0, y_mid),
        ],
        stroke,
    ));
    p.add(egui::Shape::line_segment(
        [egui::pos2(x + 3.0, y_mid), egui::pos2(x, y_mid + 3.5)],
        stroke,
    ));
    // «_»: подчёркивание-приглашение.
    p.add(egui::Shape::line_segment(
        [
            egui::pos2(body.left() + 3.0, body.bottom() - 3.0),
            egui::pos2(body.left() + 7.5, body.bottom() - 3.0),
        ],
        stroke,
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

/// «Интерфейс» (дизайнер UI, Этап 2): окно с заголовком и кнопкой.
pub(crate) fn paint_ui_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active {
        WINDOW_TOGGLE_ACCENT
    } else {
        WINDOW_TOGGLE_GHOST
    };
    let c = rect.center();
    let win = egui::Rect::from_center_size(c, egui::vec2(13.0, 11.0));
    let stroke = egui::Stroke::new(1.4, color);
    p.rect_stroke(win, 2.0, stroke, egui::StrokeKind::Inside);
    p.line_segment(
        [
            egui::pos2(win.left(), c.y - 2.0),
            egui::pos2(win.right(), c.y - 2.0),
        ],
        stroke,
    );
    p.rect_filled(
        egui::Rect::from_center_size(egui::pos2(c.x, c.y + 2.5), egui::vec2(7.0, 3.5)),
        1.5,
        color,
    );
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

#[cfg(test)]
mod tests {
    /// Страж регресса «пин поверх чужих окон». Пин прикрепления плавающего
    /// окна живёт в слое самого окна (не в Foreground-Area): клик по пину
    /// прикрепляет панель, но чужое окно, накрывшее зону пина, перехватывает
    /// клик — пин не кликается сквозь него.
    #[test]
    fn pin_clicks_only_inside_its_window_headless() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));

        // Позиция пина по сохранённому rect окна (та же формула, что в
        // pin_overlay_ui: правый край кнопки в off_x от правого края окна).
        let pin_of = |session: &crate::editor::EditorSession| {
            let rect = session
                .float_rect_of(crate::editor::WIN_DETAILS)
                .expect("rect окна «Параметры»");
            egui::Rect::from_min_size(
                egui::pos2(
                    rect[0] + rect[2] - (crate::theme::PIN_OVERLAY_OFFSET + 18.0),
                    rect[1] + 4.0,
                ),
                egui::vec2(18.0, 18.0),
            )
            .center()
        };
        let click = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        // ─── Сценарий 1 (контроль): клик по открытому пину прикрепляет ──
        {
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = false;
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            let run = |session: &mut crate::editor::EditorSession,
                       world: &mut crate::world::World,
                       mut events: Vec<egui::Event>| {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(screen);
                raw.events.append(&mut events);
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        crate::details::float_ui(ui, world, session);
                    });
                });
                full.textures_delta.clear();
            };
            // Прогрев: sizing-пасс окна + закрепление позиции.
            run(&mut session, &mut world, vec![]);
            run(&mut session, &mut world, vec![]);
            let pin_center = pin_of(&session);
            run(
                &mut session,
                &mut world,
                vec![
                    egui::Event::PointerMoved(pin_center),
                    click(pin_center, true),
                ],
            );
            run(&mut session, &mut world, vec![click(pin_center, false)]);
            assert!(
                session.details.docked,
                "клик по пину не прикрепил панель: пин стал некликабелен"
            );
        }

        // ─── Сценарий 2 (регресс): чужое окно накрывает пин — клик уходит
        // ему, панель остаётся плавающей. Свежий ctx/session: без недавнего
        // фокуса «Параметров», накрывшее окно — верхний слой хит-теста.
        {
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = false;
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            // Позиция чужого окна ставится по измеренному пину — первая
            // фаза без него, узнаём rect, потом создаём «cover» поверх.
            let run_plain = |session: &mut crate::editor::EditorSession,
                             world: &mut crate::world::World| {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(screen);
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        crate::details::float_ui(ui, world, session);
                    });
                });
                full.textures_delta.clear();
            };
            run_plain(&mut session, &mut world);
            run_plain(&mut session, &mut world);
            let pin_center = pin_of(&session);
            let cover_pos = pin_center - egui::vec2(120.0, 40.0);
            let run_covered = |session: &mut crate::editor::EditorSession,
                               world: &mut crate::world::World,
                               mut events: Vec<egui::Event>| {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(screen);
                raw.events.append(&mut events);
                let mut full = ctx.run_ui(raw, |ctx| {
                    let ctx2 = ctx.clone();
                    egui::CentralPanel::default().show(ctx, |ui| {
                        crate::details::float_ui(ui, world, session);
                        // «cover» создан после «Параметров» — его Area
                        // выше в общем Order окон (свежий слой без
                        // конкурирующего фокуса).
                        egui::Window::new("cover")
                            .collapsible(false)
                            .resizable(false)
                            .default_pos(cover_pos)
                            .default_size(egui::vec2(400.0, 300.0))
                            .show(&ctx2, |ui| {
                                ui.label("cover");
                            });
                    });
                });
                full.textures_delta.clear();
            };
            // Первый накрытый кадр создаёт «cover». Дальше — как в реальном
            // сценарии: пользователь сначала кликает по накрывшему окну
            // (фокус), и только потом тычет в зону пина.
            run_covered(&mut session, &mut world, vec![]);
            let cover_click = cover_pos + egui::vec2(200.0, 150.0);
            run_covered(
                &mut session,
                &mut world,
                vec![
                    egui::Event::PointerMoved(cover_click),
                    click(cover_click, true),
                ],
            );
            run_covered(&mut session, &mut world, vec![click(cover_click, false)]);
            // Клик по зоне пина, накрытой «cover»: уходит чужому окну,
            // панель остаётся плавающей.
            run_covered(
                &mut session,
                &mut world,
                vec![
                    egui::Event::PointerMoved(pin_center),
                    click(pin_center, true),
                ],
            );
            run_covered(&mut session, &mut world, vec![click(pin_center, false)]);
            assert!(
                !session.details.docked,
                "пин кликнулся сквозь накрывшее его чужое окно"
            );
        }

        // ─── Сценарий 3 (контроль дока): пин открепления прикреплённой
        // панели в корневом слое остаётся кликабельным (его не перекрывает
        // контент панели, регистрированный раньше в том же слое).
        {
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = true;
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            // off_x док-пина «Параметров» — 28.0 (этап 29, frame.rs).
            const DOCK_OFF_X: f32 = 28.0;
            let mut pin_center = egui::Pos2::ZERO;
            let run = |session: &mut crate::editor::EditorSession,
                       world: &mut crate::world::World,
                       mut events: Vec<egui::Event>,
                       pin_center: &mut egui::Pos2| {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(screen);
                raw.events.append(&mut events);
                let mut full = ctx.run_ui(raw, |ctx| {
                    let ctx2 = ctx.clone();
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect = crate::details::docked_ui(ui, world, session);
                        // Порядок как в frame.rs: пин после док-блока.
                        crate::editor::windows::undock_pin_ui(
                            &ctx2,
                            "pin_details",
                            rect,
                            DOCK_OFF_X,
                            crate::editor::WIN_DETAILS,
                            &mut session.details.docked,
                        );
                        if let Some(rect) = rect {
                            *pin_center = rect.right_top() + egui::vec2(-(DOCK_OFF_X + 9.0), 13.0);
                        }
                    });
                });
                full.textures_delta.clear();
            };
            run(&mut session, &mut world, vec![], &mut pin_center);
            run(&mut session, &mut world, vec![], &mut pin_center);
            run(
                &mut session,
                &mut world,
                vec![
                    egui::Event::PointerMoved(pin_center),
                    click(pin_center, true),
                ],
                &mut pin_center,
            );
            run(
                &mut session,
                &mut world,
                vec![click(pin_center, false)],
                &mut pin_center,
            );
            assert!(
                !session.details.docked,
                "клик по пину не открепил панель: док-пин стал некликабелен"
            );
        }
    }
}
