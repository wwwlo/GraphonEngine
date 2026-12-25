//! Окно «Анимационная машина»: редактор записей, переходов и вложенных
//! `.geam`. Список и визуальный граф делят один черновик сессии; на канвасе
//! состояния перетаскиваются, ребро выбирается кликом, активные состояние и
//! кроссфейд подсвечиваются по playback. Тулбар содержит скелет, слой,
//! additive-режим и subtree-маску; «Сохранить» перечитывает ассет под прежним
//! uid. Превью по ▶/двойному клику идёт без Play-режима.

use crate::curve_editor::curve_editor;
use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, WIN_MACHINE};
use crate::particles::CurveKey;
use crate::world::World;

const MACHINE_SPEC: DockSpec = DockSpec {
    panel_id: "machine_editor_dock",
    side: DockSide::Right,
    panel_default: 420.0,
    panel_min: 340.0,
    win_width: 760.0,
    win_size: Some([760.0, 720.0]),
    win_pos: None,
    collapsible: false,
    pin: Some((
        "pin_machine",
        "Прикрепить «Анимационную машину» (правый док)",
    )),
};

/// Док-часть пары: «Анимационная машина» прикреплена правым доком.
pub(crate) fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &MACHINE_SPEC,
        ui,
        session.machine_window_open,
        session.machine_window_docked,
        |ui| panel_body(ui, world, session),
    )
}

/// Плавающая часть пары: окно с крестиком и пином.
pub(crate) fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_MACHINE);
    let out = floating_window_ui(
        &MACHINE_SPEC,
        ui,
        session.machine_window_open,
        session.machine_window_docked,
        WIN_MACHINE,
        saved,
        |ui| panel_body(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_MACHINE, rect);
    }
    session.machine_window_open = out.open;
    if out.pin_dock_clicked {
        session.machine_window_docked = true;
    }
}

/// Тело окна — общее для дока и плавающего окна. Черновик берём/возвращаем
/// в сессию, чтобы не воевать с borrow'ом (как у «НЛА»).
pub fn panel_body(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let Some(rel) = session.machine_editing.clone() else {
        ui.label("Нет ассета: двойной клик по .geam в браузере.");
        return;
    };
    ensure_draft(session, &rel);
    let mut draft = session.machine_draft.take();
    body(ui, world, session, &mut draft, &rel);
    session.machine_draft = draft;
}

/// Черновик под rel ещё не грузился (или rel сменился) — читаем с диска.
/// Не из библиотеки мира: она может быть устаревшей или пустой; файл —
/// источник истины.
fn ensure_draft(session: &mut EditorSession, rel: &str) {
    if session.machine_draft_rel.as_deref() == Some(rel) {
        return;
    }
    session.machine_graph_selected = None;
    session.machine_graph_selected_state = None;
    session.machine_graph_positions.clear();
    let loaded = std::fs::read_to_string(format!("{}/{}", crate::content_browser::ROOT, rel))
        .ok()
        .and_then(|t| crate::anim_machine::MachineAsset::from_geam_str(&t).ok());
    match &loaded {
        Some(a) => session.machine_saved_text = a.to_geam_string().ok(),
        None => session.machine_saved_text = None,
    }
    session.machine_draft = loaded;
    session.machine_draft_rel = Some(rel.to_string());
}

/// Сейв: каноническая запись .geam → диск → перезагрузка в мир под тем же
/// uid (аниматоры подхватывают новые кривые) → сброс кэшей браузера.
fn save(world: &mut World, session: &mut EditorSession, rel: &str, text: &str) {
    let path = format!("{}/{}", crate::content_browser::ROOT, rel);
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("машина «{rel}»: запись не удалась: {e}");
        return;
    }
    session.machine_saved_text = Some(text.to_string());
    if let Err(e) = world.load_machine_asset(rel) {
        log::warn!("машина «{rel}»: мир не перечитал ассет: {e}");
    }
    session.browser.invalidate_asset(rel);
    log::info!("анимационная машина «{rel}» сохранена");
}

fn body(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    draft: &mut Option<crate::anim_machine::MachineAsset>,
    rel: &str,
) {
    ui.horizontal_wrapped(|ui| {
        crate::content_browser::reveal_graph_button(ui, Some(rel));
        ui.label(rel);
    });
    ui.add_space(4.0);
    let Some(asset) = draft.as_mut() else {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Файл не читается как .geam (отсутствует или битый).",
        );
        if ui.button("↻ Повторить").clicked() {
            session.machine_draft_rel = None;
        }
        return;
    };

    // Фаза чтения: снимки по &world до мутабельных вызовов (паттерн
    // anim_editor). Скин с именем скелета машины — источник пикера клипов
    // (и спейсов, Этап D) и валидации «источник не найден».
    let skin = machine_skin(world, &asset.skeleton);
    let clip_options: Vec<(String, String)> = skin.map(clip_options_of).unwrap_or_default();
    let warnings = collect_warnings(asset, skin);
    let preview = preview_target(world, session, &asset.skeleton);
    // Имена записей — варианты поля next (без самой записи).
    let entry_names: Vec<String> = asset.entries.iter().map(|e| e.name.clone()).collect();
    // Имена параметров — варианты условий переходов (Этап D).
    let param_names: Vec<String> = asset.params.iter().map(|p| p.name.clone()).collect();
    if session
        .machine_graph_selected_state
        .is_some_and(|i| i >= asset.entries.len())
    {
        session.machine_graph_selected_state = None;
    }
    if session
        .machine_graph_selected
        .is_some_and(|i| i >= asset.transitions.len())
    {
        session.machine_graph_selected = None;
    }

    if !warnings.is_empty() {
        for w in &warnings {
            ui.colored_label(crate::theme::STATUS_WARN, w);
        }
        ui.add_space(2.0);
    }
    match &preview {
        Some((_, obj_name)) => {
            ui.colored_label(egui::Color32::GRAY, format!("Превью: «{obj_name}»"));
        }
        None => {
            ui.colored_label(
                crate::theme::STATUS_WARN,
                format!(
                    "Превью: выделите в сцене объект со скелетом «{}»",
                    asset.skeleton
                ),
            );
        }
    }

    toolbar(ui, asset, skin, session);
    ui.separator();
    if session.machine_graph_mode {
        machine_graph_canvas(ui, world, session, asset, rel, preview.as_ref());
        params_section(ui, asset);
        transitions_section(
            ui,
            asset,
            &entry_names,
            &param_names,
            session.machine_graph_selected,
        );
    } else {
        // Записи — короткий список без вложенного ScrollArea: панель растёт
        // по контенту, обе раскладки проверяются headless-стражами.
        let mut removed: Option<usize> = None;
        let mut play_req: Option<(u64, String)> = None;
        for i in 0..asset.entries.len() {
            let siblings: Vec<String> = entry_names
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, n)| n.clone())
                .collect();
            entry_card(
                ui,
                i,
                &mut asset.entries[i],
                &mut removed,
                &clip_options,
                preview.as_ref(),
                &mut play_req,
                &siblings,
            );
        }
        if let Some(i) = removed {
            asset.entries.remove(i);
        }
        if let Some((id, entry_name)) = play_req {
            world.preview_machine_entry(id, asset, &entry_name);
        }
        params_section(ui, asset);
        transitions_section(ui, asset, &entry_names, &param_names, None);
    }
    ui.separator();
    let Some(draft_text) = asset.to_geam_string().ok() else {
        ui.colored_label(egui::Color32::RED, "Сериализация .geam не удалась");
        return;
    };
    let dirty = session.machine_saved_text.as_deref() != Some(draft_text.as_str());
    ui.horizontal(|ui| {
        if ui
            .add_enabled(dirty, egui::Button::new("Сохранить"))
            .on_hover_text("Записать .geam и перечитать ассет в мир")
            .clicked()
        {
            save(world, session, rel, &draft_text);
        }
        if dirty {
            ui.colored_label(egui::Color32::YELLOW, "● не сохранено");
        }
    });
}

