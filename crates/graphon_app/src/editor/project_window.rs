//! Окно «Проект» (ПР5): единая точка правки project.gproj из UI — имя
//! проекта, сцены билда (список + стартовая), 16 слоёв, матрица коллизий
//! слоёв (симметричная) и иерархический словарь тегов (закрытый реестр:
//! выбор только из него, глобальный рефакторинг — диалогом ниже).
//! Правки — write-through на диск сразу (как .gmat, этап 43): это не
//! контент сцены — undo-историю и touch() (scene_version) не трогаем.
//! Пара «док справа / плавающее окно» — паттерн ANIM_SPEC (windows.rs).

use super::{
    windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec},
    EditorSession, WIN_PROJECT,
};
use crate::world::World;

/// Пара «Проект»: правый док (как «Анимация») или плавающее окно.
const PROJECT_SPEC: DockSpec = DockSpec {
    panel_id: "project_dock",
    side: DockSide::Right,
    panel_default: 300.0,
    panel_min: 220.0,
    win_width: 380.0,
    win_size: None,
    win_pos: Some([880.0, 90.0]),
    collapsible: false,
    pin: Some(("pin_project", "Прикрепить «Проект» (правый док)")),
};

pub(crate) fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &PROJECT_SPEC,
        ui,
        session.project_open,
        session.project_docked,
        |ui| project_body_ui(ui, world, session),
    )
}

pub(crate) fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_PROJECT);
    let out = floating_window_ui(
        &PROJECT_SPEC,
        ui,
        session.project_open,
        session.project_docked,
        WIN_PROJECT,
        saved,
        |ui| project_body_ui(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_PROJECT, rect);
    }
    session.project_open = out.open;
    if out.pin_dock_clicked {
        session.project_docked = true;
    }
}

/// Write-through на диск: путь тот же, откуда грузился проект
/// (GRAPHON_PROJECT или project.gproj рядом с assets/). Ошибка — warn в
/// лог (диалог писать нечего — файл починят вне редактора).
fn save(world: &World) {
    if let Err(e) = world.project.save(&world.project_path) {
        log::warn!("проект: запись не удалась: {e}");
    }
}

/// Детерминированный цвет слоя: золотой угол — соседние слои различимы.
fn layer_color(i: usize) -> egui::Color32 {
    let hue = (i as f32 * 47.0) % 360.0;
    egui::ecolor::Hsva::new(hue / 360.0, 0.55, 0.85, 1.0).into()
}

/// Использование тега: сущности сцены ВСЕХ видов (теги несут объекты,
/// огни, камеры, пустышки, эмиттеры, частицы, декали, пост-вольюмы) +
/// ноды загруженных .geb (HasTag/FindByTag/Chase/AddTag/RemoveTag).
fn tag_usage(world: &World, tag: &str) -> usize {
    let mut n = 0;
    macro_rules! count {
        ($($vec:ident),*) => {
            $(n += world.$vec.iter().filter(|o| o.tags.iter().any(|t| t == tag)).count();)*
        };
    }
    count!(
        instances,
        lights,
        cameras,
        groups,
        emitters,
        particles,
        decals,
        post_volumes
    );
    for g in world.behavior_graphs.values() {
        for node in &g.nodes {
            // v2: теги — строковые параметры теговых видов (kind по строке).
            let hit = match node.kind.as_str() {
                "has-tag" | "find-by-tag" | "add-tag" | "remove-tag" => {
                    node.param_str("tag") == tag
                }
                "chase" => node.param_str("target_tag") == tag,
                _ => false,
            };
            if hit {
                n += 1;
            }
        }
    }
    n
}

fn project_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            general_section(ui, world);
            scenes_section(ui, world, session);
            layers_section(ui, world);
            physics_section(ui, world);
            tags_section(ui, world);
            input_section(ui, world);
            cursor_section(ui, world);
            build_section(ui, world, session);
            saves_section(ui, world, session);
        });
    // Диалоги тегов — поверх дока и плавающего окна одинаково.
    tag_rename_dialog_ui(ui.ctx(), world);
    tag_collect_dialog_ui(ui.ctx(), world);
}

/// Id temp-памяти egui диалогов тегов (Id::new не const — fn).
fn tag_rename_dialog_id() -> egui::Id {
    egui::Id::new("tag_rename_dialog")
}
fn tag_collect_dialog_id() -> egui::Id {
    egui::Id::new("tag_collect_dialog")
}

/// Состояние диалога глобального переименования тега (temp-память egui).
#[derive(Clone, Default)]
struct TagRenameDialog {
    tag: String,
    new_name: String,
    /// Затронутые файлы: None — превью ещё не собиралось.
    preview: Option<Vec<String>>,
    /// Битые кандидаты с причинами (показываются, но не мешают).
    broken: Vec<(String, String)>,
    /// Итог после применения (кнопка блокируется — повторный клик опасен).
    done: Option<String>,
}

