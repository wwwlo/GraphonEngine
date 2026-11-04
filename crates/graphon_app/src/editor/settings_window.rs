//! Окно «Настройки» редактора: единая точка правки editor_settings.yaml
//! из UI — рамка окна ОС (`native_frame`, применяется при пересоздании
//! окна), вьюпорт (сетка/значки/фрустумы/оси/HUD), открытость панелей и
//! каскады теней (единственный рендер-тумблер без UI). Правки применяются
//! немедленно — в live-состояние сессии/мира, как у всего остального UI
//! редактора; на диск сливает App::sync_settings при выходе.

use super::*;

/// Окно «Настройки»: плавающее (диалог, не рабочая панель — док-пары и
/// DockSpec ему не нужны). Флаг закрытия пишется через локальную копию
/// (паттерн floating_window_ui: `.open(&mut session.x)` конфликтовал бы
/// с заимствованием session замыканием). Вызов — из плавающей секции
/// build (окно egui — Area, в док-блоке ему нельзя).
pub(crate) fn settings_window_ui(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
) {
    if !session.settings_open {
        return;
    }
    let mut open = session.settings_open;
    egui::Window::new(WIN_SETTINGS)
        .id(egui::Id::new("editor_settings_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        // Высота с запасом под все секции: чекбоксы новых панелей
        // (Конвейер/Профайлер) иначе уезжают за валик скролла при
        // первом открытии (страж settings_window_visible_headless).
        // 730 — после добавления «Камера редактора» (Скорость/сенса):
        // без запаса «Каскады теней» в хвосте не пролезали.
        .default_size([340.0, 730.0])
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| settings_body_ui(ui, world, session));
        });
    session.settings_open = open;
}