/// Тулбар: имя скелета (подсказка/фильтр, как в .genla), слой машины
/// (Этап D: 0 = база, 1+ = верх тела/оверлеи) + добавление записи.
fn toolbar(
    ui: &mut egui::Ui,
    asset: &mut crate::anim_machine::MachineAsset,
    skin: Option<&graphon_render::mesh::SkinAsset>,
    session: &mut EditorSession,
) {
    ui.horizontal(|ui| {
        ui.label("Скелет:");
        ui.add_sized(
            [140.0, 18.0],
            egui::TextEdit::singleline(&mut asset.skeleton).hint_text("имя скелета"),
        );
        ui.label("Слой:")
            .on_hover_text("Слой аниматора машины: 0 — база, 1+ — верх тела/оверлеи (кап 4 слоёв)");
        ui.add(
            egui::DragValue::new(&mut asset.layer)
                .speed(0.1)
                .range(0..=3),
        );
        if ui
            .selectable_label(session.machine_graph_mode, "Граф")
            .on_hover_text("Визуальные состояния и переходы; клик по ребру открывает его условия")
            .clicked()
        {
            session.machine_graph_mode = !session.machine_graph_mode;
            session.machine_graph_selected = None;
        }
        if ui
            .button("+ Запись")
            .on_hover_text("Добавить анимацию с кривыми смешивания")
            .clicked()
        {
            asset.entries.push(crate::anim_machine::MachineEntry {
                name: format!("anim_{}", asset.entries.len() + 1),
                clip: String::new(),
                looped: true,
                fade_in: 0.25,
                // Явные линейные кривые: видно на канвасе, что
                // редактируется. Ключи — прогресс перехода 0→1 (как
                // ease): для ВЫХОДА тоже rising — вес = 1 − curve(p).
                fade_in_curve: vec![(0.0, 0.0), (1.0, 1.0)],
                fade_out: 0.3,
                fade_out_curve: vec![(0.0, 0.0), (1.0, 1.0)],
                next: None,
                root_motion: true,
                submachine: None,
                markers: Vec::new(),
            });
        }
    });
    ui.horizontal(|ui| {
        ui.label("Режим:");
        egui::ComboBox::from_id_salt("machine_layer_mode")
            .selected_text(match asset.mode {
                crate::anim_machine::MachineLayerMode::Overwrite => "Перезапись",
                crate::anim_machine::MachineLayerMode::Additive => "Аддитив",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut asset.mode,
                    crate::anim_machine::MachineLayerMode::Overwrite,
                    "Перезапись",
                );
                ui.selectable_value(
                    &mut asset.mode,
                    crate::anim_machine::MachineLayerMode::Additive,
                    "Аддитив",
                );
            });
        ui.label("Маска:")
            .on_hover_text("Кость и всё её поддерево; весь скелет — без маски");
        let mut bone = asset.start_bone.clone().unwrap_or_default();
        egui::ComboBox::from_id_salt("machine_bone_mask")
            .selected_text(if bone.is_empty() {
                "Весь скелет"
            } else {
                &bone
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut bone, String::new(), "Весь скелет");
                if let Some(skin) = skin {
                    for name in &skin.skeleton.names {
                        ui.selectable_value(&mut bone, name.clone(), name);
                    }
                }
            });
        asset.start_bone = if bone.trim().is_empty() {
            None
        } else {
            Some(bone)
        };
    });
}

/// Первый скин сцены, чьё имя скелета совпадает с именем машины (регистр
/// не важен) — источник пикера клипов и валидации. Пустое имя скелета —
/// None (пикер остаётся свободным текстом).
fn machine_skin<'a>(
    world: &'a World,
    skeleton: &str,
) -> Option<&'a graphon_render::mesh::SkinAsset> {
    let want = skeleton.trim();
    if want.is_empty() {
        return None;
    }
    world.skinned_instances().into_iter().find_map(|(_, mesh)| {
        let skin = world.meshes.skin_of(mesh)?;
        skin.skeleton
            .name
            .eq_ignore_ascii_case(want)
            .then_some(skin)
    })
}

/// Варианты источника записи для пикера: (значение, подпись). Клипы и
/// теги — подпись = значение; спейсы — с «⬡» (Этап D). Порядок скина.
fn clip_options_of(skin: &graphon_render::mesh::SkinAsset) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (i, c) in skin.clips.iter().enumerate() {
        if !c.name.is_empty() && !out.iter().any(|(v, _)| v == &c.name) {
            out.push((c.name.clone(), c.name.clone()));
        }
        for t in skin.clip_tags.get(i).into_iter().flatten() {
            if !t.is_empty() && !out.iter().any(|(v, _)| v == t) {
                out.push((t.clone(), t.clone()));
            }
        }
    }
    for s in skin.blend_spaces.iter() {
        if !s.name.is_empty() && !out.iter().any(|(v, _)| v == &s.name) {
            out.push((s.name.clone(), format!("⬡ {}", s.name)));
        }
    }
    out
}