/// Диалог переименования: валидация имени, превью затронутых файлов,
/// применение — живой мир + диск (кроме открытой сцены) + словарь.
fn tag_rename_dialog_ui(ctx: &egui::Context, world: &mut World) {
    let Some(mut dlg) = ctx.data_mut(|d| d.get_temp::<TagRenameDialog>(tag_rename_dialog_id()))
    else {
        return;
    };
    let mut open = true;
    egui::Window::new("Переименование тега")
        .collapsible(false)
        .resizable(false)
        .default_width(360.0)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.label(format!("Тег: {}", dlg.tag));
            ui.horizontal(|ui| {
                ui.label("Новое имя");
                ui.add(egui::TextEdit::singleline(&mut dlg.new_name).desired_width(220.0));
            });
            let name_err = if !crate::project::tag_path_valid(&dlg.new_name) {
                Some("недопустимое имя: сегменты через точку, без пробелов")
            } else if dlg.new_name == dlg.tag {
                Some("имя не изменилось")
            } else if world.project.tags.iter().any(|t| *t == dlg.new_name) {
                Some("тег с таким именем уже есть в словаре")
            } else {
                None
            };
            if let Some(e) = name_err {
                ui.colored_label(egui::Color32::LIGHT_RED, e);
            }
            ui.separator();
            if ui.button("Собрать затронутые файлы").clicked() {
                let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
                let files = crate::tag_ops::scan_tag_files(root);
                let (hits, broken) = crate::tag_ops::files_with_tag(root, &files, &dlg.tag);
                dlg.preview = Some(hits);
                dlg.broken = broken;
            }
            match &dlg.preview {
                None => {
                    ui.weak("превью не собрано — нажмите «Собрать затронутые файлы»");
                }
                Some(hits) => {
                    ui.label(format!("Затронуто файлов: {}", hits.len()));
                    for h in hits {
                        ui.monospace(h);
                    }
                    if hits.iter().any(|h| *h == world.scene_path) {
                        ui.weak(
                            "открытая сцена переименуется в памяти и будет \
                             помечена несохранённой",
                        );
                    }
                }
            }
            for (f, why) in &dlg.broken {
                ui.colored_label(egui::Color32::GOLD, format!("⚠ {f}: {why}"));
            }
            ui.separator();
            let can_apply = name_err.is_none() && dlg.preview.is_some() && dlg.done.is_none();
            if ui
                .add_enabled(can_apply, egui::Button::new("Переименовать"))
                .on_disabled_hover_text(if dlg.done.is_some() {
                    "рефакторинг уже применён — закройте диалог"
                } else {
                    "сначала соберите превью и исправьте имя"
                })
                .clicked()
            {
                let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
                let files = crate::tag_ops::scan_tag_files(root);
                let exclude = if world.scene_path.is_empty() {
                    None
                } else {
                    Some(world.scene_path.clone())
                };
                let report = crate::tag_ops::rename_tag_in_files(
                    root,
                    &files,
                    &dlg.tag,
                    &dlg.new_name,
                    exclude.as_deref(),
                );
                let live = crate::tag_ops::rename_tag_in_world(world, &dlg.tag, &dlg.new_name);
                save(world);
                for (f, why) in &report.skipped {
                    log::warn!("рефакторинг тегов: {f}: {why}");
                }
                let msg = format!(
                    "переписано файлов: {}, замен в открытой сцене: {}, пропущено: {}",
                    report.renamed_files,
                    live,
                    report.skipped.len()
                );
                log::info!(
                    "рефакторинг тегов: «{}» → «{}»: {msg}",
                    dlg.tag,
                    dlg.new_name
                );
                dlg.done = Some(msg);
            }
            if let Some(done) = &dlg.done {
                ui.colored_label(egui::Color32::LIGHT_GREEN, done);
            }
        });
    if open {
        ctx.data_mut(|d| d.insert_temp(tag_rename_dialog_id(), dlg));
    } else {
        ctx.data_mut(|d| d.remove_temp::<TagRenameDialog>(tag_rename_dialog_id()));
    }
}

/// Состояние диалога «Собрать из контента»: найденные теги + галочки.
#[derive(Clone, Default)]
struct TagCollectDialog {
    found: Vec<(String, bool)>,
}

/// Диалог добавления в словарь тегов из контента (чек-лист найденного).
fn tag_collect_dialog_ui(ctx: &egui::Context, world: &mut World) {
    let Some(mut dlg) = ctx.data_mut(|d| d.get_temp::<TagCollectDialog>(tag_collect_dialog_id()))
    else {
        return;
    };
    let mut open = true;
    // Window::open держит &mut open до конца show — флаг закрытия из
    // замыкания выносим отдельно.
    let mut apply_close = false;
    egui::Window::new("Теги вне словаря")
        .collapsible(false)
        .open(&mut open)
        .show(ctx, |ui| {
            if dlg.found.is_empty() {
                ui.label("Все теги сцен и графов уже есть в словаре.");
            } else {
                ui.label(format!("Найдено тегов вне словаря: {}", dlg.found.len()));
                let mut all = true;
                for (_, on) in &dlg.found {
                    all &= *on;
                }
                if ui
                    .button(if all {
                        "Снять все"
                    } else {
                        "Выбрать все"
                    })
                    .clicked()
                {
                    for (_, on) in &mut dlg.found {
                        *on = !all;
                    }
                }
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for (t, on) in &mut dlg.found {
                            ui.checkbox(on, t.as_str());
                        }
                    });
                let picked = dlg.found.iter().filter(|(_, on)| *on).count();
                if ui
                    .add_enabled(
                        picked > 0,
                        egui::Button::new(format!("Добавить ({picked})")),
                    )
                    .clicked()
                {
                    for (t, on) in &dlg.found {
                        if *on && !world.project.tags.contains(t) {
                            world.project.tags.push(t.clone());
                        }
                    }
                    world.project.tags.sort();
                    save(world);
                    apply_close = true;
                }
            }
        });
    if open && !apply_close {
        ctx.data_mut(|d| d.insert_temp(tag_collect_dialog_id(), dlg));
    } else {
        ctx.data_mut(|d| d.remove_temp::<TagCollectDialog>(tag_collect_dialog_id()));
    }
}

/// Карта ввода: активный ассет .geim для Play. Не задана — встроенный
/// дефолт (бывший хардкод). Менеджер подхватывает назначение в кадре
/// (assign_if_changed) — перезапуск не нужен.
fn input_section(ui: &mut egui::Ui, world: &mut World) {
    egui::CollapsingHeader::new("Ввод")
        .id_salt("project_input_section")
        .default_open(true)
        .show(ui, |ui| {
            let mut entries = Vec::new();
            crate::content_browser::walk_files(
                std::path::Path::new(crate::content_browser::ROOT),
                "",
                &mut entries,
            );
            let mut rels: Vec<String> = entries
                .into_iter()
                .filter(|e| e.kind == crate::content_browser::AssetKind::InputMap)
                .map(|e| e.rel)
                .collect();
            rels.sort();
            let current = world.project.input_map.clone().unwrap_or_default();
            egui::ComboBox::from_id_salt("project_input_map")
                .selected_text(if current.is_empty() {
                    "(встроенный дефолт)"
                } else {
                    current.as_str()
                })
                .width(220.0)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(current.is_empty(), "(встроенный дефолт)")
                        .clicked()
                    {
                        world.project.input_map = None;
                        save(world);
                    }
                    for rel in rels {
                        if ui.selectable_label(current == rel, rel.as_str()).clicked() {
                            world.project.input_map = Some(rel);
                            save(world);
                        }
                    }
                });
            ui.small("действия/оси Play: ребиндинг и правка — окно «Ввод»");
        });
}

