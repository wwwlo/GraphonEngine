//! Окно «Проект» (ПР5): единая точка правки project.gproj из UI — имя
//! проекта, сцены билда (список + стартовая), 16 слоёв, матрица коллизий
//! слоёв (симметричная) и словарь тегов (источник автодополнения).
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
    if let Some(rect) = out.shown {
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

/// Использование тега: инстансы сцены + ноды загруженных .geb
/// (HasTag/FindByTag/Chase). Словарь — подсказка, где тег задействован.
fn tag_usage(world: &World, tag: &str) -> usize {
    let mut n = world
        .instances
        .iter()
        .filter(|o| o.tags.iter().any(|t| t == tag))
        .count();
    use crate::behavior_graph::BgNodeKind;
    for g in world.behavior_graphs.values() {
        for node in &g.nodes {
            let hit = match &node.kind {
                BgNodeKind::HasTag { tag: t } => t == tag,
                BgNodeKind::FindByTag { tag: t } => t == tag,
                BgNodeKind::Chase { target_tag, .. } => target_tag == tag,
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
            build_section(ui, world, session);
        });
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
                        if ui
                            .selectable_label(current == rel, rel.as_str())
                            .clicked()
                        {
                            world.project.input_map = Some(rel);
                            save(world);
                        }
                    }
                });
            ui.small("действия/оси Play: ребиндинг и правка — окно «Ввод»");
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
                                let named = dir.join(crate::build::job::game_exe_name(
                                    &world.project.name,
                                ));
                                let exe = if named.is_file() { named } else { dir.join("player.exe") };
                                if let Err(e) = std::process::Command::new(&exe)
                                    .current_dir(dir)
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

/// Теги: словарь проекта (источник автодополнения; переименования по
/// сценам нет) с использованием по сцене и .geb.
fn tags_section(ui: &mut egui::Ui, world: &mut World) {
    egui::CollapsingHeader::new("Теги")
        .id_salt("project_tags_section")
        .default_open(true)
        .show(ui, |ui| {
            let mut remove: Option<usize> = None;
            for (i, tag) in world.project.tags.iter().enumerate() {
                let used = tag_usage(world, tag);
                ui.horizontal(|ui| {
                    ui.label(tag);
                    ui.weak(format!("×{used}"));
                    if used == 0 {
                        ui.weak("(не используется)");
                    }
                    if ui
                        .small_button("✕")
                        .on_hover_text("Убрать из словаря")
                        .clicked()
                    {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                world.project.tags.remove(i);
                save(world);
            }
            // Буфер нового тега — в памяти egui (не сцена, не настройки).
            let buf_id = egui::Id::new("project_tag_add_buf");
            let mut buf = ui
                .ctx()
                .data_mut(|d| d.get_temp::<String>(buf_id).unwrap_or_default());
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut buf)
                        .desired_width(140.0)
                        .hint_text("новый тег"),
                );
                let submit = ui.button("＋").clicked()
                    || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                if submit && !buf.trim().is_empty() {
                    let tag = buf.trim().to_string();
                    if !world.project.tags.contains(&tag) {
                        world.project.tags.push(tag);
                        save(world);
                    }
                    buf.clear();
                    r.request_focus();
                }
            });
            ui.ctx().data_mut(|d| d.insert_temp(buf_id, buf));
            ui.small("свободные строки: теги объектов и нод .geb не переименуются");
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
        // 1400px: док-панель обязана показывать ПОЛНУЮ длину контента (все
        // секции включая «Сборку» — egui-layout-guard); реальный экран может
        // быть ниже — там работает скролл, но страж проверяет присутствие
        // контента целиком.
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 1400.0),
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
                    "новый тег",
                    // Ввод — секция карты ввода .geim: комбо назначения.
                    "Ввод",
                    "(встроенный дефолт)",
                    // Сборка (Б4) — нижняя секция док-панели: её опорные
                    // подписи — снизу предполагаемого сгиба (egui-layout-guard).
                    "Сборка",
                    "Папка",
                    "Версия",
                ]
            } else {
                &["Общие", "Сцены", "Слои"]
            };
            for needle in needles {
                assert!(
                    f.texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {:?}",
                    f.texts
                );
            }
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