/// Предупреждения по черновику (Этап A): пустые имена, дубли имён записей,
/// пустой/нерезолвящийся клип — против скина сцены (если найден).
fn collect_warnings(
    asset: &crate::anim_machine::MachineAsset,
    skin: Option<&graphon_render::mesh::SkinAsset>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (i, e) in asset.entries.iter().enumerate() {
        let label = if e.name.trim().is_empty() {
            format!("запись {}", i + 1)
        } else {
            format!("«{}»", e.name.trim())
        };
        if e.name.trim().is_empty() {
            out.push(format!("⚠ запись {}: пустое имя", i + 1));
        } else if seen.contains(&e.name.trim()) {
            out.push(format!("⚠ {label}: дубль имени записи"));
        } else {
            seen.push(e.name.trim());
        }
        if let Some(sub) = &e.submachine {
            if sub.asset.trim().is_empty() {
                out.push(format!("⚠ {label}: не задана вложенная машина"));
            }
            if !e.clip.trim().is_empty() {
                out.push(format!(
                    "⚠ {label}: клип и вложенная машина взаимоисключающи"
                ));
            }
        }
        let clip = e.clip.trim();
        if e.submachine.is_none() {
            if clip.is_empty() {
                out.push(format!("⚠ {label}: не задан клип"));
            } else if let Some(s) = skin {
                let source = crate::world::skin_source_resolved(s, clip);
                if source.is_none() {
                    out.push(format!(
                        "⚠ {label}: клип «{clip}» не найден в скине «{}»",
                        s.skeleton.name
                    ));
                }
                // Этап F4: оси спейса-записи драйвятся параметрами машины с
                // именем оси — ловим опечатки до Play.
                if let Some(crate::world::AnimSource::Space(si)) = source {
                    if let Some(sp) = s.blend_spaces.get(si) {
                        for axis in &sp.axes {
                            match asset
                            .params
                            .iter()
                            .find(|p| p.name.trim() == axis.name.trim())
                        {
                            None => out.push(format!(
                                "⚠ {label}: ось «{}» спейса «{}» не дождётся параметра с таким именем",
                                axis.name, sp.name
                            )),
                            Some(p) if matches!(p.value, crate::anim_machine::MachineParamValue::Bool(_)) => {
                                out.push(format!(
                                    "⚠ {label}: ось «{}» спейса «{}» — параметр «{}» bool, оси двигают только f32",
                                    axis.name,
                                    sp.name,
                                    p.name.trim()
                                ));
                            }
                            _ => {}
                        }
                        }
                    }
                }
            }
        }
        // Этап B: висячий/самоссылочный авто-переход по концу.
        if let Some(next) = &e.next {
            if next.trim() == e.name.trim() && !e.name.trim().is_empty() {
                out.push(format!("⚠ {label}: переход на саму себя игнорируется"));
            } else if asset.entry(next.trim()).is_none() {
                out.push(format!("⚠ {label}: переход «{next}» — записи нет"));
            }
        }
        // Этап E: маркеры — имена не пустые и без дублей; время не негативное
        // и не за длительностью клипа (если источник резолвится в клип).
        let mut seen_markers: Vec<&str> = Vec::new();
        for (mi, m) in e.markers.iter().enumerate() {
            let mlabel = format!("маркер {}", mi + 1);
            if m.name.trim().is_empty() {
                out.push(format!("⚠ {label}: {mlabel}: пустое имя"));
            } else if seen_markers.contains(&m.name.trim()) {
                out.push(format!(
                    "⚠ {label}: маркер «{}»: дубль имени",
                    m.name.trim()
                ));
            } else {
                seen_markers.push(m.name.trim());
            }
            if m.at < 0.0 {
                out.push(format!("⚠ {label}: {mlabel}: время < 0"));
            }
            if !clip.is_empty() {
                if let Some(s) = skin {
                    if let Some(crate::world::AnimSource::Clip(ci)) =
                        crate::world::skin_source_resolved(s, clip)
                    {
                        if let Some(c) = s.clips.get(ci) {
                            if m.at > c.duration + 1e-4 {
                                out.push(format!(
                                    "⚠ {label}: {mlabel} ({:.2} с) за длительностью клипа",
                                    m.at
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    // Этап D: слой машины — в пределах капа рендера.
    if asset.layer as usize >= graphon_render::anim::MAX_ANIM_LAYERS {
        out.push(format!(
            "⚠ слой {} недостижим (кап {} слоёв)",
            asset.layer,
            graphon_render::anim::MAX_ANIM_LAYERS
        ));
    }
    if let (Some(bone), Some(s)) = (&asset.start_bone, skin) {
        if !bone.trim().is_empty() && !s.skeleton.names.iter().any(|n| n == bone.trim()) {
            out.push(format!("⚠ кости маски «{}» нет в скелете", bone.trim()));
        }
    }
    // Этап D: параметры — имена не пустые и без дублей.
    let mut seen_params: Vec<&str> = Vec::new();
    for (i, p) in asset.params.iter().enumerate() {
        let label = format!("параметр {}", i + 1);
        if p.name.trim().is_empty() {
            out.push(format!("⚠ {label}: пустое имя"));
        } else if seen_params.contains(&p.name.trim()) {
            out.push(format!("⚠ параметр «{}»: дубль имени", p.name.trim()));
        } else {
            seen_params.push(p.name.trim());
        }
    }
    // Этап C/D: оверрайды кроссфейдов пар — обе стороны должны быть
    // записями; условия — параметры должны существовать и типы совпадать.
    for (i, t) in asset.transitions.iter().enumerate() {
        let label = format!("переход {}", i + 1);
        for (side, name) in [("от", &t.from), ("до", &t.to)] {
            if name.trim().is_empty() {
                out.push(format!("⚠ {label}: пустое «{side}»"));
            } else if asset.entry(name.trim()).is_none() && !(side == "от" && name.trim() == "*")
            {
                out.push(format!("⚠ {label}: «{side}» — записи «{name}» нет"));
            }
        }
        if t.from.trim() != "*" && !t.from.trim().is_empty() && t.from.trim() == t.to.trim() {
            out.push(format!("⚠ {label}: «от» и «до» совпадают"));
        }
        if t.has_exit_time && !(0.0..=1.0).contains(&t.exit_time) {
            out.push(format!("⚠ {label}: exit-time вне 0..1"));
        }
        for c in &t.conditions {
            let Some(declared) = asset.params.iter().find(|p| p.name == c.param) else {
                if !c.param.is_empty() {
                    out.push(format!("⚠ {label}: параметра «{}» нет", c.param));
                }
                continue;
            };
            let order_on_bool = matches!(
                declared.value,
                crate::anim_machine::MachineParamValue::Bool(_)
            ) && !matches!(
                c.op,
                crate::anim_machine::MachineCondOp::Eq | crate::anim_machine::MachineCondOp::NotEq
            );
            if order_on_bool {
                out.push(format!(
                    "⚠ {label}: bool-параметр «{}» допускает только = / ≠",
                    c.param
                ));
            }
            let mismatch = matches!(
                (declared.value, c.value),
                (
                    crate::anim_machine::MachineParamValue::F32(_),
                    crate::anim_machine::MachineParamValue::Bool(_)
                ) | (
                    crate::anim_machine::MachineParamValue::Bool(_),
                    crate::anim_machine::MachineParamValue::F32(_)
                )
            );
            if mismatch {
                out.push(format!(
                    "⚠ {label}: тип значения не совпадает с «{}»",
                    c.param
                ));
            }
        }
    }
    out
}

/// Цель превью (Этап A): выделенный объект, у чьего скина имя скелета
/// совпадает с машиной. (id сущности, имя объекта).
fn preview_target(world: &World, session: &EditorSession, skeleton: &str) -> Option<(u64, String)> {
    let want = skeleton.trim();
    if want.is_empty() {
        return None;
    }
    let idx = session.selected.filter(|i| *i < world.instances.len())?;
    let inst = &world.instances[idx];
    let skin = world.meshes.skin_of(inst.instance.mesh)?;
    if !skin.skeleton.name.eq_ignore_ascii_case(want) {
        return None;
    }
    Some((inst.id, inst.name.clone()))
}

/// Секция оверрайдов кроссфейдов пар A→B (Этап C) + рёбра графа состояний
/// (Этап D, условия): «от» гаснет по этой кривой/длительности ПРИ ВХОДЕ в
/// «до» (наследуются незаданные поля fade_out записи «от»). Пустой список
/// кривой = наследовать кривую записи. Условия непустые — переход
/// срабатывает немедленно, когда все true.
fn transitions_section(
    ui: &mut egui::Ui,
    asset: &mut crate::anim_machine::MachineAsset,
    entry_names: &[String],
    param_names: &[String],
    selected: Option<usize>,
) {
    let header_id = ui.id().with("machine_transitions");
    let mut removed: Option<usize> = None;
    let title = selected.map_or_else(
        || "Переходы (пара → кривая)".to_string(),
        |i| format!("Переход {} — настройки", i + 1),
    );
    egui::CollapsingHeader::new(title)
        .id_salt(header_id)
        .default_open(selected.is_some())
        .show(ui, |ui| {
            for (ti, t) in asset.transitions.iter_mut().enumerate() {
                if selected.is_some_and(|selected| selected != ti) {
                    continue;
                }
                let row_id = ui.id().with(("machine_transition", ti));
                let mut removed_cond: Option<usize> = None;
                ui.horizontal(|ui| {
                    ui.label("От:");
                    transition_combo(ui, row_id.with("from"), &mut t.from, entry_names, true);
                    ui.label("→");
                    transition_combo(ui, row_id.with("to"), &mut t.to, entry_names, false);
                    ui.label("с:").on_hover_text("Длительность выхода; без галочки — fade_out записи «от»");
                    let mut has_fade = t.fade.is_some();
                    if ui.checkbox(&mut has_fade, "").changed() {
                        t.fade = if has_fade { Some(0.3) } else { None };
                    }
                    if let Some(fade) = &mut t.fade {
                        ui.add(egui::DragValue::new(fade).speed(0.01).range(0.0..=10.0));
                    }
                    if ui.button("🗑").on_hover_text("Удалить переход").clicked() {
                        removed = Some(ti);
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut t.has_exit_time, "Exit time")
                        .on_hover_text("Переход только после заданной фазы текущего источника");
                    if t.has_exit_time {
                        ui.add(
                            egui::DragValue::new(&mut t.exit_time)
                                .speed(0.01)
                                .range(0.0..=1.0)
                                .suffix(" фазы"),
                        );
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Кривая:");
                    fade_curve_canvas(ui, &format!("machine_transition_curve_{ti}"), &mut t.curve);
                });
                // Этап D: условия ребра (AND) — непустые превращают строку
                // в переход графа состояний.
                for (ci, c) in t.conditions.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label("⚡").on_hover_text("Условие: все true — переход срабатывает");
                        egui::ComboBox::from_id_salt(row_id.with(("cond_param", ci)))
                            .selected_text(if c.param.is_empty() {
                                "параметр".to_string()
                            } else {
                                c.param.clone()
                            })
                            .width(90.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut c.param, String::new(), "—");
                                for p in param_names {
                                    ui.selectable_value(&mut c.param, p.clone(), p);
                                }
                            });
                        // Тип выбранного параметра: операторы и редактор
                        // значения зависят от него; несовпадение типа
                        // значения — к дефолту параметра (frame-coercion).
                        let declared = asset
                            .params
                            .iter()
                            .find(|p| p.name == c.param)
                            .map(|p| p.value);
                        let is_bool = matches!(
                            declared,
                            Some(crate::anim_machine::MachineParamValue::Bool(_))
                        );
                        if let Some(d) = declared {
                            let mismatch = matches!(
                                (d, &c.value),
                                (crate::anim_machine::MachineParamValue::F32(_), crate::anim_machine::MachineParamValue::Bool(_))
                                    | (crate::anim_machine::MachineParamValue::Bool(_), crate::anim_machine::MachineParamValue::F32(_))
                            );
                            if mismatch {
                                c.value = d;
                            }
                        }
                        egui::ComboBox::from_id_salt(row_id.with(("cond_op", ci)))
                            .selected_text(cond_op_label(c.op))
                            .width(46.0)
                            .show_ui(ui, |ui| {
                                let ops: &[(&str, crate::anim_machine::MachineCondOp)] = if is_bool
                                {
                                    &[
                                        ("=", crate::anim_machine::MachineCondOp::Eq),
                                        ("≠", crate::anim_machine::MachineCondOp::NotEq),
                                    ]
                                } else {
                                    &[
                                        (">", crate::anim_machine::MachineCondOp::Greater),
                                        ("<", crate::anim_machine::MachineCondOp::Less),
                                        ("≥", crate::anim_machine::MachineCondOp::GreaterEq),
                                        ("≤", crate::anim_machine::MachineCondOp::LessEq),
                                        ("=", crate::anim_machine::MachineCondOp::Eq),
                                        ("≠", crate::anim_machine::MachineCondOp::NotEq),
                                    ]
                                };
                                for (label, op) in ops {
                                    if ui.selectable_label(c.op == *op, *label).clicked() {
                                        c.op = *op;
                                    }
                                }
                            });
                        match &mut c.value {
                            crate::anim_machine::MachineParamValue::F32(v) => {
                                ui.add(egui::DragValue::new(v).speed(0.01));
                            }
                            crate::anim_machine::MachineParamValue::Bool(b) => {
                                ui.checkbox(b, "");
                            }
                        }
                        if ui.button("✕").on_hover_text("Убрать условие").clicked() {
                            removed_cond = Some(ci);
                        }
                    });
                }
                if let Some(ci) = removed_cond {
                    t.conditions.remove(ci);
                }
                if ui
                    .button("+ Условие")
                    .on_hover_text("Условие ребра: параметр op значение (все условия — AND)")
                    .clicked()
                {
                    let first = param_names.first().cloned().unwrap_or_default();
                    let is_bool = asset
                        .params
                        .iter()
                        .find(|p| p.name == first)
                        .is_some_and(|p| {
                            matches!(
                                p.value,
                                crate::anim_machine::MachineParamValue::Bool(_)
                            )
                        });
                    t.conditions.push(crate::anim_machine::MachineCondition {
                        param: first,
                        op: crate::anim_machine::MachineCondOp::Greater,
                        value: if is_bool {
                            crate::anim_machine::MachineParamValue::Bool(false)
                        } else {
                            crate::anim_machine::MachineParamValue::F32(0.5)
                        },
                    });
                }
            }
            if ui
                .button("+ Переход")
                .on_hover_text("Оверрайд кроссфейда для конкретной пары записей; условия превращают в переход графа состояний")
                .clicked()
            {
                let first = entry_names.first().cloned().unwrap_or_default();
                let second = entry_names.get(1).cloned().unwrap_or_default();
                asset.transitions.push(crate::anim_machine::MachineTransition {
                    from: first.clone(),
                    to: if second.is_empty() { first } else { second },
                    fade: None,
                    curve: Vec::new(),
                    conditions: Vec::new(),
                    has_exit_time: false,
                    exit_time: 1.0,
                });
            }
        });
    if let Some(i) = removed {
        asset.transitions.remove(i);
    }
}

/// Подпись оператора условия перехода (Этап D).
fn cond_op_label(op: crate::anim_machine::MachineCondOp) -> &'static str {
    match op {
        crate::anim_machine::MachineCondOp::Less => "<",
        crate::anim_machine::MachineCondOp::LessEq => "≤",
        crate::anim_machine::MachineCondOp::Eq => "=",
        crate::anim_machine::MachineCondOp::NotEq => "≠",
        crate::anim_machine::MachineCondOp::GreaterEq => "≥",
        crate::anim_machine::MachineCondOp::Greater => ">",
    }
}

/// Секция параметров графа состояний (Этап D): объявление с дефолтами
/// (Unity-style). Рантайм-значения живут в MachinePlayback — ноды
/// «Машина: параметр» их пишут, условия переходов читают.
fn params_section(ui: &mut egui::Ui, asset: &mut crate::anim_machine::MachineAsset) {
    let header_id = ui.id().with("machine_params");
    let mut removed: Option<usize> = None;
    egui::CollapsingHeader::new("Параметры")
        .id_salt(header_id)
        .default_open(false)
        .show(ui, |ui| {
            for (pi, p) in asset.params.iter_mut().enumerate() {
                let row_id = ui.id().with(("machine_param", pi));
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [110.0, 18.0],
                        egui::TextEdit::singleline(&mut p.name).hint_text("имя параметра"),
                    );
                    let is_bool =
                        matches!(p.value, crate::anim_machine::MachineParamValue::Bool(_));
                    egui::ComboBox::from_id_salt(row_id.with("type"))
                        .selected_text(if is_bool { "bool" } else { "f32" })
                        .width(52.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(!is_bool, "f32").clicked() {
                                p.value = crate::anim_machine::MachineParamValue::F32(0.0);
                            }
                            if ui.selectable_label(is_bool, "bool").clicked() {
                                p.value = crate::anim_machine::MachineParamValue::Bool(false);
                            }
                        });
                    match &mut p.value {
                        crate::anim_machine::MachineParamValue::F32(v) => {
                            ui.add(egui::DragValue::new(v).speed(0.01));
                        }
                        crate::anim_machine::MachineParamValue::Bool(b) => {
                            ui.checkbox(b, "true");
                        }
                    }
                    if ui.button("🗑").on_hover_text("Удалить параметр").clicked()
                    {
                        removed = Some(pi);
                    }
                });
            }
            if ui
                .button("+ Параметр")
                .on_hover_text("Параметр графа состояний: имя, тип, дефолт")
                .clicked()
            {
                asset.params.push(crate::anim_machine::MachineParam {
                    name: format!("param_{}", asset.params.len() + 1),
                    value: crate::anim_machine::MachineParamValue::F32(0.0),
                });
            }
        });
    if let Some(i) = removed {
        asset.params.remove(i);
    }
}