/// Кастомный курсор игры: rel-путь PNG/.gtex от корня assets + хот-спот
/// (точка клика в пикселях картинки). Пусто — системный курсор. Смена в
/// рантайме — нода ui-set-cursor, показ в Play — нода ui-cursor-captured.
fn cursor_section(ui: &mut egui::Ui, world: &mut World) {
    egui::CollapsingHeader::new("Курсор")
        .id_salt("project_cursor_section")
        .default_open(false)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Картинка");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut world.project.cursor)
                            .desired_width(220.0)
                            .hint_text("ui/cursor.png"),
                    )
                    .changed()
                {
                    save(world);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Хот-спот");
                for (i, axis) in ["x", "y"].iter().enumerate() {
                    if ui
                        .add(
                            egui::DragValue::new(&mut world.project.cursor_hotspot[i])
                                .prefix(format!("{axis} "))
                                .range(0..=2047),
                        )
                        .changed()
                    {
                        save(world);
                    }
                }
            });
            ui.small("пусто — системный курсор; в Play курсор виден после ноды ui-cursor-captured");
        });
}

/// Общие: имя проекта (пишется в project.gproj).
fn general_section(ui: &mut egui::Ui, world: &mut World) {
    egui::CollapsingHeader::new("Общие")
        .id_salt("project_general_section")
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Имя");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut world.project.name)
                            .desired_width(180.0)
                            .hint_text("GraphonProject"),
                    )
                    .changed()
                {
                    save(world);
                }
            });
            ui.small("пишется в project.gproj рядом с assets/");
        });
}

/// Сцены билда: добавление (диалог/открытая сцена), удаление, ↑↓,
/// радиокнопка стартовой, бейдж «●» активной в редакторе.
fn scenes_section(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Сцены")
        .id_salt("project_scenes_section")
        .default_open(true)
        .show(ui, |ui| {
            let active = session.scene_path.replace('\\', "/");
            let start = world
                .project
                .start_scene
                .as_ref()
                .map(|r| (r.uid, r.path.clone()));
            let mut action: Option<SceneAction> = None;
            for i in 0..world.project.scenes.len() {
                let (uid, path) = {
                    let r = &world.project.scenes[i];
                    (r.uid, r.path.clone())
                };
                let file = crate::project::scene_file_path(&path);
                let is_active = active == file || active.ends_with(&format!("/{path}"));
                let is_start = start.as_ref() == Some(&(uid, path.clone()));
                ui.horizontal(|ui| {
                    if ui
                        .radio(is_start, "")
                        .on_hover_text("Стартовая сцена")
                        .clicked()
                    {
                        action = Some(SceneAction::SetStart(i));
                    }
                    let label = if is_active {
                        format!("● {path}")
                    } else {
                        path.clone()
                    };
                    ui.label(label).on_hover_text(&file);
                    // Кнопки действий — в естественном порядке (без
                    // with_layout(right_to_left): смена layout в теле секции
                    // сдвигает последующие группы за край — egui-layout-guard,
                    // ловушка 5).
                    if ui
                        .small_button("✕")
                        .on_hover_text("Убрать из билда")
                        .clicked()
                    {
                        action = Some(SceneAction::Remove(i));
                    }
                    if i > 0 && ui.small_button("↑").clicked() {
                        action = Some(SceneAction::Move(i, i - 1));
                    }
                    if i + 1 < world.project.scenes.len() && ui.small_button("↓").clicked() {
                        action = Some(SceneAction::Move(i, i + 1));
                    }
                });
            }
            // Пикер сцен внутри редактора (без проводника Windows): все
            // .ges под assets/, уже добавленные скрыты. Состояние тогла —
            // в памяти egui (не сцена, не настройки).
            let picker_id = egui::Id::new("project_scene_picker_open");
            let mut picker_open = ui
                .ctx()
                .data_mut(|d| d.get_temp::<bool>(picker_id).unwrap_or(false));
            ui.horizontal(|ui| {
                if ui
                    .button("＋ из списка…")
                    .on_hover_text("Выбрать сцену из списка .ges под assets/")
                    .clicked()
                {
                    picker_open = !picker_open;
                }
                let can_add_open = !session.scene_path.is_empty();
                if ui
                    .add_enabled(can_add_open, egui::Button::new("＋ открытую"))
                    .on_hover_text("Добавить открытую в редакторе сцену в билд")
                    .clicked()
                {
                    let rel = session
                        .scene_path
                        .replace('\\', "/")
                        .trim_start_matches("assets/")
                        .to_string();
                    action = Some(SceneAction::Add(rel));
                }
            });
            // Список пикера — под строкой кнопок (ScrollArea в horizontal
            // получила бы высоту строки и обрезалась — egui-layout-guard,
            // ловушка 1).
            if picker_open {
                let existing: Vec<String> = world
                    .project
                    .scenes
                    .iter()
                    .map(|r| r.path.clone())
                    .collect();
                let candidates: Vec<String> = crate::ribbon::list_scenes()
                    .into_iter()
                    .filter(|p| !existing.iter().any(|e| e == p))
                    .collect();
                egui::ScrollArea::vertical()
                    .id_salt("project_scene_picker")
                    .max_height(160.0)
                    .show(ui, |ui| {
                        if candidates.is_empty() {
                            ui.weak("(все сцены уже в билде)");
                        }
                        for rel in &candidates {
                            if ui.selectable_label(false, rel).clicked() {
                                action = Some(SceneAction::Add(rel.clone()));
                                picker_open = false;
                            }
                        }
                    });
            }
            ui.ctx().data_mut(|d| d.insert_temp(picker_id, picker_open));
            match action {
                Some(SceneAction::SetStart(i)) => {
                    world.project.start_scene = Some(world.project.scenes[i].clone());
                    save(world);
                }
                Some(SceneAction::Remove(i)) => {
                    let removed = world.project.scenes.remove(i);
                    if world.project.start_scene.as_ref() == Some(&removed) {
                        world.project.start_scene = None;
                    }
                    save(world);
                }
                Some(SceneAction::Move(a, b)) => {
                    world.project.scenes.swap(a, b);
                    save(world);
                }
                Some(SceneAction::Add(rel)) => {
                    if rel.is_empty() || world.project.scenes.iter().any(|r| r.path == rel) {
                        log::info!("сцена «{rel}» уже в билде или путь пуст");
                    } else {
                        let uid = world.assets.uid_of(&rel).unwrap_or(0);
                        world
                            .project
                            .scenes
                            .push(crate::scene::GesRef { uid, path: rel });
                        save(world);
                    }
                }
                None => {}
            }
        });
}

