//! Окно «Навмеш»: запекание навигационной сетки сцены (.genav).
//!
//! Параметры агента (радиус/рост/уклон/подъём/размеры ячейки) — черновик
//! сессии; «Запечь» собирает треугольники статики (Static, не сенсор,
//! грубейший LOD — world/navmesh.rs), запекает Recast-стилем (nav/bake.rs),
//! пишет `assets/nav/<сцена>.genav` и привязывает сетку к сцене
//! (navmesh_rel в .ges). Перезапекание перезаписывает тот же файл.

use std::path::Path;

use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, NavmeshBakeStats, WIN_NAVMESH};
use crate::nav::NavOffMeshLink;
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
        egui::RichText::new("Источник: Static (не сенсор), грубейший LOD + _walk (LOD0).")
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
    ui.horizontal(|ui| {
        if ui
            .button("Импорт…")
            .on_hover_text("Загрузить .genav, скопировать в assets/nav и привязать")
            .clicked()
        {
            import_navmesh_dialog(world, session);
        }
        if ui
            .add_enabled(world.navmesh.is_some(), egui::Button::new("Экспорт…"))
            .on_disabled_hover_text("Сначала запеките или импортируйте сетку")
            .on_hover_text("Сохранить копию текущей сетки как .genav")
            .clicked()
        {
            export_navmesh_dialog(world, session);
        }
    });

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

    // Авторские off-mesh связи (прыжки между участками сетки).
    ui.add_space(8.0);
    ui.separator();
    ui.label(egui::RichText::new("Off-mesh связи").strong());
    let mut add_clicked = false;
    let mut remove_index = None;
    let links = world
        .navmesh
        .as_ref()
        .map(|nav| nav.links.clone())
        .unwrap_or_default();
    let can_add =
        world.navmesh.is_some() && session.selected.is_some() && !session.extra_selected.is_empty();
    if ui
        .add_enabled(can_add, egui::Button::new("+ Связь из выделения"))
        .on_hover_text("Якорь выделения → первый объект мультиселекта (Ctrl+клик)")
        .clicked()
    {
        add_clicked = true;
    }
    if links.is_empty() {
        ui.label(egui::RichText::new("Связей нет.").small().weak());
    } else {
        // Ограниченная высота: список связей не раздувает окно.
        egui::ScrollArea::vertical()
            .id_salt("navmesh_off_mesh_links")
            .max_height(120.0)
            .show(ui, |ui| {
                for (i, link) in links.iter().enumerate() {
                    // Узкие строки: вертикальная ScrollArea тянется за
                    // шириной контента и иначе раздула бы окно.
                    ui.horizontal(|ui| {
                        ui.monospace(format!(
                            "({:.1},{:.1})→({:.1},{:.1})",
                            link.start[0], link.start[2], link.end[0], link.end[2]
                        ));
                        if ui
                            .small_button("×")
                            .on_hover_text("Удалить связь")
                            .clicked()
                        {
                            remove_index = Some(i);
                        }
                    });
                    ui.label(
                        egui::RichText::new(format!(
                            "цена {:.1} · {}",
                            link.cost,
                            if link.bidirectional {
                                "туда-обратно"
                            } else {
                                "в одну сторону"
                            }
                        ))
                        .small()
                        .weak(),
                    );
                }
            });
    }
    if let Some(status) = &session.navmesh_link_status {
        match status {
            Ok(message) => ui.label(egui::RichText::new(message).small().weak()),
            Err(e) => ui.colored_label(
                egui::Color32::from_rgb(230, 120, 100),
                format!("Ошибка: {e}"),
            ),
        };
    }
    if add_clicked {
        session.navmesh_link_status = Some(add_link_from_selection(world, session));
    }
    if let Some(index) = remove_index {
        session.navmesh_link_status = Some(remove_link_and_persist(world, index));
    }
}