/// Комбо имени записи для строки перехода (пустая строка — «—», валидация
/// поймает).
fn transition_combo(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut String,
    entry_names: &[String],
    allow_any: bool,
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(if value.is_empty() {
            "—".to_string()
        } else {
            value.clone()
        })
        .width(90.0)
        .show_ui(ui, |ui| {
            // selectable_value правит напрямую — changed() у ComboBox в
            // egui 0.36 при выборе не падает (ловушка).
            ui.selectable_value(value, String::new(), "—");
            if allow_any {
                ui.selectable_value(value, "*".to_string(), "Any State");
            }
            for n in entry_names {
                ui.selectable_value(value, n.clone(), n);
            }
        });
}

/// Карточка одной записи: имя, клип (пикер по скину сцены, если скелет
/// найден), луп, длительности + канвасы кривых входа/выхода. `removed` —
/// запрос на удаление, `play_req` — запрос на превью (оба применяются
/// после цикла в `body`, где доступен `&mut World`).
fn entry_card(
    ui: &mut egui::Ui,
    i: usize,
    entry: &mut crate::anim_machine::MachineEntry,
    removed: &mut Option<usize>,
    clip_options: &[(String, String)],
    preview: Option<&(u64, String)>,
    play_req: &mut Option<(u64, String)>,
    siblings: &[String],
) {
    let id = ui.id().with(("machine_entry", i));
    egui::CollapsingHeader::new(format!("{}  ·  {}", entry.name, entry.clip))
        .id_salt(id)
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Имя:");
                ui.add_sized(
                    [110.0, 18.0],
                    egui::TextEdit::singleline(&mut entry.name).hint_text("запись"),
                );
                ui.label("Клип:");
                if !clip_options.is_empty() {
                    // Пикер по скину сцены: (значение, подпись) — спейсы с
                    // «⬡». selectable_value правит запись напрямую —
                    // response.changed() у ComboBox в egui 0.36 при выборе
                    // не падает (ловушка), на мутацию не опираемся.
                    egui::ComboBox::from_id_salt(("machine_clip", i))
                        .selected_text(if entry.clip.trim().is_empty() {
                            "имя/тег/спейс".to_string()
                        } else {
                            entry.clip.clone()
                        })
                        .width(110.0)
                        .show_ui(ui, |ui| {
                            for (value, label) in clip_options {
                                ui.selectable_value(&mut entry.clip, value.clone(), label);
                            }
                        });
                } else {
                    ui.add_sized(
                        [110.0, 18.0],
                        egui::TextEdit::singleline(&mut entry.clip).hint_text("имя/тег/спейс"),
                    );
                }
                ui.checkbox(&mut entry.looped, "Луп");
                let play_btn = ui.add_enabled(preview.is_some(), egui::Button::new("▶"));
                let play_btn = match &preview {
                    Some((_, obj_name)) => play_btn
                        .on_hover_text(format!("Играть запись на «{obj_name}» (без Play-режима)")),
                    None => play_btn,
                };
                if play_btn.clicked() {
                    if let Some((target, _)) = preview {
                        *play_req = Some((*target, entry.name.clone()));
                    }
                }
                if ui.button("🗑").on_hover_text("Удалить запись").clicked() {
                    *removed = Some(i);
                }
            });
            // Кривые: ключи хранятся парами (t, v) — для канваса конвертим
            // в CurveKey и обратно (Canvas правит Vec<CurveKey>).
            ui.horizontal(|ui| {
                ui.label("Вход, с:");
                ui.add(
                    egui::DragValue::new(&mut entry.fade_in)
                        .speed(0.01)
                        .range(0.0..=10.0),
                );
                fade_curve_canvas(ui, &format!("fade_in_{i}"), &mut entry.fade_in_curve);
            });
            ui.horizontal(|ui| {
                ui.label("Выход, с:");
                ui.add(
                    egui::DragValue::new(&mut entry.fade_out)
                        .speed(0.01)
                        .range(0.0..=10.0),
                );
                fade_curve_canvas(ui, &format!("fade_out_{i}"), &mut entry.fade_out_curve);
            });
            // Этап B: авто-переход по концу (аналог next у секций-монтажей).
            ui.horizontal(|ui| {
                ui.label("Далее:")
                    .on_hover_text("Не-луп доиграл — стек уходит на эту запись");
                let mut next_val = entry.next.clone().unwrap_or_default();
                egui::ComboBox::from_id_salt(("machine_next", i))
                    .selected_text(if next_val.is_empty() {
                        "—".to_string()
                    } else {
                        next_val.clone()
                    })
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        // selectable_value правит напрямую — changed() у
                        // ComboBox в egui 0.36 при выборе не падает.
                        ui.selectable_value(&mut next_val, String::new(), "—");
                        for n in siblings {
                            ui.selectable_value(&mut next_val, n.clone(), n);
                        }
                    });
                entry.next = if next_val.is_empty() {
                    None
                } else {
                    Some(next_val)
                };
                // Этап D: root motion записи — false глушит перенос корня,
                // даже если клип несёт root-трансляцию (наследие — гейт
                // клипа).
                ui.checkbox(&mut entry.root_motion, "Root motion")
                    .on_hover_text("Снимите, чтобы запись не переносила корень (удар «на месте»)");
            });
            // Этап H: запись-контейнер запускает дочернюю .geam на слое
            // корня. Пустая стартовая запись = первая запись дочернего ассета.
            ui.horizontal(|ui| {
                let mut nested = entry.submachine.is_some();
                if ui.checkbox(&mut nested, "Вложенная машина").changed() {
                    entry.submachine = nested.then(crate::anim_machine::MachineSubmachine::default);
                    if nested {
                        entry.clip.clear();
                    }
                }
                if let Some(sub) = &mut entry.submachine {
                    ui.add_sized(
                        [130.0, 18.0],
                        egui::TextEdit::singleline(&mut sub.asset).hint_text("путь .geam"),
                    );
                    ui.add_sized(
                        [100.0, 18.0],
                        egui::TextEdit::singleline(&mut sub.entry).hint_text("стартовая запись"),
                    );
                }
            });
            // Этап E: маркеры записи — именованные точки времени (footstep,
            // хитбокс): событие «Машина: маркер» в behavior-графе. У
            // спейс-записей игнорируются (таймлайна записи нет).
            ui.horizontal(|ui| {
                ui.label("Маркеры:")
                    .on_hover_text("События по времени записи — нода «Машина: маркер»");
                if ui.button("+").on_hover_text("Добавить маркер").clicked() {
                    entry.markers.push(crate::anim_machine::MachineMarker {
                        name: String::new(),
                        at: 0.5,
                    });
                }
            });
            let mut removed_marker = None;
            for (mi, m) in entry.markers.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut m.at).speed(0.01).suffix(" с"));
                    ui.add_sized(
                        [110.0, 18.0],
                        egui::TextEdit::singleline(&mut m.name).hint_text("имя маркера"),
                    );
                    if ui.button("🗑").on_hover_text("Удалить маркер").clicked() {
                        removed_marker = Some(mi);
                    }
                });
            }
            if let Some(mi) = removed_marker {
                entry.markers.remove(mi);
            }
            ui.add_space(6.0);
        });
}

