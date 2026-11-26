//! Окно «Навмеш»: запекание навигационной сетки сцены (.genav).
//!
//! Параметры агента (радиус/рост/уклон/подъём/размеры ячейки) — черновик
//! сессии; «Запечь» собирает треугольники статики (Static, не сенсор,
//! грубейший LOD — world/navmesh.rs), запекает Recast-стилем (nav/bake.rs),
//! пишет `assets/nav/<сцена>.genav` и привязывает сетку к сцене
//! (navmesh_rel в .ges). Перезапекание перезаписывает тот же файл.

use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, WIN_NAVMESH};
use crate::world::World;

const NAVMESH_SPEC: DockSpec = DockSpec {
    panel_id: "navmesh_window_dock",
    side: DockSide::Right,
    panel_default: 300.0,
    panel_min: 240.0,
    win_width: 360.0,
    win_size: None,
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_navmesh", "Прикрепить «Навмеш» (правый док)")),
};

/// Док-часть пары: «Навмеш» прикреплён правым доком. pub: смоук-бин
/// рисует пару вне редактора.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &NAVMESH_SPEC,
        ui,
        session.navmesh_window_open,
        session.navmesh_window_docked,
        |ui| panel_body(ui, world, session),
    )
}

/// Плавающая часть пары: окно с крестиком и пином. pub: смоук-бин.
pub fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_NAVMESH);
    let out = floating_window_ui(
        &NAVMESH_SPEC,
        ui,
        session.navmesh_window_open,
        session.navmesh_window_docked,
        WIN_NAVMESH,
        saved,
        |ui| panel_body(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_NAVMESH, rect);
    }
    session.navmesh_window_open = out.open;
    if out.pin_dock_clicked {
        session.navmesh_window_docked = true;
    }
}

/// Тело окна — общее для дока и плавающего окна. pub: смоук-бин
/// рисует тело вне редактора.
pub fn panel_body(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // Статус привязки.
    match &world.navmesh_rel {
        Some(rel) => {
            ui.horizontal(|ui| {
                ui.label("Сетка:");
                ui.monospace(rel);
            });
        }
        None => {
            ui.label("Сетка не привязана — запекание создаст и привяжет .genav.");
        }
    }
    ui.add_space(4.0);

    // Параметры агента.
    let mut cfg = session.navmesh_config;
    ui.label("Параметры агента");
    param_row(ui, "Радиус агента", &mut cfg.radius, 0.05, 0.1..=2.0, "м");
    param_row(ui, "Рост агента", &mut cfg.height, 0.05, 0.5..=4.0, "м");
    param_row(
        ui,
        "Макс. уклон",
        &mut cfg.max_slope_deg,
        1.0,
        10.0..=80.0,
        "°",
    );
    param_row(ui, "Макс. подъём", &mut cfg.max_climb, 0.05, 0.0..=2.0, "м");
    ui.label("Сетка");
    param_row(ui, "Ячейка", &mut cfg.cell_size, 0.05, 0.1..=1.0, "м");
    param_row(
        ui,
        "Высота ячейки",
        &mut cfg.cell_height,
        0.01,
        0.05..=0.5,
        "м",
    );
    ui.label("Полимеш");
    param_row_int(
        ui,
        "Мин. площадь региона",
        &mut cfg.region_min_area,
        1.0,
        1..=500,
        "яч.",
    );
    param_row(
        ui,
        "Допуск упрощения",
        &mut cfg.simplify_error,
        0.05,
        0.0..=5.0,
        "яч.",
    );
    if cfg != session.navmesh_config {
        session.navmesh_config = cfg;
    }
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new("Источник: статика (Static, не сенсор), грубейший LOD.")
            .small()
            .weak(),
    );

    // Запекание.
    let bake = ui
        .button("🔥 Запечь")
        .on_hover_text("Перезаписать .genav и привязать к сцене");
    if bake.clicked() {
        bake_now(world, session);
    }

    // Результат последнего запекания.
    if let Some(result) = &session.navmesh_last_bake {
        ui.add_space(4.0);
        match result {
            Ok(stats) => {
                ui.label(format!(
                    "Ячеек: {}   Полигонов: {}   Островов: {}",
                    stats.cells, stats.polys, stats.islands
                ));
                ui.label(format!(
                    "(было бы {} треуг.)   Площадь: {:.1} м²   Время: {} мс",
                    stats.tris_equiv, stats.area_m2, stats.millis
                ));
            }
            Err(e) => {
                ui.colored_label(
                    egui::Color32::from_rgb(230, 120, 100),
                    format!("Ошибка: {e}"),
                );
            }
        }
    }
}