enum SceneAction {
    SetStart(usize),
    Remove(usize),
    Move(usize, usize),
    Add(String),
}

/// Слои: 16 строк «цветной квадрат + имя» (пустое — «Слой N» на экране).
fn layers_section(ui: &mut egui::Ui, world: &mut World) {
    egui::CollapsingHeader::new("Слои")
        .id_salt("project_layers_section")
        .default_open(true)
        .show(ui, |ui| {
            for i in 0..crate::project::LAYER_COUNT {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 3.0, layer_color(i));
                    let mut name = world.project.layers[i].clone();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut name)
                                .desired_width(160.0)
                                .hint_text(format!("Слой {i}")),
                        )
                        .changed()
                    {
                        world.project.layers[i] = name;
                        save(world);
                    }
                });
            }
            ui.small("пустое имя — «Слой N»; слой 0 — default");
        });
}

/// Физика: матрица 16×16 ячеек (рисованные квадраты, клик переключает
/// пару) с именами слоёв; правка зеркалится симметрично — как нормализует
/// загрузка проекта. Компактная раскладка без горизонтального скролла:
/// влезает и в док (300), и в плавающее окно (egui-layout-guard, ловушка 2а).
fn physics_section(ui: &mut egui::Ui, world: &mut World) {
    const CELL: f32 = 14.0;
    egui::CollapsingHeader::new("Физика — коллизии слоёв")
        .id_salt("project_physics_section")
        .default_open(true)
        .show(ui, |ui| {
            // Шапка: индексы столбцов над ячейками (отступ под подпись строки).
            ui.horizontal(|ui| {
                ui.allocate_exact_size(egui::vec2(64.0, CELL), egui::Sense::hover());
                let head = ui.min_rect();
                for b in 0..crate::project::LAYER_COUNT {
                    ui.painter().text(
                        head.min + egui::vec2(b as f32 * CELL + CELL * 0.5, CELL * 0.5),
                        egui::Align2::CENTER_CENTER,
                        b.to_string(),
                        egui::FontId::proportional(9.0),
                        ui.visuals().weak_text_color(),
                    );
                }
            });
            let mut toggle: Option<(usize, usize)> = None;
            for a in 0..crate::project::LAYER_COUNT {
                ui.horizontal(|ui| {
                    let mut label = format!("{a} {}", world.project.layer_label(a));
                    let mut n = label.len().min(14);
                    while !label.is_char_boundary(n) {
                        n -= 1;
                    }
                    label.truncate(n);
                    ui.label(egui::RichText::new(label).size(11.0));
                    let (row_rect, row) = ui.allocate_exact_size(
                        egui::vec2(CELL * crate::project::LAYER_COUNT as f32, CELL),
                        egui::Sense::click(),
                    );
                    for b in 0..crate::project::LAYER_COUNT {
                        let cell = egui::Rect::from_min_size(
                            row_rect.min + egui::vec2(b as f32 * CELL, 1.0),
                            egui::vec2(CELL - 1.0, CELL - 2.0),
                        );
                        let on = world.project.collision[a][b];
                        ui.painter().rect_filled(
                            cell,
                            1.5,
                            if on {
                                crate::theme::ACCENT
                            } else {
                                ui.visuals().extreme_bg_color
                            },
                        );
                    }
                    if row.clicked() {
                        if let Some(pos) = row.interact_pointer_pos() {
                            let b = ((pos.x - row_rect.min.x) / CELL) as usize;
                            if b < crate::project::LAYER_COUNT {
                                toggle = Some((a, b));
                            }
                        }
                    }
                    row.on_hover_text(format!(
                        "Строка {} — клик по ячейке переключает пару (зеркально)",
                        world.project.layer_label(a)
                    ));
                });
            }
            if let Some((a, b)) = toggle {
                let on = !world.project.collision[a][b];
                world.project.collision[a][b] = on;
                world.project.collision[b][a] = on;
                save(world);
            }
            ui.small("клик — вкл/выкл пары; ✓ зеркалится симметрично");
        });
}