/// Связь по текущему выделению: якорь (`session.selected` — индекс в
/// `world.instances`) → первый объект мультиселекта. None — нет пары или
/// мировой позиции. Чистый расчёт, без записи файла.
fn off_mesh_link_from_selection(world: &World, session: &EditorSession) -> Option<NavOffMeshLink> {
    let anchor = world.instances.get(session.selected?)?.id;
    let other = *session.extra_selected.first()?;
    if anchor == other {
        return None;
    }
    let start = world.world_transform_of(anchor)?.w_axis.truncate();
    let end = world.world_transform_of(other)?.w_axis.truncate();
    Some(NavOffMeshLink {
        start: start.to_array(),
        end: end.to_array(),
        cost: 1.0,
        bidirectional: true,
    })
}

/// Прижать концы авторской связи к навмешу: иначе объект с пивотом в
/// центре/над полом даёт прыжок в воздух или связь, которую `resolve_links`
/// молча выбросит. Ошибка — точка вне сетки (спираль locate 8 ячеек).
fn prepare_link_for_navmesh(
    nav: &crate::nav::NavMeshData,
    link: NavOffMeshLink,
) -> Result<NavOffMeshLink, String> {
    let start = crate::nav::snap_to_navmesh(nav, glam::Vec3::from_array(link.start))
        .ok_or_else(|| "начало связи вне навмеша".to_string())?;
    let end = crate::nav::snap_to_navmesh(nav, glam::Vec3::from_array(link.end))
        .ok_or_else(|| "конец связи вне навмеша".to_string())?;
    Ok(NavOffMeshLink {
        start: start.to_array(),
        end: end.to_array(),
        ..link
    })
}

/// Добавить связь в сетку мира (без записи файла). false — сетки нет.
#[cfg(test)]
fn add_off_mesh_link(world: &mut World, link: NavOffMeshLink) -> bool {
    match world.navmesh.as_mut() {
        Some(nav) => {
            std::sync::Arc::make_mut(nav).links.push(link);
            true
        }
        None => false,
    }
}

/// Удалить связь по индексу из сетки мира (без записи файла).
#[cfg(test)]
fn remove_off_mesh_link(world: &mut World, index: usize) -> Option<NavOffMeshLink> {
    let nav = world.navmesh.as_mut()?;
    let data = std::sync::Arc::make_mut(nav);
    (index < data.links.len()).then(|| data.links.remove(index))
}

/// «+ Связь из выделения»: создать, прижать к сетке, записать `.genav`
/// и только после успешной записи заменить `world.navmesh`.
fn add_link_from_selection(world: &mut World, session: &EditorSession) -> Result<String, String> {
    let Some(link) = off_mesh_link_from_selection(world, session) else {
        return Err("Выберите второй объект (Ctrl+клик).".to_string());
    };
    let Some(nav) = world.navmesh.clone() else {
        return Err("Сетка не запечена — сначала «Запечь».".to_string());
    };
    let link = prepare_link_for_navmesh(&nav, link)?;
    let mut data = (*nav).clone();
    data.links.push(link);
    persist_navmesh_data(world, &data)?;
    world.navmesh = Some(std::sync::Arc::new(data));
    Ok("Связь добавлена.".to_string())
}

/// «×»: удалить связь, записать `.genav` и только после успеха заменить
/// `world.navmesh` (ошибка записи не оставляет память и диск вразнобой).
fn remove_link_and_persist(world: &mut World, index: usize) -> Result<String, String> {
    let Some(nav) = world.navmesh.clone() else {
        return Err("Сетка не запечена — сначала «Запечь».".to_string());
    };
    let mut data = (*nav).clone();
    if index >= data.links.len() {
        return Err(format!("Связь #{} не найдена.", index + 1));
    }
    data.links.remove(index);
    persist_navmesh_data(world, &data)?;
    world.navmesh = Some(std::sync::Arc::new(data));
    Ok("Связь удалена.".to_string())
}