fn settings_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Окно")
        .id_salt("settings_window_section")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut session.window_prefs.native_frame, "Нативная рамка ОС")
                .on_hover_text(
                    "Рамку и кнопки окна рисует ОС вместо кэпшена редактора — \
                 аварийный откат при проблемах с рамлесс-окном",
                );
            ui.small("применится после перезапуска редактора");
        });
    egui::CollapsingHeader::new("Вьюпорт")
        .id_salt("settings_viewport_section")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut session.show_grid, "Сетка земли")
                .on_hover_text("В Play не рисуется; шаг — он же шаг снапа по Ctrl");
            let mut step = session.grid_step;
            if ui
                .add(
                    egui::DragValue::new(&mut step)
                        .speed(0.05)
                        .range(0.05..=100.0)
                        .prefix("Шаг сетки: "),
                )
                .changed()
            {
                session.grid_step = step;
            }
            ui.checkbox(&mut session.show_icons, "Значки сущностей");
            ui.checkbox(&mut session.show_icon_labels, "Подписи имён у значков");
            ui.checkbox(&mut session.show_camera_frustums, "Фрустумы камер");
            ui.checkbox(&mut session.gizmo_local, "Локальные оси гизмо");
            ui.checkbox(&mut session.show_hud, "HUD в Play");
        });
    egui::CollapsingHeader::new("Камера редактора")
        .id_salt("settings_editor_cam_section")
        .default_open(true)
        .show(ui, |ui| {
            // Рабочая копия в сессии: на диск сливает sync_settings при выходе.
            ui.add(
                egui::DragValue::new(&mut session.editor_cam.speed)
                    .speed(0.1)
                    .range(0.5..=50.0)
                    .prefix("Скорость: ")
                    .suffix(" м/с"),
            )
            .on_hover_text("Свободная камера редактора: полёт на WASD");
            ui.add(
                egui::Slider::new(&mut session.editor_cam.mouse_sens, 0.0005..=0.01)
                    .text("Чувствительность мыши"),
            )
            .on_hover_text("Взгляд свободной камеры: радиан на пиксель мыши");
        });
    egui::CollapsingHeader::new("Панели")
        .id_salt("settings_panels_section")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut session.main_open, WIN_MAIN);
            ui.checkbox(&mut session.history_open, WIN_HISTORY);
            ui.checkbox(&mut session.console_open, "Консоль (Ctrl+`)");
            ui.checkbox(&mut session.anim_open, WIN_ANIM);
            ui.checkbox(&mut session.browser.open, "Ассеты (Ctrl+B)");
            ui.checkbox(&mut session.details.open, "Параметры (Ctrl+I)");
            ui.checkbox(&mut session.outliner.open, "Иерархия (Ctrl+H)");
            ui.checkbox(&mut session.particles_open, "Частицы (Ctrl+P)");
            ui.checkbox(&mut session.shader_editor_open, "Шейдер-граф (Ctrl+G)");
            ui.checkbox(&mut session.behavior_editor_open, WIN_BEHAVIOR);
            ui.checkbox(&mut session.render_graph_open, "Конвейер (Ctrl+R)");
            ui.checkbox(&mut session.profiler_open, WIN_PROFILER);
            ui.checkbox(&mut session.audio_mixer_open, WIN_AUDIO_MIXER);
            ui.checkbox(&mut session.curve_editor_open, WIN_CURVE);
        });
    egui::CollapsingHeader::new("Качество")
        .id_salt("settings_quality_section")
        .default_open(true)
        .show(ui, |ui| {
            ui.add(
                egui::Slider::new(
                    &mut world.shadow_cascades,
                    1..=graphon_render::draw_list::SHADOW_CASCADES as u32,
                )
                .text("Каскады теней"),
            )
            .on_hover_text("Число каскадов CSM: больше — ровнее тени на дистанции, дороже");
            ui.small("остальные рендер-переключатели — окно «GraphonEngine» и лента «Качество»");
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Кадр окна настроек headless: тексты с rect (для кликов и стража) и
    /// прямоугольники диагональных сегментов (крестик заголовка в egui 0.36
    /// — два диагональных line-сегмента, не текстовый шейп).
    struct Frame {
        places: Vec<(String, egui::Rect)>,
        diagonals: Vec<egui::Rect>,
    }

    fn run(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
    ) -> Frame {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.events = events;
        let mut full = ctx.run_ui(raw, |ctx| settings_window_ui(ctx, world, session));
        full.textures_delta.clear();
        let mut places = Vec::new();
        let mut diagonals = Vec::new();
        for c in &full.shapes {
            match &c.shape {
                egui::epaint::Shape::Text(t) => places.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::epaint::Shape::LineSegment { points, .. } => {
                    let d = (points[1] - points[0]).abs();
                    // Крестик: две одинаковые диагонали ~12 px; рельсы
                    // слайдеров и сетки — горизонтальные/вертикальные.
                    if d.x > 4.0 && (d.x - d.y).abs() < 1.0 {
                        diagonals.push(egui::Rect::from_two_pos(points[0], points[1]));
                    }
                }
                _ => {}
            }
        }
        Frame { places, diagonals }
    }

    /// Клик ЛКМ по центру подписи из пробы кадра (хит-тест egui 0.36 идёт
    /// по виджетам прошлого кадра — перед кликом окно прогрето).
    fn click_at(places: &[(String, egui::Rect)], needle: &str) -> Vec<egui::Event> {
        let r = places
            .iter()
            .find(|(t, _)| t.contains(needle))
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("подпись «{needle}» не найдена: {places:?}"));
        let c = r.center();
        vec![
            egui::Event::PointerMoved(c),
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// Страж видимости (egui-layout-guard): новое окно — первый кадр
    /// sizing-пасс (шейпов нет), со второго все секции в шейпах. Опорные
    /// подписи — снизу предполагаемого сгиба («HUD в Play», «Каскады
    /// теней»): регресс режет хвост, верхняя секция его не поймает.
    #[test]
    fn settings_window_visible_headless() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
        for needle in [
            "Нативная рамка ОС",
            "Скорость",
            "HUD в Play",
            "Каскады теней",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Клик по чекбоксу «Нативная рамка ОС» правит рабочую копию секции
    /// окна (мост в App.settings.window — sync_settings на выходе).
    #[test]
    fn native_frame_checkbox_updates_session_copy() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let click = click_at(&f.places, "Нативная рамка ОС");
        run(&ctx, &mut world, &mut session, click);
        assert!(
            session.window_prefs.native_frame,
            "чекбокс применился в рабочую копию window_prefs"
        );
    }

    /// Крестик заголовка (в egui 0.36 — два диагональных сегмента выше
    /// первой секции, не текстовый шейп) гасит флаг открытости (паттерн
    /// локальной копии open).
    #[test]
    fn close_button_clears_flag() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.settings_open = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let f = run(&ctx, &mut world, &mut session, vec![]);
        // Полоса заголовка — выше первой секции «Окно».
        let body_top = f
            .places
            .iter()
            .find(|(t, _)| t == "Окно")
            .map(|(_, r)| r.top())
            .unwrap_or_else(|| panic!("секция «Окно» не найдена: {:?}", f.places));
        let cross = f
            .diagonals
            .iter()
            .find(|r| r.center().y < body_top)
            .unwrap_or_else(|| panic!("крестик заголовка не найден: {:?}", f.diagonals));
        let place = [("✕".to_string(), *cross)];
        run(&ctx, &mut world, &mut session, click_at(&place, "✕"));
        assert!(!session.settings_open, "крестик гасит окно настроек");
    }
}