/// Сборка (Б4): папка/версия билда (write-through в project.gproj) и
/// прогресс фоновой сборки — статус, хвост лога, отмена. Кнопки запуска
/// живут в ленте («Файл» → «Сборка»), здесь — настройки и наблюдение.
fn build_section(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    use crate::build::job::BuildStatus;
    egui::CollapsingHeader::new("Сборка")
        .id_salt("project_build_section")
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Папка");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut world.project.build.output_dir)
                            .desired_width(160.0)
                            .hint_text("build"),
                    )
                    .changed()
                {
                    save(world);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Версия");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut world.project.build.version)
                            .desired_width(160.0)
                            .hint_text("1.0"),
                    )
                    .changed()
                {
                    save(world);
                }
            });

            // Плеер (Б5): уходят в data/player.cfg при сборке (когда конфиг
            // не дефолтный).
            ui.separator();
            ui.label("Плеер");
            let mut p = world.project.build.player.clone();
            let mut edited = false;
            // Режим окна: показываем эффективный (legacy fullscreen мапится
            // в Fullscreen), правка пишет явный mode.
            let mut mode = p.effective_mode();
            ui.horizontal(|ui| {
                ui.label("Режим окна:");
                egui::ComboBox::from_id_salt("player_window_mode")
                    .selected_text(mode.label())
                    .show_ui(ui, |ui| {
                        for m in crate::window_mode::WindowMode::ALL {
                            ui.selectable_value(&mut mode, m, m.label());
                        }
                    });
            });
            if mode != p.effective_mode() {
                p.mode = Some(mode);
                edited = true;
            }
            if mode == crate::window_mode::WindowMode::Exclusive {
                // Видеорежим монитора редактора (окно живёт в сессии);
                // без него — точный ввод уходит в player.cfg как есть.
                let mut sel = p.video_mode;
                if let Some(window) = session.window.as_ref() {
                    let modes = crate::window_mode::monitor_video_modes(window);
                    if !modes.is_empty() {
                        let text = sel
                            .map(|v| {
                                format!(
                                    "{}×{} @ {:.0} Гц",
                                    v.width,
                                    v.height,
                                    v.refresh_mhz as f32 / 1000.0
                                )
                            })
                            .unwrap_or_else(|| "Нативное (макс. частота)".to_string());
                        egui::ComboBox::from_id_salt("player_video_mode")
                            .selected_text(text)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut sel, None, "Нативное (макс. частота)");
                                for v in modes {
                                    ui.selectable_value(
                                        &mut sel,
                                        Some(v),
                                        format!(
                                            "{}×{} @ {:.0} Гц",
                                            v.width,
                                            v.height,
                                            v.refresh_mhz as f32 / 1000.0
                                        ),
                                    );
                                }
                            });
                    }
                }
                if sel != p.video_mode {
                    p.video_mode = sel;
                    edited = true;
                }
            }
            ui.horizontal(|ui| {
                ui.label("Размер окна");
                edited |= ui
                    .add(egui::DragValue::new(&mut p.width).range(640..=8192))
                    .changed();
                ui.label("×");
                edited |= ui
                    .add(egui::DragValue::new(&mut p.height).range(480..=8192))
                    .changed();
            });
            edited |= ui
                .checkbox(&mut p.vsync, "Вертикальная синхронизация")
                .changed();
            ui.horizontal(|ui| {
                ui.label("Лимит FPS");
                edited |= ui
                    .add(egui::DragValue::new(&mut p.max_fps).range(0.0..=1000.0))
                    .changed();
                ui.small("0 — без лимита");
            });
            edited |= ui
                .checkbox(&mut p.autosave_on_exit, "Автосейв при выходе")
                .changed();
            edited |= ui
                .checkbox(
                    &mut p.continue_last_save,
                    "Продолжать с последнего сохранения",
                )
                .changed();
            if edited {
                world.project.build.player = p;
                save(world);
            }
            ui.small("размер/лимит/сейвы — в data/player.cfg при сборке");

            ui.small("данные (runtime-форматы) + плеер; кнопки — в ленте «Файл»");

            // Статус и хвост лога. Guard не живёт дальше match — кнопкам
            // (request_cancel/acknowledge с &mut session) нужен свободный заём.
            let snapshot = match session.build.lock() {
                Ok(m) => Some((m.status.clone(), m.log.clone(), m.started)),
                Err(_) => None,
            };
            if let Some((status, log, started)) = snapshot {
                match &status {
                    BuildStatus::Idle => {}
                    BuildStatus::Running(step) => {
                        let secs = started.map_or(0.0, |s| s.elapsed().as_secs_f32());
                        ui.label(format!("⏳ сборка: {step}… ({secs:.0} с)"));
                        if ui.button("Отмена").clicked() {
                            crate::build::job::request_cancel(session);
                        }
                    }
                    BuildStatus::Done(dir) => {
                        ui.label(format!("✔ готово: {}", dir.display()));
                        ui.horizontal(|ui| {
                            if ui.button("Играть").clicked() {
                                // Именованный exe билда; фолбэк player.exe.
                                let named =
                                    dir.join(crate::build::job::game_exe_name(&world.project.name));
                                let exe = if named.is_file() {
                                    named
                                } else {
                                    dir.join("player.exe")
                                };
                                if let Err(e) = std::process::Command::new(&exe)
                                    .current_dir(dir)
                                    // Отсоединённый плеер живёт после выхода
                                    // редактора: не наследуем его stdio-pipe.
                                    .stdin(std::process::Stdio::null())
                                    .stdout(std::process::Stdio::null())
                                    .stderr(std::process::Stdio::null())
                                    .spawn()
                                {
                                    log::warn!("запуск {}: {e}", exe.display());
                                }
                            }
                            if ui.button("Закрыть").clicked() {
                                crate::build::job::acknowledge(session);
                            }
                        });
                    }
                    BuildStatus::Failed(e) => {
                        ui.colored_label(egui::Color32::LIGHT_RED, format!("✖ {e}"));
                        if ui.button("Закрыть").clicked() {
                            crate::build::job::acknowledge(session);
                        }
                    }
                    BuildStatus::Cancelled => {
                        ui.weak("отменено");
                        if ui.button("Закрыть").clicked() {
                            crate::build::job::acknowledge(session);
                        }
                    }
                }
                // Хвост лога виден, пока есть что показывать (и в работе,
                // и после финала — диагностика ошибок копирования и пр.).
                if !log.is_empty() {
                    egui::ScrollArea::vertical()
                        .id_salt("project_build_log")
                        .max_height(120.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in &log {
                                ui.monospace(egui::RichText::new(line).size(11.0));
                            }
                        });
                }
            }
        });
}