/// Строка параметра: подпись + DragValue + суффикс.
fn param_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    speed: f64,
    range: std::ops::RangeInclusive<f32>,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(suffix);
            ui.add(
                egui::DragValue::new(value)
                    .speed(speed)
                    .range(range)
                    .max_decimals(2),
            );
        });
    });
}

/// Целочисленный вариант строки параметра.
fn param_row_int(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut u32,
    speed: f64,
    range: std::ops::RangeInclusive<u32>,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(suffix);
            ui.add(egui::DragValue::new(value).speed(speed).range(range));
        });
    });
}

/// Запекание: сбор статики → bake → запись `nav/<сцена>.genav` →
/// привязка к миру. Результат — в сессию (окно показывает статистику
/// или ошибку).
fn bake_now(world: &mut World, session: &mut EditorSession) {
    let tris = world.collect_static_triangles();
    let t0 = std::time::Instant::now();
    match crate::nav::bake(&tris, &session.navmesh_config) {
        Ok(data) => {
            let stats = crate::editor::NavmeshBakeStats {
                cells: data.walkable_cells(),
                polys: data.face_count(),
                tris_equiv: data.walkable_cells() * 2,
                islands: data.island_count,
                area_m2: data.area_m2(),
                millis: t0.elapsed().as_millis(),
            };
            match write_navmesh_asset(world, &data) {
                Ok(rel) => {
                    world.set_navmesh(data, rel);
                    session.navmesh_last_bake = Some(Ok(stats));
                }
                Err(e) => session.navmesh_last_bake = Some(Err(e)),
            }
        }
        Err(e) => session.navmesh_last_bake = Some(Err(e)),
    }
}

/// Запись .genav в assets/nav/<сцена>.genav (перезапись при повторе —
/// перезапекание того же уровня должно обновлять тот же файл).
fn write_navmesh_asset(world: &World, data: &crate::nav::NavMeshData) -> Result<String, String> {
    use crate::asset_ids::{ensure_uid, MetaKind};
    let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
    let dir = root.join("nav");
    std::fs::create_dir_all(&dir).map_err(|e| format!("nav/: {e}"))?;
    let stem = sanitize_stem(&world.scene_name);
    let rel = format!("nav/{stem}.genav");
    let text = data
        .to_asset()
        .to_genav_string()
        .map_err(|e| format!("сериализация: {e}"))?;
    std::fs::write(root.join(&rel), text).map_err(|e| format!("{rel}: {e}"))?;
    ensure_uid(root.join(&rel).as_path(), MetaKind::NavMesh)
        .ok_or_else(|| format!("{rel}: не удалось записать .meta"))?;
    Ok(rel)
}

/// Имя сцены для имени файла: буквы/цифры/-/_, остальное — '_', кап 32.
fn sanitize_stem(s: &str) -> String {
    let stem: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    if stem.is_empty() {
        "scene".to_string()
    } else {
        stem
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Оба варианта пары рисуют тело целиком: опорные подписи — снизу
    /// предполагаемого сгиба (статистика/сетка).
    #[test]
    fn navmesh_window_visible_headless() {
        let mut session = crate::editor::test_session();
        session.navmesh_window_open = true;
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World, docked: bool| -> Vec<String> {
            session.navmesh_window_docked = docked;
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if docked {
                        docked_ui(ui, world, session);
                    } else {
                        float_ui(ui, world, session);
                    }
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Док рисуется сразу; плавающее окно — со второго кадра
        // (первый — sizing-пасс). Опорные подписи — снизу предполагаемого
        // сгиба: новые строки «Полимеша» и статистика.
        for needle in [
            "Мин. площадь региона",
            "Допуск упрощения",
            "Запечь",
            "Источник: статика",
        ] {
            let texts = run(&mut session, &mut world, true);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        run(&mut session, &mut world, false);
        for needle in [
            "Мин. площадь региона",
            "Допуск упрощения",
            "Запечь",
            "Источник: статика",
        ] {
            let texts = run(&mut session, &mut world, false);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "float: «{needle}» пропал: {texts:?}"
            );
        }
    }

    /// Статистика последнего запекания показывается под кнопкой.
    #[test]
    fn navmesh_window_shows_stats() {
        let mut session = crate::editor::test_session();
        session.navmesh_window_open = true;
        session.navmesh_window_docked = true;
        session.navmesh_last_bake = Some(Ok(crate::editor::NavmeshBakeStats {
            cells: 1000,
            polys: 37,
            tris_equiv: 2000,
            islands: 3,
            area_m2: 40.0,
            millis: 12,
        }));
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                docked_ui(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("Полигонов: 37")),
            "статистика в кадре: {texts:?}"
        );
    }
}