/// Этап I: лёгкий canvas состояний. Позиции и выбор живут только в сессии;
/// `.geam` остаётся компактным и не платит форматом за редакторскую раскладку.
fn machine_graph_canvas(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    asset: &mut crate::anim_machine::MachineAsset,
    rel: &str,
    preview: Option<&(u64, String)>,
) {
    let live = world.machine_uid_of(rel).and_then(|uid| {
        world
            .animators
            .iter()
            .find(|a| a.machine.as_ref().is_some_and(|pb| pb.asset == uid))
            .and_then(|a| a.machine.as_ref())
            .map(|pb| (pb.current.clone(), pb.last_transition))
    });
    ui.horizontal(|ui| {
        ui.colored_label(
            egui::Color32::GRAY,
            live.as_ref()
                .and_then(|(current, _)| current.as_deref())
                .map(|s| format!("Активно: {s}"))
                .unwrap_or_else(|| "Live: назначьте сохранённую машину и запустите Play".into()),
        );
        if ui.button("Сбросить раскладку").clicked() {
            session.machine_graph_positions.clear();
        }
        if ui
            .add_enabled(
                session.machine_graph_selected_state.is_some(),
                egui::Button::new("+ Переход"),
            )
            .on_hover_text("От выбранного состояния к следующему; условия добавляются ниже")
            .clicked()
        {
            if let Some(from) = session.machine_graph_selected_state {
                let from_name = asset
                    .entries
                    .get(from)
                    .map(|e| e.name.clone())
                    .unwrap_or_default();
                let to = asset
                    .entries
                    .iter()
                    .enumerate()
                    .find(|(i, _)| *i != from)
                    .map(|(_, e)| e.name.clone())
                    .unwrap_or_default();
                asset
                    .transitions
                    .push(crate::anim_machine::MachineTransition {
                        from: from_name,
                        to,
                        ..Default::default()
                    });
                session.machine_graph_selected = Some(asset.transitions.len() - 1);
            }
        }
    });
    let canvas_width = ui.available_width().max(320.0);
    let default_pos =
        |i: usize| egui::pos2(82.0 + (i % 2) as f32 * 174.0, 126.0 + (i / 2) as f32 * 76.0);
    let content_height = asset
        .entries
        .iter()
        .enumerate()
        .fold(300.0_f32, |bottom, (i, entry)| {
            let key = if entry.name.trim().is_empty() {
                format!("#{i}")
            } else {
                entry.name.clone()
            };
            let center = session
                .machine_graph_positions
                .get(&key)
                .copied()
                .unwrap_or_else(|| default_pos(i));
            bottom.max(center.y + 72.0)
        });
    egui::ScrollArea::both()
        .id_salt("machine_graph_scroll")
        .max_height(300.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let size = egui::vec2(canvas_width, content_height);
            let (canvas, response) = ui.allocate_exact_size(size, egui::Sense::click());
            let painter = ui.painter_at(canvas);
            painter.rect_filled(canvas, 4.0, ui.visuals().extreme_bg_color);
            painter.rect_stroke(
                canvas,
                4.0,
                egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                egui::StrokeKind::Inside,
            );
            let node_size = egui::vec2(132.0, 44.0);
            let key_of = |i: usize, e: &crate::anim_machine::MachineEntry| {
                if e.name.trim().is_empty() {
                    format!("#{i}")
                } else {
                    e.name.clone()
                }
            };
            let mut rects: Vec<egui::Rect> = Vec::with_capacity(asset.entries.len());
            for (i, entry) in asset.entries.iter().enumerate() {
                let key = key_of(i, entry);
                let center = session
                    .machine_graph_positions
                    .get(&key)
                    .copied()
                    .unwrap_or_else(|| default_pos(i));
                rects.push(egui::Rect::from_center_size(
                    canvas.min + center.to_vec2(),
                    node_size,
                ));
            }
            let any_rect = egui::Rect::from_center_size(
                canvas.min + egui::vec2(74.0, 44.0),
                egui::vec2(128.0, 34.0),
            );
            let entry_rect = |name: &str| {
                asset
                    .entries
                    .iter()
                    .position(|e| e.name == name)
                    .and_then(|i| rects.get(i).copied())
            };
            let mut hit_segments: Vec<(usize, egui::Pos2, egui::Pos2)> = Vec::new();
            for (ti, transition) in asset.transitions.iter().enumerate() {
                let from = if transition.from.trim() == "*" {
                    Some(any_rect)
                } else {
                    entry_rect(transition.from.trim())
                };
                let Some(to) = entry_rect(transition.to.trim()) else {
                    continue;
                };
                let Some(from) = from else {
                    continue;
                };
                let active = live.as_ref().and_then(|(_, t)| *t) == Some(ti);
                let selected = session.machine_graph_selected == Some(ti);
                let color = if active {
                    crate::theme::BG_DEBUG_EXEC
                } else if selected {
                    crate::theme::ACCENT
                } else {
                    ui.visuals().weak_text_color()
                };
                let mut a = from.center();
                let mut b = to.center();
                let delta = b - a;
                let normal = if delta.length_sq() > 1e-4 {
                    egui::vec2(-delta.y, delta.x).normalized()
                } else {
                    egui::vec2(0.0, -1.0)
                };
                // Параллельные правила одной пары остаются отдельными и кликабельными.
                let bend = ((ti % 5) as f32 - 2.0) * 12.0;
                let mid = (a + b.to_vec2()) * 0.5 + normal * bend;
                if from == to {
                    a += egui::vec2(0.0, -from.height() * 0.5);
                    b += egui::vec2(from.width() * 0.5, 0.0);
                } else {
                    a = rect_point_toward(from, mid);
                    b = rect_point_toward(to, mid);
                }
                painter.line_segment(
                    [a, mid],
                    egui::Stroke::new(if selected { 2.5 } else { 1.5 }, color),
                );
                painter.line_segment(
                    [mid, b],
                    egui::Stroke::new(if selected { 2.5 } else { 1.5 }, color),
                );
                let dir = (b - mid).normalized();
                let side = egui::vec2(-dir.y, dir.x);
                painter.line_segment(
                    [b, b - dir * 9.0 + side * 4.0],
                    egui::Stroke::new(1.5, color),
                );
                painter.line_segment(
                    [b, b - dir * 9.0 - side * 4.0],
                    egui::Stroke::new(1.5, color),
                );
                painter.text(
                    mid,
                    egui::Align2::CENTER_CENTER,
                    format!("{}", ti + 1),
                    egui::FontId::proportional(11.0),
                    color,
                );
                hit_segments.push((ti, a, mid));
                hit_segments.push((ti, mid, b));
            }
            if response.clicked() {
                if let Some(pointer) = response.interact_pointer_pos() {
                    let over_node =
                        rects.iter().any(|r| r.contains(pointer)) || any_rect.contains(pointer);
                    if !over_node {
                        session.machine_graph_selected = hit_segments
                            .iter()
                            .map(|(ti, a, b)| (*ti, distance_to_segment(pointer, *a, *b)))
                            .filter(|(_, d)| *d <= 7.0)
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .map(|(ti, _)| ti);
                    }
                }
            }

            painter.rect_filled(any_rect, 4.0, ui.visuals().widgets.inactive.bg_fill);
            painter.rect_stroke(
                any_rect,
                4.0,
                egui::Stroke::new(1.0, crate::theme::HIGHLIGHT),
                egui::StrokeKind::Inside,
            );
            painter.text(
                any_rect.center(),
                egui::Align2::CENTER_CENTER,
                "Any State",
                egui::FontId::proportional(12.0),
                crate::theme::HIGHLIGHT,
            );
            let mut play_req = None;
            for (i, entry) in asset.entries.iter_mut().enumerate() {
                let key = key_of(i, entry);
                let rect = rects[i];
                let node_response = ui.interact(
                    rect,
                    ui.id().with(("machine_graph_node", i)),
                    egui::Sense::click_and_drag(),
                );
                if node_response.dragged() {
                    let mut center = session
                        .machine_graph_positions
                        .get(&key)
                        .copied()
                        .unwrap_or_else(|| default_pos(i));
                    center += node_response.drag_delta();
                    center.x = center
                        .x
                        .clamp(node_size.x * 0.5, canvas.width() - node_size.x * 0.5);
                    center.y = center
                        .y
                        .clamp(node_size.y * 0.5, canvas.height() - node_size.y * 0.5);
                    session.machine_graph_positions.insert(key, center);
                }
                if node_response.clicked() {
                    session.machine_graph_selected_state = Some(i);
                    session.machine_graph_selected = None;
                }
                if node_response.double_clicked() {
                    if let Some((target, _)) = preview {
                        play_req = Some((*target, entry.name.clone()));
                    }
                }
                let active = live.as_ref().and_then(|(current, _)| current.as_deref())
                    == Some(entry.name.as_str());
                let selected = session.machine_graph_selected_state == Some(i);
                let stroke_color = if active {
                    crate::theme::BG_DEBUG_EXEC
                } else if selected {
                    crate::theme::ACCENT
                } else {
                    ui.visuals().widgets.noninteractive.bg_stroke.color
                };
                painter.rect_filled(
                    rect,
                    5.0,
                    if active {
                        crate::theme::BG_DEBUG_EXEC.gamma_multiply(0.22)
                    } else {
                        ui.visuals().widgets.inactive.bg_fill
                    },
                );
                painter.rect_stroke(
                    rect,
                    5.0,
                    egui::Stroke::new(if active || selected { 2.0 } else { 1.0 }, stroke_color),
                    egui::StrokeKind::Inside,
                );
                painter.text(
                    rect.center_top() + egui::vec2(0.0, 13.0),
                    egui::Align2::CENTER_CENTER,
                    if entry.name.is_empty() {
                        "Без имени"
                    } else {
                        &entry.name
                    },
                    egui::FontId::proportional(13.0),
                    ui.visuals().text_color(),
                );
                painter.text(
                    rect.center_bottom() - egui::vec2(0.0, 10.0),
                    egui::Align2::CENTER_CENTER,
                    if entry.submachine.is_some() {
                        "Вложенная машина"
                    } else {
                        &entry.clip
                    },
                    egui::FontId::proportional(10.0),
                    ui.visuals().weak_text_color(),
                );
                node_response
                    .on_hover_text("Перетаскивание — раскладка; двойной клик — превью записи");
            }
            if let Some((target, entry)) = play_req {
                world.preview_machine_entry(target, asset, &entry);
            }
        });
}