/// Секция «Сохранения» (Э4 сейвов рантайма): слоты `saves/*.gesave` —
/// сохранение игрового прогресса (кнопка активна только в Play — вне его
/// рантайм-секций нет), загрузка (в Play продолжает игру; в редакторе
/// заменяет контент сцены, как открытие файла) и удаление. Сейвы вне
/// undo-истории — как файловые операции.
fn saves_section(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Сохранения")
        .id_salt("project_saves_section")
        .default_open(false)
        .show(ui, |ui| {
            // Имя нового слота — temp-память egui (паттерн диалогов тегов).
            let slot_id = egui::Id::new("project_save_slot_name");
            let mut slot = ui
                .ctx()
                .data_mut(|d| d.get_temp::<String>(slot_id))
                .unwrap_or_else(|| "сохранение".to_string());
            ui.add_enabled_ui(world.playing, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut slot)
                            .desired_width(140.0)
                            .hint_text("имя слота"),
                    );
                    if ui.button("Сохранить").clicked() {
                        let path = World::save_slot_path(&slot);
                        match world.save_to_file(&path, &slot) {
                            Ok(()) => session.add_toast(
                                crate::toast::Kind::Success,
                                format!("сейв «{slot}» записан"),
                            ),
                            Err(e) => {
                                log::warn!("сейв «{slot}»: {e}");
                                session.add_toast(crate::toast::Kind::Error, format!("сейв: {e}"));
                            }
                        }
                    }
                });
            });
            ui.ctx().data_mut(|d| d.insert_temp(slot_id, slot));
            if !world.playing {
                ui.small("сохранение игрового прогресса — в Play (F5)");
            }
            // Список слотов, свежайший первым (как в плеере «Продолжить»).
            let slots = World::list_save_slots();
            if slots.is_empty() {
                ui.small("нет сейвов (saves/)");
            }
            for slot in &slots {
                ui.horizontal(|ui| {
                    ui.label(slot.as_str());
                    if ui.button("Загрузить").clicked() {
                        let path = World::save_slot_path(slot);
                        match crate::world::SaveFile::load(&path)
                            .and_then(|save| world.apply_save(&save))
                        {
                            Ok(()) => session.add_toast(
                                crate::toast::Kind::Success,
                                format!("сейв «{slot}» загружен"),
                            ),
                            Err(e) => {
                                log::warn!("сейв «{slot}»: {e}");
                                session
                                    .add_toast(crate::toast::Kind::Error, format!("загрузка: {e}"));
                            }
                        }
                    }
                    if ui.button("×").on_hover_text("Удалить сейв").clicked() {
                        match World::delete_save_slot(slot) {
                            Ok(()) => session.add_toast(
                                crate::toast::Kind::Success,
                                format!("сейв «{slot}» удалён"),
                            ),
                            Err(e) => {
                                log::warn!("сейв «{slot}»: {e}");
                                session
                                    .add_toast(crate::toast::Kind::Error, format!("удаление: {e}"));
                            }
                        }
                    }
                });
            }
            ui.small("в Play загрузка продолжает игру; в редакторе — заменяет контент сцены");
        });
}

/// Узел дерева тегов: сегмент имени, полный путь от корня, признак
/// «зарегистрирован как тег» (промежуточный узел — просто группировка,
/// если короткое имя не заведено отдельным тегом) и дети.
struct TagTreeNode {
    segment: String,
    path: String,
    registered: bool,
    children: Vec<TagTreeNode>,
}

/// Дерево из плоского списка путей с точками. tags предполагается
/// отсортированным, но на ручную правку .gproj сортируем не полагаясь.
fn build_tag_tree(tags: &[String]) -> Vec<TagTreeNode> {
    fn sort_nodes(nodes: &mut Vec<TagTreeNode>) {
        nodes.sort_by(|a, b| a.segment.cmp(&b.segment));
        for n in nodes.iter_mut() {
            sort_nodes(&mut n.children);
        }
    }
    let mut roots: Vec<TagTreeNode> = Vec::new();
    for tag in tags {
        let mut level = &mut roots;
        let mut path = String::new();
        for seg in tag.split('.') {
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(seg);
            let node = match level.iter().position(|n| n.segment == seg) {
                Some(i) => &mut level[i],
                None => {
                    level.push(TagTreeNode {
                        segment: seg.to_string(),
                        path: path.clone(),
                        registered: false,
                        children: Vec::new(),
                    });
                    level.last_mut().expect("только что push")
                }
            };
            node.registered |= node.path == *tag;
            level = &mut node.children;
        }
    }
    sort_nodes(&mut roots);
    roots
}

/// Одна строка дерева тегов: сегмент, использование, кнопки. Возвращаемые
/// действия применяются вызывающим кодом после замыкания (борьба с
/// заимствованиями egui).
fn tag_node_ui(
    ui: &mut egui::Ui,
    world: &World,
    node: &TagTreeNode,
    depth: usize,
    remove: &mut Option<String>,
    prefix: &mut Option<String>,
    rename: &mut Option<String>,
) {
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 14.0);
        let text = if node.registered {
            egui::RichText::new(&node.segment)
        } else {
            egui::RichText::new(&node.segment).weak()
        };
        ui.label(text);
        if node.registered {
            let used = tag_usage(world, &node.path);
            ui.weak(format!("×{used}"));
            if used == 0 {
                ui.weak("(не используется)");
            }
            let btn = egui::Button::new("✕").small();
            let resp = if used == 0 {
                ui.add(btn).on_hover_text("Убрать из словаря")
            } else {
                ui.add_enabled(false, btn)
                    .on_disabled_hover_text("Используется — сначала снимите тег с объектов и нод")
            };
            if resp.clicked() {
                *remove = Some(node.path.clone());
            }
            if ui
                .small_button("✎")
                .on_hover_text(
                    "Переименовать тег во всех сценах, префабах и графах \
                     поведения (глобальный рефакторинг)",
                )
                .clicked()
            {
                *rename = Some(node.path.clone());
            }
            if ui
                .small_button("＋")
                .on_hover_text("Дочерний тег — подставит префикс в поле ввода")
                .clicked()
            {
                *prefix = Some(format!("{}.", node.path));
            }
        } else if ui
            .small_button("＋")
            .on_hover_text("Завести тег с этим префиксом")
            .clicked()
        {
            *prefix = Some(format!("{}.", node.path));
        }
    });
    for child in &node.children {
        tag_node_ui(ui, world, child, depth + 1, remove, prefix, rename);
    }
}