/// Перезапись текущего `.genav` по готовым данным; без привязки — новый
/// файл (`write_navmesh_asset`) и rel в мире. Вызывать до замены
/// `world.navmesh`, чтобы ошибка не меняла память.
fn persist_navmesh_data(world: &mut World, data: &crate::nav::NavMeshData) -> Result<(), String> {
    match world.navmesh_rel.clone() {
        Some(rel) => write_navmesh_rel(&rel, data),
        None => {
            let rel = write_navmesh_asset(world, data)?;
            world.navmesh_rel = Some(rel);
            Ok(())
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

/// Прочитать и полностью провалидировать `.genav` до импорта в проект.
fn read_navmesh_path(path: &Path) -> Result<crate::nav::NavMeshData, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let asset = crate::nav::NavMeshAsset::from_genav_str(&text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    crate::nav::NavMeshData::from_asset(&asset)
}

/// Записать канонический `.genav` без изменения привязки текущей сцены.
fn write_navmesh_path(path: &Path, data: &crate::nav::NavMeshData) -> Result<(), String> {
    let text = data
        .to_asset()
        .to_genav_string()
        .map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn navmesh_stats(data: &crate::nav::NavMeshData, millis: u128) -> NavmeshBakeStats {
    NavmeshBakeStats {
        cells: data.walkable_cells(),
        polys: data.face_count(),
        tris_equiv: data.walkable_cells() * 2,
        islands: data.island_count,
        area_m2: data.area_m2(),
        millis,
    }
}

fn import_navmesh_dialog(world: &mut World, session: &mut EditorSession) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Навмеш GraphonEngine", &["genav"])
        .set_title("Импорт навмеша")
        .pick_file()
    else {
        return;
    };
    let started = std::time::Instant::now();
    let result = (|| {
        let data = read_navmesh_path(&path)?;
        let config = data.config;
        let Some((_, rel, _)) = crate::content_browser::asset_ops::import_copy(
            Path::new(crate::content_browser::ROOT),
            &path,
            Some("nav"),
        ) else {
            return Err(format!("{}: не удалось скопировать ассет", path.display()));
        };
        world.set_navmesh(data, rel);
        session.navmesh_config = config;
        world.rescan_assets();
        session.browser.invalidate();
        session.refs_dirty = true;
        Ok(navmesh_stats(
            world
                .navmesh
                .as_ref()
                .expect("сетка только что установлена"),
            started.elapsed().as_millis(),
        ))
    })();
    match result {
        Ok(stats) => {
            session.navmesh_last_bake = Some(Ok(stats));
            session.add_toast(
                crate::toast::Kind::Success,
                "Навмеш импортирован и привязан",
            );
        }
        Err(e) => {
            session.navmesh_last_bake = Some(Err(e.clone()));
            session.add_toast(crate::toast::Kind::Error, format!("Импорт навмеша: {e}"));
        }
    }
}

fn export_navmesh_dialog(world: &World, session: &mut EditorSession) {
    let Some(nav) = world.navmesh.as_ref() else {
        return;
    };
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Навмеш GraphonEngine", &["genav"])
        .set_title("Экспорт навмеша")
        .set_file_name(format!("{}.genav", sanitize_stem(&world.scene_name)))
        .save_file()
    else {
        return;
    };
    match write_navmesh_path(&path, nav) {
        Ok(()) => session.add_toast(crate::toast::Kind::Success, "Навмеш экспортирован"),
        Err(e) => {
            session.navmesh_last_bake = Some(Err(e.clone()));
            session.add_toast(crate::toast::Kind::Error, format!("Экспорт навмеша: {e}"));
        }
    }
}

/// Запекание: сбор статики → bake → запись `nav/<сцена>.genav` →
/// привязка к миру. Результат — в сессию (окно показывает статистику
/// или ошибку).
fn bake_now(world: &mut World, session: &mut EditorSession) {
    session.navmesh_link_status = None;
    let tris = world.collect_static_triangles();
    // Авторские off-mesh связи переживают перезапекание (runtime-ассет).
    let links = world
        .navmesh
        .as_ref()
        .map(|nav| nav.links.clone())
        .unwrap_or_default();
    let t0 = std::time::Instant::now();
    match crate::nav::bake_with_links(&tris, &session.navmesh_config, &links) {
        Ok(data) => {
            let stats = navmesh_stats(&data, t0.elapsed().as_millis());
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
    let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
    let dir = root.join("nav");
    std::fs::create_dir_all(&dir).map_err(|e| format!("nav/: {e}"))?;
    let stem = sanitize_stem(&world.scene_name);
    let rel = format!("nav/{stem}.genav");
    write_navmesh_rel(&rel, data)?;
    Ok(rel)
}

/// Перезапись .genav по готовому rel (авторские правки связей).
/// При неудаче `.meta` возвращает прежний файл, чтобы вызывающий не
/// заменял `world.navmesh` при расхождении с диском.
fn write_navmesh_rel(rel: &str, data: &crate::nav::NavMeshData) -> Result<(), String> {
    use crate::asset_ids::{ensure_uid, MetaKind};
    let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
    let text = data
        .to_asset()
        .to_genav_string()
        .map_err(|e| format!("сериализация: {e}"))?;
    let path = root.join(rel);
    let previous = std::fs::read(&path).ok();
    std::fs::write(&path, text).map_err(|e| format!("{rel}: {e}"))?;
    if ensure_uid(path.as_path(), MetaKind::NavMesh).is_none() {
        match previous {
            Some(bytes) => {
                let _ = std::fs::write(&path, bytes);
            }
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
        return Err(format!("{rel}: не удалось записать .meta"));
    }
    Ok(())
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
                    // Текст ниже clip_rect панели/окна в кадр не попадает:
                    // без intersects страж пропускал бы обрезанный хвост.
                    egui::epaint::Shape::Text(t)
                        if c.clip_rect
                            .intersects(egui::Rect::from_min_size(t.pos, t.galley.size())) =>
                    {
                        Some(t.galley.job.text.clone())
                    }
                    _ => None,
                })
                .collect()
        };
        // Док рисуется сразу; плавающее окно — со второго кадра
        // (первый — sizing-пасс). «Связей нет.» — самая нижняя опора,
        // она ловит обрезку новой секции.
        for needle in [
            "Off-mesh связи",
            "Запечь",
            "Импорт…",
            "Экспорт…",
            "Связей нет.",
        ] {
            let texts = run(&mut session, &mut world, true);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        run(&mut session, &mut world, false);
        for needle in [
            "Off-mesh связи",
            "Запечь",
            "Импорт…",
            "Экспорт…",
            "Связей нет.",
        ] {
            let texts = run(&mut session, &mut world, false);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "float: «{needle}» пропал: {texts:?}"
            );
        }
    }

    /// Населённый список связей виден в доке: строка цены внутри
    /// ScrollArea попадает в кадр и не обрезается.
    #[test]
    fn navmesh_window_shows_off_mesh_links() {
        let mut session = crate::editor::test_session();
        session.navmesh_window_open = true;
        session.navmesh_window_docked = true;
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let tris: Vec<[glam::Vec3; 3]> = vec![[
            glam::Vec3::new(0.0, 0.0, 0.0),
            glam::Vec3::new(0.0, 0.0, 10.0),
            glam::Vec3::new(10.0, 0.0, 10.0),
        ]];
        let mut nav = crate::nav::bake(&tris, &crate::nav::NavBakeConfig::default()).unwrap();
        nav.links.push(NavOffMeshLink {
            start: [2.0, 0.0, 8.0],
            end: [8.0, 0.0, 9.0],
            cost: 1.0,
            bidirectional: true,
        });
        world.set_navmesh(nav, "nav/test.genav".into());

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
                egui::epaint::Shape::Text(t)
                    if c.clip_rect
                        .intersects(egui::Rect::from_min_size(t.pos, t.galley.size())) =>
                {
                    Some(t.galley.job.text.clone())
                }
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("цена 1.0")),
            "строка связи видна: {texts:?}"
        );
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

    #[test]
    fn genav_file_io_round_trip_and_validation() {
        struct TempDir(std::path::PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = TempDir(
            std::env::temp_dir().join(format!("ge_genav_io_{}_{unique}", std::process::id())),
        );
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("floor.genav");
        let tris = [
            [
                glam::Vec3::new(0.0, 0.0, 0.0),
                glam::Vec3::new(0.0, 0.0, 10.0),
                glam::Vec3::new(10.0, 0.0, 10.0),
            ],
            [
                glam::Vec3::new(0.0, 0.0, 0.0),
                glam::Vec3::new(10.0, 0.0, 10.0),
                glam::Vec3::new(10.0, 0.0, 0.0),
            ],
        ];
        let data = crate::nav::bake(&tris, &crate::nav::NavBakeConfig::default()).unwrap();
        write_navmesh_path(&path, &data).unwrap();
        let loaded = read_navmesh_path(&path).unwrap();
        assert_eq!(loaded.to_asset(), data.to_asset());

        std::fs::write(&path, "kind: navmesh\nversion: 4\n").unwrap();
        assert!(read_navmesh_path(&path).is_err(), "битый файл отклонён");
        write_navmesh_path(&path, &data).unwrap();
        let future =
            std::fs::read_to_string(&path)
                .unwrap()
                .replacen("version: 4", "version: 99", 1);
        std::fs::write(&path, future).unwrap();
        assert!(
            read_navmesh_path(&path).is_err(),
            "будущая версия отклонена"
        );
    }

    /// Чистые хелперы авторских связей: создание из выделения, добавление
    /// и удаление в сетке мира — без записи .genav на диск.
    #[test]
    fn off_mesh_link_helpers_create_add_remove() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        assert!(world.instances.len() >= 2, "в демо-сцене есть объекты");
        let mut session = crate::editor::test_session();
        let anchor_id = world.instances[0].id;
        let other_id = world.instances[1].id;
        session.selected = Some(0);
        session.extra_selected = vec![other_id];
        let link = off_mesh_link_from_selection(&world, &session).expect("связь из выделения");
        let anchor_pos = world
            .world_transform_of(anchor_id)
            .unwrap()
            .w_axis
            .truncate();
        let other_pos = world
            .world_transform_of(other_id)
            .unwrap()
            .w_axis
            .truncate();
        assert_eq!(link.start, anchor_pos.to_array());
        assert_eq!(link.end, other_pos.to_array());
        assert_eq!(link.cost, 1.0);
        assert!(link.bidirectional, "связь по умолчанию двусторонняя");

        // Без второго выделения связи нет.
        session.extra_selected.clear();
        assert!(off_mesh_link_from_selection(&world, &session).is_none());

        // Нет сетки — добавить нельзя.
        assert!(!add_off_mesh_link(&mut world, link));

        let tris: Vec<[glam::Vec3; 3]> = vec![[
            glam::Vec3::new(0.0, 0.0, 0.0),
            glam::Vec3::new(0.0, 0.0, 10.0),
            glam::Vec3::new(10.0, 0.0, 10.0),
        ]];
        let nav = crate::nav::bake(&tris, &crate::nav::NavBakeConfig::default()).unwrap();
        world.set_navmesh(nav, "nav/test.genav".into());
        // Авторские концы прижимаются к полу (пивот объекта может быть выше).
        let raw = NavOffMeshLink {
            start: [2.0, 5.0, 8.0],
            end: [8.0, 5.0, 9.0],
            cost: 1.0,
            bidirectional: true,
        };
        let snapped =
            prepare_link_for_navmesh(world.navmesh.as_ref().unwrap(), raw).expect("прижатие");
        assert!(snapped.start[1].abs() < 1e-3, "{snapped:?}");
        assert!(snapped.end[1].abs() < 1e-3, "{snapped:?}");
        let outside = NavOffMeshLink {
            start: [50.0, 0.0, 50.0],
            ..raw
        };
        assert!(
            prepare_link_for_navmesh(world.navmesh.as_ref().unwrap(), outside).is_err(),
            "точка вне сетки отклоняется"
        );
        assert!(add_off_mesh_link(&mut world, link));
        assert_eq!(world.navmesh.as_ref().unwrap().links, vec![link]);
        assert_eq!(remove_off_mesh_link(&mut world, 0), Some(link));
        assert!(world.navmesh.as_ref().unwrap().links.is_empty());
        assert_eq!(remove_off_mesh_link(&mut world, 0), None);
    }
}