fn rect_point_toward(rect: egui::Rect, target: egui::Pos2) -> egui::Pos2 {
    let delta = target - rect.center();
    let half = rect.size() * 0.5;
    let x = if half.x > 0.0 {
        delta.x.abs() / half.x
    } else {
        0.0
    };
    let y = if half.y > 0.0 {
        delta.y.abs() / half.y
    } else {
        0.0
    };
    let scale = x.max(y);
    if scale <= 1e-6 {
        rect.center()
    } else {
        rect.center() + delta / scale
    }
}

fn distance_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len = ab.length_sq();
    if len <= 1e-6 {
        return p.distance(a);
    }
    let t = (((p - a).dot(ab)) / len).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Канвас кривой фейда через переиспользованный редактор ключей .gecv
/// (та же грамматика: перетаскивание ключей, двойной клик — добавить,
/// ПКМ — удалить). Пустой список ключей = Smoothstep — канвас не рисуем,
/// подпись говорит за себя.
fn fade_curve_canvas(ui: &mut egui::Ui, id: &str, keys: &mut Vec<(f32, f32)>) {
    if keys.is_empty() {
        ui.colored_label(egui::Color32::GRAY, "Smoothstep (дефолт)");
        return;
    }
    let mut canvas: Vec<CurveKey> = keys.iter().map(|&(t, v)| CurveKey(t, v)).collect();
    let mut dummy_b = Vec::new();
    if curve_editor(ui, id, false, &mut canvas, &mut dummy_b) {
        *keys = canvas.into_iter().map(|k| (k.0, k.1)).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::EditorSession;

    /// Опорные подписи тела окна (снизу сгиба: сохранение + поля записи +
    /// строка превью — оба варианта: с целью и с подсказкой).
    const NEEDLES: &[&str] = &[
        "Сохранить",
        "Вход, с",
        "Выход, с",
        "Клип:",
        "Луп",
        "Скелет:",
        "Превью:",
        "Далее:",
        "Маркеры:",
        "Переходы (пара → кривая)",
        "Параметры",
        "Слой:",
        "Режим:",
        "Маска:",
        "Вложенная машина",
        "Граф",
    ];

    fn session_with_draft(looped: bool) -> (EditorSession, World) {
        let mut session = crate::editor::test_session();
        let mut asset = crate::anim_machine::MachineAsset::new_empty();
        asset.skeleton = "мини".into();
        asset.entries.push(crate::anim_machine::MachineEntry {
            name: "idle".into(),
            clip: "idle".into(),
            looped,
            fade_in: 0.25,
            fade_in_curve: vec![(0.0, 0.0), (1.0, 1.0)],
            fade_out: 0.3,
            fade_out_curve: vec![(0.0, 0.0), (1.0, 1.0)],
            next: None,
            root_motion: true,
            submachine: None,
            markers: Vec::new(),
        });
        session.machine_editing = Some("anims/тест.geam".into());
        session.machine_draft = Some(asset);
        session.machine_draft_rel = Some("anims/тест.geam".into());
        session.machine_saved_text = None; // «● не сохранено» с первого кадра
        let world = World::from_scene_in(
            &crate::scene::SceneData::empty(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        (session, world)
    }

    fn texts_of(run: egui::FullOutput) -> Vec<String> {
        run.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Страж видимости (скилл egui-layout-guard): док-вариант. Опорные
    /// подписи — снизу сгиба: поля записи + строка сохранения.
    #[test]
    fn machine_editor_visible_headless_docked() {
        let (mut session, mut world) = session_with_draft(true);
        session.machine_window_open = true;
        session.machine_window_docked = true;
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
        let texts = texts_of(full);
        for needle in NEEDLES {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Валидация (Этап A): пустое имя, дубль имён, пустой и неизвестный
    /// клип — жёлтым блоком; пикер клипов — по скину сцены с именем
    /// скелета машины; превью — на выделенном объекте со скином.
    #[test]
    fn machine_editor_warnings_headless() {
        let (mut session, _) = session_with_draft(true);
        // Мир из demo(): нужен хотя бы один инстанс под скин.
        let mut world = World::from_scene_in(
            &crate::scene::SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        // Мир: скин «мини» с клипами idle/walk (у walk тег move).
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let clip = |name: &str| graphon_render::anim::Clip {
            name: name.into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            events: Vec::new(),
            channels: vec![graphon_render::anim::Channel {
                joint: 1,
                target: graphon_render::anim::ChannelTarget::Rotation,
                interp: graphon_render::anim::Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: graphon_render::anim::ChannelValues::Quat(vec![
                    glam::Quat::IDENTITY,
                    glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
                ]),
            }],
        };
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest,
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![clip("idle"), clip("walk")]),
            modifiers: Vec::new(),
            // Этап F4: спейс для валидации осей (ось «x» без параметра,
            // ось «b» — с bool-параметром).
            blend_spaces: vec![graphon_render::blend_space::BlendSpace {
                name: "loco".into(),
                axes: vec![
                    graphon_render::blend_space::BlendAxis {
                        name: "x".into(),
                        min: 0.0,
                        max: 1.0,
                    },
                    graphon_render::blend_space::BlendAxis {
                        name: "b".into(),
                        min: 0.0,
                        max: 1.0,
                    },
                ],
                samples: vec![graphon_render::blend_space::BlendSample {
                    clip: 0,
                    values: [0.0, 0.0],
                }],
                auto_speed: false,
                sync_group: None,
            }],
            sections: Vec::new(),
            clip_tags: vec![vec![], vec!["move".into()]],
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        session.selected = Some(0);

        let entry = |name: &str, clip_name: &str| crate::anim_machine::MachineEntry {
            name: name.into(),
            clip: clip_name.into(),
            looped: true,
            fade_in: 0.25,
            fade_in_curve: Vec::new(),
            fade_out: 0.3,
            fade_out_curve: Vec::new(),
            next: None,
            root_motion: true,
            submachine: None,
            markers: Vec::new(),
        };
        let mut asset = session.machine_draft.take().unwrap();
        asset.entries = vec![
            entry("", "idle"),     // пустое имя
            entry("idle", "idle"), // ок
            entry("idle", "walk"), // дубль имени
            entry("run", ""),      // пустой клип
            entry("fly", "ghost"), // клипа нет в скине
            entry("loco", "loco"), // спейс: ось «x» без параметра
        ];
        // Этап F4: параметр «b» bool — ось «b» спейса им не двигается.
        asset.params.push(crate::anim_machine::MachineParam {
            name: "b".into(),
            value: crate::anim_machine::MachineParamValue::Bool(false),
        });
        asset.entries[3].next = Some("ghost".into()); // висячий переход
                                                      // Этап E: маркеры — пустое имя, дубль имён, время за длительностью
                                                      // клипа idle (1 c).
        asset.entries[1].markers = vec![
            crate::anim_machine::MachineMarker {
                name: String::new(),
                at: 0.25,
            },
            crate::anim_machine::MachineMarker {
                name: "шаг".into(),
                at: 0.5,
            },
            crate::anim_machine::MachineMarker {
                name: "шаг".into(),
                at: 2.0,
            },
        ];
        // Этап C: висячий оверрайд пары; Этап D: условие на несуществующий
        // параметр.
        asset
            .transitions
            .push(crate::anim_machine::MachineTransition {
                from: "idle".into(),
                to: "ghost".into(),
                fade: Some(0.5),
                curve: Vec::new(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "ghost_param".into(),
                    op: crate::anim_machine::MachineCondOp::Greater,
                    value: crate::anim_machine::MachineParamValue::F32(0.5),
                }],
                has_exit_time: false,
                exit_time: 1.0,
            });
        session.machine_draft = Some(asset);

        session.machine_window_open = true;
        session.machine_window_docked = true;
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
        let texts = texts_of(full);
        for needle in [
            "пустое имя",
            "дубль имени записи",
            "не задан клип",
            "не найден в скине",
            "переход «ghost» — записи нет",
            "«до» — записи «ghost» нет",
            "параметра «ghost_param» нет",
            "маркер «шаг»: дубль имени",
            "за длительностью клипа",
            "не дождётся параметра",
            "оси двигают только f32",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "предупреждение «{needle}» не показано: {texts:?}"
            );
        }
        // Выделенный объект со скином «мини» — цель превью названа по имени.
        let obj_name = world.instances[0].name.clone();
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Превью:") && t.contains(&obj_name)),
            "превью не подхватило выделенный объект «{obj_name}»: {texts:?}"
        );
    }

    /// Плавающий вариант: первый прогон — sizing-пасс, проверяем второй
    /// (скилл egui-layout-guard, ловушка 3).
    #[test]
    fn machine_editor_visible_headless_floating() {
        let (mut session, mut world) = session_with_draft(false);
        session.machine_window_open = true;
        session.machine_window_docked = false;
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            texts_of(full)
        };
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        for needle in NEEDLES {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "контент «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    fn graph_session() -> (EditorSession, World) {
        let (mut session, _) = session_with_draft(true);
        {
            let asset = session.machine_draft.as_mut().unwrap();
            let mut walk = asset.entries[0].clone();
            walk.name = "walk".into();
            walk.clip = "walk".into();
            asset.entries.push(walk);
            asset.params.push(crate::anim_machine::MachineParam {
                name: "speed".into(),
                value: crate::anim_machine::MachineParamValue::F32(0.0),
            });
            asset
                .transitions
                .push(crate::anim_machine::MachineTransition {
                    from: "idle".into(),
                    to: "walk".into(),
                    conditions: vec![crate::anim_machine::MachineCondition {
                        param: "speed".into(),
                        op: crate::anim_machine::MachineCondOp::Greater,
                        value: crate::anim_machine::MachineParamValue::F32(0.5),
                    }],
                    has_exit_time: true,
                    exit_time: 0.75,
                    ..Default::default()
                });
        }
        session.machine_graph_mode = true;
        session.machine_graph_selected = Some(0);

        let mut world = World::from_scene_in(
            &crate::scene::SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        let asset = session.machine_draft.clone().unwrap();
        world.machines.insert(777, asset);
        world.machine_paths.insert(777, "anims/тест.geam".into());
        let mut playback = crate::world::MachinePlayback::new(777);
        playback.current = Some("idle".into());
        playback.last_transition = Some(0);
        let mesh = world.instances[0].instance.mesh;
        world.animators.push(crate::world::Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(Vec::new()),
            nla: None,
            machine: Some(playback),
            skeleton_asset: None,
        });
        (session, world)
    }

    /// Этап I: граф и выбранное ребро видимы в обеих раскладках; активные
    /// состояние и переход действительно окрашены, а не только подписаны.
    #[test]
    fn machine_graph_visible_and_live_headless_both_containers() {
        for docked in [true, false] {
            let (mut session, mut world) = graph_session();
            session.machine_window_open = true;
            session.machine_window_docked = docked;
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let mut output = None;
            for _ in 0..5 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            docked_ui(ui, &mut world, &mut session);
                        } else {
                            float_ui(ui, &mut world, &mut session);
                        }
                    });
                });
                full.textures_delta.clear();
                output = Some(full);
            }
            let full = output.unwrap();
            let active_stroke = full.shapes.iter().any(|c| match &c.shape {
                egui::epaint::Shape::LineSegment { stroke, .. } => {
                    stroke.color == crate::theme::BG_DEBUG_EXEC
                }
                egui::epaint::Shape::Rect(rect) => rect.stroke.color == crate::theme::BG_DEBUG_EXEC,
                _ => false,
            });
            assert!(active_stroke, "нет live-подсветки, docked={docked}");
            let texts = texts_of(full);
            for needle in [
                "Any State",
                "walk",
                "speed",
                "Exit time",
                "+ Условие",
                "Сохранить",
                "Активно: idle",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "контент «{needle}» пропал, docked={docked}: {texts:?}"
                );
            }
        }
    }

    /// Семь состояний доступны прокруткой в обеих раскладках; смена ассета
    /// сбрасывает старые индексы выбора и editor-only раскладку.
    #[test]
    fn machine_graph_scrolls_many_states_and_resets_between_assets() {
        for docked in [true, false] {
            let (mut session, mut world) = graph_session();
            for i in 2..7 {
                let mut entry = session.machine_draft.as_ref().unwrap().entries[0].clone();
                entry.name = format!("state_{}", i + 1);
                entry.clip = "walk".into();
                session.machine_draft.as_mut().unwrap().entries.push(entry);
            }
            session.machine_window_open = true;
            session.machine_window_docked = docked;
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let run = |session: &mut EditorSession,
                       world: &mut World,
                       events: Vec<egui::Event>|
             -> egui::FullOutput {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                };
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
                full
            };
            let mut full = run(&mut session, &mut world, Vec::new());
            for _ in 0..3 {
                full = run(&mut session, &mut world, Vec::new());
            }
            let text_bounds = |full: &egui::FullOutput, name: &str| {
                full.shapes.iter().find_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(text) if text.galley.job.text == name => Some((
                        egui::Rect::from_min_size(text.pos, text.galley.size()),
                        c.clip_rect,
                    )),
                    _ => None,
                })
            };
            let before = text_bounds(&full, "state_7").expect("state_7 есть в canvas");
            assert!(
                !before.0.intersects(before.1),
                "до wheel state_7 должен быть за clip, docked={docked}"
            );
            let idle = full.shapes.iter().find_map(|c| match &c.shape {
                egui::epaint::Shape::Text(text) if text.galley.job.text == "idle" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            });
            let pointer = idle.expect("первое состояние видимо до прокрутки");
            full = run(
                &mut session,
                &mut world,
                vec![egui::Event::PointerMoved(pointer)],
            );
            full = run(
                &mut session,
                &mut world,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -500.0),
                    modifiers: egui::Modifiers::default(),
                    phase: egui::TouchPhase::Move,
                }],
            );
            for _ in 0..8 {
                full = run(&mut session, &mut world, Vec::new());
            }
            let after = text_bounds(&full, "state_7").expect("state_7 остался в canvas");
            assert!(
                after.0.intersects(after.1) && after.0.top() < before.0.top(),
                "wheel не сделал state_7 видимым, docked={docked}: до={:?}, после={:?}",
                before,
                after
            );
        }

        let (mut session, _) = graph_session();
        session
            .machine_graph_positions
            .insert("idle".into(), egui::pos2(10.0, 10.0));
        ensure_draft(&mut session, "anims/другой.geam");
        assert_eq!(session.machine_graph_selected, None);
        assert_eq!(session.machine_graph_selected_state, None);
        assert!(session.machine_graph_positions.is_empty());
    }
}