/// Теги: иерархический словарь проекта (GameplayTags-модель): имена с
/// точками, дерево с дочерними тегами.
fn tags_section(ui: &mut egui::Ui, world: &mut World) {
    egui::CollapsingHeader::new("Теги")
        .id_salt("project_tags_section")
        .default_open(true)
        .show(ui, |ui| {
            let mut remove: Option<String> = None;
            let mut prefix: Option<String> = None;
            let mut rename: Option<String> = None;
            let tree = build_tag_tree(&world.project.tags);
            for node in &tree {
                tag_node_ui(ui, world, node, 0, &mut remove, &mut prefix, &mut rename);
            }
            if let Some(tag) = remove {
                world.project.tags.retain(|t| t != &tag);
                save(world);
            }
            if let Some(tag) = rename {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        tag_rename_dialog_id(),
                        TagRenameDialog {
                            tag: tag.clone(),
                            new_name: tag,
                            preview: None,
                            broken: Vec::new(),
                            done: None,
                        },
                    )
                });
            }
            // Буфер нового тега — в памяти egui (не сцена, не настройки).
            // «＋» у узла дерева подставляет сюда префикс «путь.».
            let buf_id = egui::Id::new("project_tag_add_buf");
            let err_id = egui::Id::new("project_tag_add_err");
            let mut buf = ui
                .ctx()
                .data_mut(|d| d.get_temp::<String>(buf_id).unwrap_or_default());
            let mut err = ui.ctx().data_mut(|d| d.get_temp::<String>(err_id));
            if let Some(p) = prefix {
                buf = p;
                err = None;
                ui.ctx().memory_mut(|m| m.request_focus(buf_id));
            }
            if let Some(e) = &err {
                ui.colored_label(egui::Color32::LIGHT_RED, e);
            }
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut buf)
                        .id(buf_id)
                        .desired_width(180.0)
                        .hint_text("новый тег (ai.enemy…)"),
                );
                let submit = ui.button("＋").clicked()
                    || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                if submit && !buf.trim().is_empty() {
                    let tag = buf.trim().to_string();
                    if !crate::project::tag_path_valid(&tag) {
                        err = Some(format!(
                            "недопустимое имя «{tag}»: сегменты через точку, без пробелов"
                        ));
                    } else if world.project.tags.contains(&tag) {
                        err = Some(format!("тег «{tag}» уже в словаре"));
                    } else {
                        world.project.tags.push(tag);
                        world.project.tags.sort();
                        save(world);
                        buf.clear();
                        err = None;
                        r.request_focus();
                    }
                }
            });
            ui.ctx().data_mut(|d| {
                d.insert_temp(buf_id, buf);
                if let Some(e) = err {
                    d.insert_temp(err_id, e);
                } else {
                    d.remove_temp::<String>(err_id);
                }
            });
            // Легаси-контент на закрытый реестр: скан всех .ges/.gesp/.geb,
            // теги вне словаря предлагается добавить чек-листом.
            if ui
                .button("Собрать из контента…")
                .on_hover_text("Найти теги сцен/графов вне словаря и добавить их")
                .clicked()
            {
                let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
                let files = crate::tag_ops::scan_tag_files(root);
                let known: std::collections::HashSet<String> =
                    world.project.tags.iter().cloned().collect();
                let found = crate::tag_ops::collect_unknown_tags(root, &files, &known);
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        tag_collect_dialog_id(),
                        TagCollectDialog {
                            found: found.into_iter().map(|t| (t, true)).collect(),
                        },
                    )
                });
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Frame {
        texts: Vec<String>,
        places: Vec<(String, egui::Rect)>,
    }

    fn run(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        docked: bool,
        events: Vec<egui::Event>,
    ) -> Frame {
        let mut raw = egui::RawInput::default();
        // 1560px: док-панель обязана показывать ПОЛНУЮ длину контента (все
        // секции включая «Сохранения» — egui-layout-guard; запас над 1400 —
        // секция «Курсор» и рост тегов/сцен реального project.gproj);
        // реальный экран может быть ниже — там работает скролл, но страж
        // проверяет присутствие контента целиком.
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 1560.0),
        ));
        raw.events = events;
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
        let mut texts = Vec::new();
        let mut places = Vec::new();
        for c in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &c.shape {
                texts.push(t.galley.job.text.clone());
                places.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                ));
            }
        }
        Frame { texts, places }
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

    /// Страж видимости (egui-layout-guard): док и плавающее окно. Док
    /// (панель во всю высоту) проверяет ПОЛНУЮ длину — опорные подписи
    /// снизу предполагаемого сгиба («Теги» и контент ниже). Плавающее
    /// окно короче контента: валик вертикального скролла честно режет
    /// хвост — там опорные подписи берутся из видимой части (правило
    /// стража), полную длину уже покрыл док-вариант.
    #[test]
    fn project_window_visible_headless() {
        for docked in [true, false] {
            let ctx = egui::Context::default();
            let mut session = crate::editor::test_session();
            session.project_open = true;
            session.project_docked = docked;
            let mut world = World::new();
            // Дерево тегов: иерархия ai → ai.enemy (сегменты рисуются
            // раздельно: «ai» и «enemy»), счётчик использования, кнопки.
            world.project.tags = vec!["ai".into(), "ai.enemy".into()];
            run(&ctx, &mut world, &mut session, docked, vec![]);
            run(&ctx, &mut world, &mut session, docked, vec![]);
            let f = run(&ctx, &mut world, &mut session, docked, vec![]);
            let needles: &[&str] = if docked {
                &[
                    "Общие",
                    "Сцены",
                    "Слои",
                    "Физика — коллизии слоёв",
                    "Теги",
                    "ai",
                    "enemy",
                    "×0",
                    "новый тег",
                    "Собрать из контента",
                    // Ввод — секция карты ввода .geim: комбо назначения.
                    "Ввод",
                    "(встроенный дефолт)",
                    // Сборка (Б4) — нижняя секция док-панели: её опорные
                    // подписи — снизу предполагаемого сгиба (egui-layout-guard).
                    "Сборка",
                    "Папка",
                    "Версия",
                    // Плеер (Б5) — поля player.cfg внутри «Сборки».
                    "Плеер",
                    "Режим окна",
                    "Лимит FPS",
                    // Сохранения (Э4) — последняя секция; заголовок виден и
                    // в свёрнутом виде, содержимое открывает отдельный страж.
                    "Сохранения",
                ]
            } else {
                // Плавающее окно короткое: валик скролла честно режет середину
                // — опорные подписи только из видимой верхней части; полную
                // длину (дерево тегов, «Собрать из контента», Сборка) покрыл
                // док-вариант (правило egui-layout-guard).
                &["Общие", "Сцены", "Слои"]
            };
            for needle in needles {
                assert!(
                    f.texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {:?}",
                    f.places
                );
            }
        }
    }

    /// Страж секции «Сохранения» (Э4, egui-layout-guard): секция
    /// default-open=false — клик по заголовку открывает, после досвета
    /// (ловушка №11: тело раскрывается по кадрам) содержимое в shapes.
    /// Плавающее окно секцию не видит (ниже валика скролла) — полную
    /// длину проверяет только док-вариант (правило стража), заголовок
    /// плавающего окна в свёрнутом виде уже покрывает страж выше.
    #[test]
    fn saves_section_visible_headless() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.project_open = true;
        session.project_docked = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, true, vec![]);
        run(&ctx, &mut world, &mut session, true, vec![]);
        let f = run(&ctx, &mut world, &mut session, true, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            true,
            click_at(&f.places, "Сохранения"),
        );
        for _ in 0..8 {
            run(&ctx, &mut world, &mut session, true, vec![]);
        }
        let f = run(&ctx, &mut world, &mut session, true, vec![]);
        for needle in [
            "Сохранения",
            // Поле имени заполнено дефолтом «сохранение» (temp-память) —
            // hint «имя слота» рисуется только у пустого поля.
            "сохранение",
            "Сохранить",
            "сохранение игрового прогресса — в Play (F5)",
            // «нет сейвов» — CWD-зависимая строка (параллельные cwd-тесты
            // могут подложить saves/) — не проверяется здесь; список слотов
            // покрывает функциональный тест save_slots_list_latest_delete.
            "в Play загрузка продолжает игру; в редакторе — заменяет контент сцены",
        ] {
            assert!(
                f.texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра: {:?}",
                f.texts
            );
        }
    }

    /// Страж секции «Курсор» (кастомный курсор игры, egui-layout-guard):
    /// default-open=false — клик по заголовку, досвет-кадры (ловушка №11).
    /// Только док-вариант: секция в середине длинного скролла — плавающее
    /// окно честно режет её валиком (правило стража), как у
    /// saves_section_visible_headless.
    #[test]
    fn cursor_section_visible_headless() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.project_open = true;
        session.project_docked = true;
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, true, vec![]);
        run(&ctx, &mut world, &mut session, true, vec![]);
        let f = run(&ctx, &mut world, &mut session, true, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            true,
            click_at(&f.places, "Курсор"),
        );
        for _ in 0..8 {
            run(&ctx, &mut world, &mut session, true, vec![]);
        }
        let f = run(&ctx, &mut world, &mut session, true, vec![]);
        for needle in [
            "Курсор",
            "Картинка",
            // Hint пустого поля — cursor в дефолтном проекте пуст.
            "ui/cursor.png",
            "Хот-спот",
            "пусто — системный курсор",
        ] {
            assert!(
                f.texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра: {:?}",
                f.texts
            );
        }
    }

    /// Правка имени проекта пишется на диск сразу (write-through) и не
    /// трогает scene_version (правки проекта — не контент сцены).
    #[test]
    fn name_edit_writes_through_without_touching_scene_version() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.project_open = true;
        session.project_docked = true;
        let mut world = World::new();
        let tmp = std::env::temp_dir().join(format!(
            "graphon_project_window_{}.gproj",
            std::process::id()
        ));
        world.project_path = tmp.clone();
        let version = world.scene_version;
        // Имитируем правку напрямую (то, что делает general_section).
        world.project.name = "Тестовый Проект".into();
        save(&world);
        let text = std::fs::read_to_string(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert!(text.contains("name: Тестовый Проект"), "{text}");
        assert_eq!(world.scene_version, version, "touch() не двигался");
        // Дефолтный проект после записи не пишет лишнего.
        world.project.name.clear();
        save(&world);
    }

    /// Пикер сцен (ПР5): «＋ из списка…» показывает .ges из assets прямо
    /// в окне (проводник Windows не нужен); клик по сцене добавляет её в
    /// билд и пишется write-through во временный project.gproj.
    #[test]
    fn scene_picker_adds_scene_without_file_dialog() {
        // list_scenes() сканирует assets/ от cwd — входим в корень репо
        // под общим замком cwd-тестов (паттерн ribbon).
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        let _lock = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct CwdGuard(std::path::PathBuf);
        impl Drop for CwdGuard {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();
        let _cwd = CwdGuard(prev);

        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.project_open = true;
        session.project_docked = true;
        let mut world = World::new();
        // write-through — во временный файл, не в репо.
        let tmp = std::env::temp_dir().join(format!("graphon_picker_{}.gproj", std::process::id()));
        world.project_path = tmp.clone();
        world.project.scenes.clear();

        run(&ctx, &mut world, &mut session, true, vec![]);
        let f = run(&ctx, &mut world, &mut session, true, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            true,
            click_at(&f.places, "＋ из списка…"),
        );
        let f = run(&ctx, &mut world, &mut session, true, vec![]);
        assert!(
            f.texts.iter().any(|t| t.contains("scenes/demo.ges")),
            "пикер показывает .ges из assets: {:?}",
            f.texts
        );
        run(
            &ctx,
            &mut world,
            &mut session,
            true,
            click_at(&f.places, "scenes/demo.ges"),
        );
        assert!(
            world
                .project
                .scenes
                .iter()
                .any(|r| r.path == "scenes/demo.ges"),
            "сцена добавлена в билд"
        );
        let text = std::fs::read_to_string(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert!(
            text.contains("scenes/demo.ges"),
            "write-through на диск: {text}"
        );
    }
}
