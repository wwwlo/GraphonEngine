//! Операции с ассетами: OS-drop, импорт, назначение текстур, фабрики (материалы/сцены/кривые/шейдеры), контекстное меню (этап R7: механический вынос без изменения логики).
use super::*;

/// Файлы, перетащенные из проводника ОС (DB2): копия в текущую папку
/// браузера. Виртуальные папки («Встроенные», «Избранное») — по типу
/// ассета, как кнопка «Импорт». Вызывается из EditorUi::build каждый кадр
/// (панель может быть закрыта — очередь копится с window_event).
pub fn drain_os_drops(world: &mut World, session: &mut EditorSession) {
    let paths = std::mem::take(&mut session.browser.os_drops);
    if paths.is_empty() {
        return;
    }
    // Дроп означает конец жеста: снять рамку-подсказку.
    session.browser.os_hover = false;
    let cwd = match session.browser.cwd.as_str() {
        "" | BUILTIN_REL | FAVORITES_REL => None,
        other => Some(other.to_string()),
    };
    let mut imported = 0usize;
    for p in &paths {
        if import_one(world, p, cwd.as_deref()) {
            imported += 1;
        }
    }
    session.browser.invalidate();
    if imported > 0 {
        // Реестр uid: у новых ассетов .meta завёл import_copy.
        world.rescan_assets();
        // Индекс ссылок устарел: сцены могли получить новые ассеты.
        session.refs_dirty = true;
    }
    log::info!("импорт из проводника: {imported}/{} файл(ов)", paths.len());
}

/// Рамка-подсказка, пока над окном висят файлы из проводника (DB2).
pub fn os_drop_overlay(ctx: &egui::Context, browser: &Browser) {
    let screen = ctx.viewport_rect();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("cb_os_drop")));
    painter.rect_stroke(screen, 0.0, Stroke::new(3.0, ACCENT), StrokeKind::Inside);
    let label = match browser.cwd.as_str() {
        "" => "Отпустите для импорта в assets/".to_string(),
        BUILTIN_REL | FAVORITES_REL => "Отпустите для импорта (по типу ассета)".to_string(),
        other => format!("Отпустите для импорта в {ROOT}/{other}"),
    };
    let _ = painter.text(
        screen.center(),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(18.0),
        ACCENT,
    );
}

/// Дроп груза: над вьюпортом — спавн в точке курсора (луч в землю);
/// над панелью — отмена перетаскивания. Меш спавнит объект, звук —
/// эмиттер (этап 11d). Дроп на строку дерева — перенос файла (DB1).
pub(crate) fn drop_payload(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    pos: Option<Pos2>,
) {
    let drag = egui::DragAndDrop::payload::<DragAsset>(ui.ctx());
    let (Some(drag), Some(pos)) = (drag, pos) else {
        // Гасить нечего/нечем: вызов только на кадре релиза (drag_stopped),
        // а плагин DragAndDrop egui сам сожрёт груз в on_end_pass этого кадра.
        return;
    };
    // Дроп на строку дерева — перенос файла (DB1): цель запомнила tree_ui
    // этого же кадра (дерево рисуется раньше сетки).
    if let Some(dest) = session.browser.drop_folder.take() {
        egui::DragAndDrop::clear_payload(ui.ctx());
        if drag.rel.is_empty() {
            log::info!("встроенные меши процедурные — переносить нечего");
        } else {
            move_asset(world, session, &drag.rel, &dest);
        }
        return;
    }
    // Текстура, отпущенная над холстом шейдер-графа: груз забирает
    // snarl_ui этого же кадра (панель рисуется НИЖЕ браузера в док-блоке
    // и плавающей секции) и ставит ноду ConstantTexture. Груз НЕ гасим:
    // он ещё нужен панели — входной безусловный clear_payload убивал его
    // ДО этой проверки, и нода не появлялась никогда (регрессия SG26-DnD).
    if drag.kind == AssetKind::Texture {
        if let Some(rect) = sg_canvas_surface(session) {
            if rect.contains(pos) {
                return;
            }
        }
    }
    // Кривая, отпущенная над панелью частиц: груз забирает пикер поля
    // кривой этого же кадра (панель рисуется ниже браузера); clear_payload
    // здесь нельзя — как у текстуры над холстом SG. Релиз мимо панели
    // пикер тоже гасит (промах = отмена).
    if drag.kind == AssetKind::Curve {
        if let Some(rect) = crate::particles_panel::panel_surface(session) {
            if rect.contains(pos) {
                return;
            }
        }
        log::info!(
            "кривая «{}» не назначена — бросьте её на поле кривой в панели «Частицы»",
            drag.label
        );
        egui::DragAndDrop::clear_payload(ui.ctx());
        return;
    }
    let over_viewport = session.browser.panel_top.is_none_or(|top| pos.y < top);
    if !over_viewport {
        // Мимо вьюпорта и мимо панелей-потребителей: груз доживёт до
        // on_end_pass — релиз в этом кадре плагин сожрёт сам.
        return;
    }
    // Ниже — пути-потребители (спавн/назначение): груз больше никому не
    // нужен, гасим сами (защита от вызова вне кадра релиза).
    egui::DragAndDrop::clear_payload(ui.ctx());
    // Мультивыделение: груз из тайла выделения несёт ВСЁ выделение.
    // Спавнится пачкой только то, что спавнится типом гружёного ключа
    // (меши — мешами, звуки — эмиттерами); назначаемые типы (графы,
    // материалы) — по одному гружённому ключу, как раньше.
    let keys = session.browser.spawn_drag_keys(&drag.key);
    let same_kind = |k: &str| k == drag.key.as_str() || kind_of_key(k) == Some(drag.kind);
    let ppp = ui.ctx().pixels_per_point();
    let (w, h) = session.browser.win_px;
    let screen = (pos.x * ppp, pos.y * ppp);
    let viewport = (w.max(1.0) as u32, h.max(1.0) as u32);
    match drag.kind {
        AssetKind::Sound => {
            for k in keys.iter().filter(|k| same_kind(k.as_str())) {
                let label = if k.as_str() == drag.key {
                    drag.label.clone()
                } else {
                    last_seg(k).to_string()
                };
                session.spawn_emitter_at(world, screen, viewport, k, &label)
            }
        }
        // Префаб: спавн инстанса в точку дропа (этап 14b).
        AssetKind::Prefab => {
            for k in keys.iter().filter(|k| same_kind(k.as_str())) {
                session.spawn_prefab_at(world, screen, viewport, k);
            }
        }
        // Скелет — данные скиновых мешей, сам по себе не спавнится.
        AssetKind::Skeleton => log::info!(".gesk не спавнится — он подключается мешем"),
        // Клипы анимации (.gean, AN1): вливаются в скин меша с тем же
        // именем скелета при его загрузке — файл должен лежать рядом
        // с источником меша.
        AssetKind::AnimationClip => {
            log::info!(".gean вливается в скин меша — положите его рядом с источником меша")
        }
        // Шейдер-граф (SG5, Unity-семантика): дроп создаёт материал-ассет
        // с этим шейдером и назначает его — материал остаётся ассетом со
        // своими значениями, а не только inline-ссылкой на граф.
        AssetKind::ShaderGraph => {
            let Some(instance) = session.selected else {
                log::info!("шейдер-граф назначается выделенному объекту — выделения нет");
                return;
            };
            let rel = new_material_asset(world, session, &drag.key);
            if rel.is_empty() {
                return;
            }
            // Поверхность выбрана в инспекторе (41d) — материал едет ей.
            if let Some(surface) = session.selected_surface {
                match world.load_material_asset(&rel) {
                    Ok(uid) => {
                        session.assign_surface_material(world, instance, surface, uid);
                        log::info!(
                            "материал «{rel}» назначен поверхности {surface} инстанса {instance}"
                        );
                    }
                    Err(e) => log::warn!("материал «{rel}»: {e}"),
                }
                return;
            }
            match world.load_material_asset(&rel) {
                Ok(uid) => {
                    session.assign_material(world, instance, uid);
                    log::info!("материал «{rel}» назначен инстансу {instance}");
                }
                Err(e) => log::warn!("материал «{rel}»: {e}"),
            }
        }
        // Материал-инстанс (SG17b): Unity-семантика общих материалов —
        // дроп заворачивается в .gmat с шейдером = этой цепочкой .gsm
        // (как дроп .gsg выше), а не оседает inline-ссылкой на объекте:
        // значения живут в ассете, правки распространяются всем пользователям.
        AssetKind::MaterialInstance => {
            let Some(instance) = session.selected else {
                log::info!("материал-инстанс назначается выделенному объекту — выделения нет");
                return;
            };
            let rel = new_material_asset(world, session, &drag.key);
            if rel.is_empty() {
                return;
            }
            if let Some(surface) = session.selected_surface {
                match world.load_material_asset(&rel) {
                    Ok(uid) => {
                        session.assign_surface_material(world, instance, surface, uid);
                        log::info!(
                            "материал «{rel}» назначен поверхности {surface} инстанса {instance}"
                        );
                    }
                    Err(e) => log::warn!("материал «{rel}»: {e}"),
                }
                return;
            }
            match world.load_material_asset(&rel) {
                Ok(uid) => {
                    session.assign_material(world, instance, uid);
                    log::info!("материал «{rel}» назначен инстансу {instance}");
                }
                Err(e) => log::warn!("материал «{rel}»: {e}"),
            }
        }
        // Материал-ассет (43): назначение ссылкой — объект (или выбранная
        // поверхность) полностью рисуется материалом.
        AssetKind::Material => {
            let Some(instance) = session.selected else {
                log::info!("материал назначается выделенному объекту — выделения нет");
                return;
            };
            if let Some(surface) = session.selected_surface {
                match world.load_material_asset(&drag.key) {
                    Ok(uid) => {
                        session.assign_surface_material(world, instance, surface, uid);
                        log::info!(
                            "материал «{}» назначен поверхности {surface} инстанса {instance}",
                            drag.label
                        );
                    }
                    Err(e) => log::warn!("материал «{}»: {e}", drag.label),
                }
                return;
            }
            match world.load_material_asset(&drag.key) {
                Ok(uid) => {
                    session.assign_material(world, instance, uid);
                    log::info!("материал «{}» назначен инстансу {instance}", drag.label);
                }
                Err(e) => log::warn!("материал «{}»: {e}", drag.label),
            }
        }
        // Рукописный шейдер (SG16): тот же uid-механизм; класс обязан совпасть
        // с веткой рендера (surface — непрозрачный, glass — прозрачный),
        // пост/compute назначаются в стеках сцены. Ошибка договора — в
        // модалку отчёта (load_report_ui), не в тихий лог.
        AssetKind::ShaderCode => {
            assign_shader_code_to_selected(world, session, &drag.key, &drag.label);
        }
        // Визуальный скрипт (23b): назначить выделенному объекту или
        // камере (35b).
        AssetKind::BehaviorGraph => {
            if let Some(instance) = session.selected {
                match world.load_behavior_graph(&drag.key) {
                    Ok(uid) => {
                        session.assign_behavior(world, instance, Some(uid));
                        log::info!("скрипт «{}» назначен инстансу {instance}", drag.label);
                    }
                    Err(e) => log::warn!("визуальный скрипт «{}»: {e}", drag.label),
                }
            } else if let Some(ci) = session.selected_camera {
                match world.load_behavior_graph(&drag.key) {
                    Ok(uid) => {
                        let slot = crate::world::EntitySlot::Camera(ci);
                        let before_v = world.get_entity(slot);
                        if let Some(c) = world.cameras.get_mut(ci) {
                            if !c.behavior_graph.contains(&uid) {
                                c.behavior_graph.push(uid);
                            }
                        }
                        world.touch();
                        if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                            session.push_entity_edit(world, slot, b, a);
                        }
                        log::info!("скрипт «{}» назначен камере", drag.label);
                    }
                    Err(e) => log::warn!("визуальный скрипт «{}»: {e}", drag.label),
                }
            } else if let Some(li) = session.selected_light {
                match world.load_behavior_graph(&drag.key) {
                    Ok(uid) => {
                        let slot = crate::world::EntitySlot::Light(li);
                        let before_v = world.get_entity(slot);
                        if let Some(l) = world.lights.get_mut(li) {
                            if !l.behavior_graph.contains(&uid) {
                                l.behavior_graph.push(uid);
                            }
                        }
                        world.touch();
                        if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                            session.push_entity_edit(world, slot, b, a);
                        }
                        log::info!("скрипт «{}» назначен огню", drag.label);
                    }
                    Err(e) => log::warn!("визуальный скрипт «{}»: {e}", drag.label),
                }
            } else if let Some(gi) = session.selected_group {
                match world.load_behavior_graph(&drag.key) {
                    Ok(uid) => {
                        let slot = crate::world::EntitySlot::Group(gi);
                        let before_v = world.get_entity(slot);
                        if let Some(g) = world.groups.get_mut(gi) {
                            if !g.behavior_graph.contains(&uid) {
                                g.behavior_graph.push(uid);
                            }
                        }
                        world.touch();
                        if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                            session.push_entity_edit(world, slot, b, a);
                        }
                        log::info!("скрипт «{}» назначен пустышке", drag.label);
                    }
                    Err(e) => log::warn!("визуальный скрипт «{}»: {e}", drag.label),
                }
            } else {
                log::info!("скрипт назначается выделенной сущности — выделения нет");
            }
        }
        // Функция (SG19): на объект не назначается — она подключается нодой
        // «Вызов функции» в редакторе графа.
        AssetKind::ShaderFunction => {
            log::info!(
                "функция «{}» подключается нодой «Вызов функции» в редакторе графа",
                drag.label
            );
        }
        // Игровой UI (Этап 3/4, docs/ui.md): канвас сущности — назначить
        // выделенному объекту/пустышке/камере (пикер — в инспекторе; order
        // там же). Рантайм пересобирается мержем с префиксом `#<id>/`.
        AssetKind::UiDocument => {
            let canvas = crate::scene::SceneCanvas {
                doc: drag.key.clone(),
                order: 0,
                bindings: Vec::new(),
            };
            match (
                session.selected,
                session.selected_group,
                session.selected_camera,
            ) {
                (Some(i), _, _) => {
                    let slot = crate::world::EntitySlot::Object(i);
                    let before_v = world.get_entity(slot);
                    if let Some(o) = world.instances.get_mut(i) {
                        o.canvas = Some(canvas.clone());
                    }
                    world.touch();
                    world.rebuild_ui();
                    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                        session.push_entity_edit(world, slot, b, a);
                    }
                    log::info!("канвас «{}» назначен объекту", drag.label);
                }
                (None, Some(gi), _) => {
                    let slot = crate::world::EntitySlot::Group(gi);
                    let before_v = world.get_entity(slot);
                    if let Some(g) = world.groups.get_mut(gi) {
                        g.canvas = Some(canvas.clone());
                    }
                    world.touch();
                    world.rebuild_ui();
                    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                        session.push_entity_edit(world, slot, b, a);
                    }
                    log::info!("канвас «{}» назначен пустышке", drag.label);
                }
                (None, None, Some(ci)) => {
                    let slot = crate::world::EntitySlot::Camera(ci);
                    let before_v = world.get_entity(slot);
                    if let Some(c) = world.cameras.get_mut(ci) {
                        c.canvas = Some(canvas);
                    }
                    world.touch();
                    world.rebuild_ui();
                    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                        session.push_entity_edit(world, slot, b, a);
                    }
                    log::info!("канвас «{}» назначен камере", drag.label);
                }
                (None, None, None) => log::info!(
                    "канвас «{}» назначается выделенной сущности — выделения нет",
                    drag.label
                ),
            }
        }
        // Текстура на выделенную декаль (50c): слот её .gdm (свободный:
        // albedo → normal → mr), без материала — новый .gdm в assets/decals/.
        // Без выделенной декали — прежний спавн меша с текстурой.
        AssetKind::Texture => {
            // Назначение декали — по гружённому ключу, как раньше.
            if let Some(di) = session.selected_decal {
                if world.decals.get(di).is_some() {
                    assign_texture_to_decal(world, session, di, &drag.key);
                    return;
                }
            }
            // Мимо декали — спавн мешей с текстурой: всё выделение.
            for k in keys.iter().filter(|k| {
                k.as_str() == drag.key
                    || matches!(
                        kind_of_key(k),
                        Some(AssetKind::Mesh) | Some(AssetKind::Texture)
                    )
            }) {
                session.spawn_mesh_at(world, screen, viewport, k);
            }
        }
        // Материал декали (50b): назначить выделенной декали — ссылка +
        // резолв в слои пулов; undo — обычная entity-правка DecalNode.
        AssetKind::DecalMaterial => {
            let Some(di) = session.selected_decal else {
                log::info!(
                    "материал декали «{}» назначается выделенной декали — декаль не выделена",
                    drag.label
                );
                return;
            };
            if world.decals.get(di).is_none() {
                return;
            }
            let gesref = crate::scene::GesRef {
                uid: world.assets.uid_of(&drag.key).unwrap_or(0),
                path: drag.key.clone(),
            };
            let slot = crate::world::EntitySlot::Decal(di);
            let before_v = world.get_entity(slot);
            let mut after = world.decals[di].clone();
            after.material = Some(gesref.clone());
            if let Err(e) = world.resolve_decal_material(&mut after.snapshot, &gesref) {
                log::warn!("материал декали «{}»: {e}", drag.label);
            }
            world.decals[di] = after;
            world.touch();
            if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                session.push_entity_edit(world, slot, b, a);
            }
            log::info!("материал «{}» назначен декали", drag.label);
        }
        // NLA-композиция (.genla): во вьюпорт не спавнится — назначается
        // аниматору объекта через окно «НЛА» / панель «Анимация».
        AssetKind::NlaComposition => {
            log::info!(
                "NLA-композиция «{}» назначается аниматору объекта — в окне «НЛА» или панели «Анимация»",
                drag.label
            );
        }
        // Анимационная машина (.geam): во вьюпорт не спавнится — назначается
        // аниматору объекта через поле сцены «Машина» или ноду «Машина:
        // назначить» (путь .geam).
        AssetKind::AnimMachine => {
            log::info!(
                "Анимационная машина «{}» назначается аниматору объекта — поле сцены animation_machine или нода «Машина: назначить»",
                drag.label
            );
        }
        // Спавнящееся по умолчанию (меш, в т.ч. встроенные примитивы):
        // пачка выделения спавнится пачкой в точку дропа.
        _ => {
            for k in keys.iter().filter(|k| {
                k.as_str() == drag.key
                    || matches!(
                        kind_of_key(k),
                        Some(AssetKind::Mesh) | Some(AssetKind::Texture)
                    )
            }) {
                session.spawn_mesh_at(world, screen, viewport, k);
            }
        }
    }
}

/// Новый .gdm для текстуры, дропнутой на декаль без материала (50c):
/// assets/decals/<stem текстуры>.gdm, альбедо-слот заполнен. rel ассета.
pub(crate) fn create_decal_material_asset(texture_rel: &str) -> Result<String, String> {
    let stem = std::path::Path::new(texture_rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("decal")
        .to_string();
    std::fs::create_dir_all(std::path::Path::new(ROOT).join("decals"))
        .map_err(|e| format!("assets/decals: {e}"))?;
    let mut rel = format!("decals/{stem}.gdm");
    let mut i = 1;
    while std::path::Path::new(ROOT).join(&rel).exists() {
        rel = format!("decals/{stem}_{i}.gdm");
        i += 1;
    }
    let mut mat = crate::graphon_material::DecalMaterial::new(&stem);
    mat.albedo = Some(crate::scene::GesRef {
        uid: 0,
        path: texture_rel.to_string(),
    });
    let text = mat
        .to_gdm_string()
        .map_err(|e| format!("{rel}: согласование: {e}"))?;
    std::fs::write(std::path::Path::new(ROOT).join(&rel), text)
        .map_err(|e| format!("{rel}: запись: {e}"))?;
    log::info!("материал декали создан: {rel}");
    Ok(rel)
}

/// Текстура, дропнутая на декаль (50c): свободный слот .gdm ассета
/// (правка на диске, как у .gmat — 43), декали без материала — новый ассет.
/// Undo — entity-правка декали (ссылка+снапшот).
pub(crate) fn assign_texture_to_decal(
    world: &mut World,
    session: &mut EditorSession,
    di: usize,
    tex_key: &str,
) {
    let tex_rel = crate::world::graph_rel_key(tex_key);
    let mat_rel = match world.decals[di].material.clone() {
        Some(g) => g.path,
        None => match create_decal_material_asset(&tex_rel) {
            Ok(rel) => rel,
            Err(e) => {
                log::warn!("{e}");
                return;
            }
        },
    };
    let path = std::path::Path::new(ROOT).join(&mat_rel);
    let Ok(text) = std::fs::read_to_string(&path) else {
        log::warn!("материал декали «{mat_rel}»: не читается");
        return;
    };
    let Ok(mut mat) = crate::graphon_material::DecalMaterial::from_gdm_str(&text) else {
        log::warn!("материал декали «{mat_rel}»: не разбирается");
        return;
    };
    let gdm_slot = if mat.albedo.is_none() {
        "albedo"
    } else if mat.normal.is_none() {
        "normal"
    } else if mat.mr.is_none() {
        "mr"
    } else {
        log::info!("материал «{mat_rel}»: все слоты заняты — назначьте вручную");
        return;
    };
    let tex_ref = crate::scene::GesRef {
        uid: 0,
        path: tex_rel.clone(),
    };
    match gdm_slot {
        "albedo" => mat.albedo = Some(tex_ref),
        "normal" => mat.normal = Some(tex_ref),
        _ => mat.mr = Some(tex_ref),
    }
    let Ok(text) = mat.to_gdm_string() else {
        log::warn!("материал декали «{mat_rel}»: не согласуется");
        return;
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("материал декали «{mat_rel}»: запись: {e}");
        return;
    }
    // Перезагрузка ассета (лоадер перечитывает файл) и резолв в снапшот.
    let gesref = crate::scene::GesRef {
        uid: world.assets.uid_of(&mat_rel).unwrap_or(0),
        path: mat_rel.clone(),
    };
    let slot = crate::world::EntitySlot::Decal(di);
    let before_v = world.get_entity(slot);
    let mut after = world.decals[di].clone();
    after.material = Some(gesref.clone());
    if let Err(e) = world.load_decal_material(&mat_rel) {
        log::warn!("материал декали «{mat_rel}»: {e}");
        return;
    }
    if let Err(e) = world.resolve_decal_material(&mut after.snapshot, &gesref) {
        log::warn!("материал декали «{mat_rel}»: {e}");
        return;
    }
    world.decals[di] = after;
    world.touch();
    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
        session.push_entity_edit(world, slot, b, a);
    }
    log::info!("текстура «{tex_rel}» → слот {gdm_slot} материала «{mat_rel}»");
}

/// Миниатюра PNG (ленивый decode + GPU-текстура, оба кэшируются по rel).
pub(crate) fn texture_thumb(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    rel: &str,
) -> Option<egui::TextureHandle> {
    if let Some(handle) = session.browser.thumbs.get(rel) {
        return Some(handle.clone());
    }
    let image = match session.browser.thumb_images.get(rel) {
        Some(cached) => cached.clone(),
        None => {
            // Превью из runtime-.gtex (как видит движок), не из source.
            let decoded = crate::texture_import::load_texture_for_library(&format!("{ROOT}/{rel}"))
                .ok()
                .map(|(rgba, w, h, _)| {
                    let (bytes, tw, th) = downsample_rgba(&rgba, w, h, 128);
                    egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &bytes)
                });
            session
                .browser
                .thumb_images
                .insert(rel.to_string(), decoded.clone());
            decoded
        }
    }?;
    let handle =
        ui.ctx()
            .load_texture(format!("thumb:{rel}"), image, egui::TextureOptions::NEAREST);
    session
        .browser
        .thumbs
        .insert(rel.to_string(), handle.clone());
    Some(handle)
}

/// Двойной клик по PNG: слой в материал выделенному. Неимпортированную
/// текстуру импортируем в библиотеку на месте.
pub(crate) fn assign_texture_to_selected(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
) {
    let name = format!("{ROOT}/{rel}");
    let layer = match world.textures.id_of(&name) {
        Some(layer) => layer,
        None => {
            let (rgba, w, h, mips) = match crate::texture_import::load_texture_for_library(&name) {
                Ok(data) => data,
                Err(e) => {
                    log::warn!("текстура {rel}: {e}");
                    return;
                }
            };
            Arc::make_mut(&mut world.textures).push_mips(name, &rgba, w, h, &mips);
            world.touch();
            log::info!("текстура {rel} добавлена в библиотеку");
            (world.textures.len() - 1) as u32
        }
    };
    session.assign_texture(world, layer);
}

/// Тайлы процедурных мешей (виртуальная папка «Встроенные»).
/// Тайлы текущего листинга: «Встроенные» (процедурные меши) либо записи
/// папки/поиска. Раскладку (сетка/колонка) выбирает вызывающий.
pub(crate) fn listing_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    entries: &[AssetEntry],
    search_active: bool,
    cwd: &str,
) {
    if !search_active && cwd == BUILTIN_REL {
        builtin_tiles(ui, world, session, previews);
    } else {
        for e in entries {
            entry_tiles(ui, world, session, previews, e);
        }
    }
}

pub(crate) fn builtin_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    for (name, label) in [("plane", "Плоскость"), ("cube", "Куб"), ("sphere", "Сфера")]
    {
        mesh_tile(ui, world, session, previews, name, label, "", (0, None));
    }
}

/// Копия файла ассета в соответствующий подкаталог assets/ с загрузкой в
/// библиотеки мира (меш — все меши файла, текстура — слой, сцена — файл).
/// Файловый диалог; публичная — кнопка есть и в футере «Иерархии».
pub fn import_dialog(world: &mut World, session: &mut EditorSession) {
    let Some(files) = rfd::FileDialog::new()
        .add_filter(
            "Ассеты (glTF, blend, GEM, SpeedTree XML, PNG, JPG, TGA, GES, WAV)",
            &[
                "gltf", "glb", "blend", "gem", "xml", "gesk", "gskel", "gean", "png", "jpg",
                "jpeg", "tga", "exr", "hdr", "ges", "gesp", "wav", "ogg", "mp3", "flac", "gsg",
                "geb", "wgsl",
            ],
        )
        .set_title("Импорт ассетов")
        .pick_files()
    else {
        return;
    };
    let mut last_kind = None;
    let mut imported = 0usize;
    for f in &files {
        if import_one(world, f, None) {
            imported += 1;
            last_kind = classify(&f.file_name().unwrap_or_default().to_string_lossy());
        }
    }
    session.browser.invalidate();
    if imported > 0 {
        // Реестр uid свежий: у новых ассетов уже есть .meta (их заводит
        // import_one), скан подхватывает их в карту.
        world.rescan_assets();
        // Индекс ссылок устарел: сцены могли получить новые ассеты.
        session.refs_dirty = true;
    }
    if let Some(kind) = last_kind {
        // Импорт переоткрывает папку назначения — новый ассет сразу виден.
        session.browser.navigate(subdir_of(kind));
    }
    log::info!("импорт завершён: {imported} файл(ов)");
    let chosen = files.len();
    if chosen == imported && imported > 0 {
        session.add_toast(
            crate::toast::Kind::Success,
            format!("Импортировано файлов: {imported}"),
        );
    } else if imported == 0 {
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Импорт не удался: выбранных файлов {chosen}"),
        );
    } else {
        session.add_toast(
            crate::toast::Kind::Warn,
            format!("Импортировано {imported} из {chosen}"),
        );
    }
}

/// Копия файла ассета в `root`/папку назначения + sidecar .meta с uid
/// (14a). `dest_dir` — None: подкаталог по типу ассета (кнопка «Импорт»),
/// Some(rel): указанная папка (дроп из проводника). Возвращает (путь,
/// rel, тип); None — тип не распознан или копирование не удалось.
pub(crate) fn import_copy(
    root: &Path,
    src: &Path,
    dest_dir: Option<&str>,
) -> Option<(PathBuf, String, AssetKind)> {
    let raw_name = src.file_name().map(|n| n.to_string_lossy().into_owned())?;
    let kind = classify(&raw_name)?;
    // «#» ломает разбор ссылки «file:путь#имя» — заменяем при копировании.
    let file_name = raw_name.replace('#', "_");
    let dir_rel = dest_dir.unwrap_or(subdir_of(kind));
    let dest_dir_abs = root.join(dir_rel);
    std::fs::create_dir_all(&dest_dir_abs).ok(); // папки может не быть на диске
    let dest = unique_dest(&dest_dir_abs, &file_name);
    if let Err(e) = std::fs::copy(src, &dest) {
        log::warn!("импорт {raw_name}: копирование не удалось: {e}");
        return None;
    }
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(file_name);
    let rel = if dir_rel.is_empty() {
        name.clone()
    } else {
        format!("{dir_rel}/{name}")
    };
    // Стабильный uid ассета (этап 14a): sidecar .meta рядом с файлом —
    // источник истины для ссылок «uid + путь» в сценах .ges.
    if let Some(meta_kind) = crate::asset_ids::meta_kind_of(&name) {
        if crate::asset_ids::ensure_uid(&dest, meta_kind).is_none() {
            log::warn!("импорт {rel}: .meta не записан — ассет без uid (ссылки по пути)");
        }
    }
    Some((dest, rel, kind))
}

/// Импорт одного файла: false — файл пропущен (причина в логе).
/// `dest_dir` — целевая папка (rel от корня; дроп из проводника — текущая
/// папка браузера), None — по типу ассета, как у кнопки «Импорт».
pub(crate) fn import_one(world: &mut World, src: &Path, dest_dir: Option<&str>) -> bool {
    let Some((dest, rel, kind)) = import_copy(&PathBuf::from(ROOT), src, dest_dir) else {
        return false;
    };

    match kind {
        // Шейдер-граф (SG5): компиляция ленивая, при назначении материалу.
        AssetKind::ShaderGraph => {}
        // Материал-инстанс (SG17b): данные без загрузки — при назначении.
        AssetKind::MaterialInstance => {}
        // Материал-ассет (43): данные без загрузки — при назначении.
        AssetKind::Material => {}
        // Материал декали (50b): данные без загрузки — при назначении.
        AssetKind::DecalMaterial => {}
        // Исходник шейдера (SG14b): данные без загрузки — «Импорт как граф».
        AssetKind::ShaderCode => {}
        // Функция (SG19): данные без загрузки — загрузит потребитель.
        AssetKind::ShaderFunction => {}
        // Визуальный скрипт (23b): компиляция ленивая, в start_play.
        AssetKind::BehaviorGraph => {}
        // Игровой UI (.gui): на сущности не назначается (канвас сцены —
        // настройка ui_doc); активный документ подхватывает правку
        // вотчером (reimport_asset → reload_ui_doc_if_active).
        AssetKind::UiDocument => {}
        // Кривая/градиент (.gecv): данные без загрузки — пикер частиц
        // догружает лениво (load_curve_asset).
        AssetKind::Curve => {}
        // Карта ввода (.geim): данные без загрузки — менеджер ввода
        // догружает лениво (InputBindings::sync).
        AssetKind::InputMap => {}
        // Навмеш (.genav): данные без загрузки — декодится при открытии
        // сцены (world/load.rs) и в окне «Навмеш».
        AssetKind::NavMesh => {}
        // NLA-композиция (.genla): данные без загрузки — окно «НЛА»
        // догружает ассет при открытии (черновик с диска).
        AssetKind::NlaComposition => {}
        // Анимационная машина (.geam): данные без загрузки — назначение
        // аниматору догружает её (load_machine_asset по полю сцены / ноде
        // «Машина: назначить»), как у .genla.
        AssetKind::AnimMachine => {}
        AssetKind::Mesh => {
            // Нативный .gem (этап 16c): читается напрямую, один меш на файл.
            if is_gem(&dest) {
                match crate::gem_convert::load_gem_full(&dest) {
                    Ok(lm) => {
                        Arc::make_mut(&mut world.meshes).push_full(format!("file:{rel}"), lm);
                    }
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
                return true;
            }
            // .blend сперва конвертируется в GLB (Blender, кэш по mtime) —
            // он нужен для списка имён; сами меши грузит ЕДИНЫЙ диспетчер
            // (этап 18a): runtime-.gem, скины, настройки импорта — как при
            // загрузке сцены.
            // SpeedTree raw XML: конверсия в первоклассный .gem + текстуры
            // + .gmat (speedtree.rs); библиотеку дальше наполняет сам .gem.
            let mut key_rel = rel.clone();
            let mesh_src = if is_blend(&dest) {
                match crate::blend::ensure_glb(&dest) {
                    Ok(glb) => glb,
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
            } else if crate::content_browser::is_speedtree_raw(&dest) {
                match crate::speedtree::import_speedtree_source(&dest) {
                    Ok(st) => key_rel = st.gem_rel,
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
                dest.with_extension("gem")
            } else {
                dest.clone()
            };
            let names = read_visual_mesh_names(&mesh_src);
            if names.is_empty() {
                log::warn!("импорт {rel}: мешей нет или файл не читается");
                return false;
            }
            let meshes = Arc::make_mut(&mut world.meshes);
            for n in &names {
                let key = format!("file:{key_rel}#{n}");
                match crate::world::load_file_mesh_full(&key) {
                    // Группа LOD (49b): диспетчер возвращает base-имя — пуш
                    // один раз, ссылки с суффиксами регистрируются алиасами.
                    Ok((name, lm)) => {
                        if meshes.id_of(&name).is_none() {
                            meshes.push_full(name.clone(), lm);
                        }
                        if name != key {
                            if let Some(id) = meshes.id_of(&name) {
                                meshes.add_alias(key, id);
                            }
                        }
                    }
                    Err(e) => log::warn!("импорт {rel}#{n}: {e}"),
                }
            }
            // Автоэкспорт (BL6): .blend при импорте сразу материализует
            // первоклассные .gem/.gesk рядом с source — без ручного
            // «Экспорт в .gem». Ошибка не роняет импорт: runtime-версии
            // уже в библиотеке. Рескан/инвалидация — у вызывающих
            // (drain_os_drops/import_dialog после import_one).
            if is_blend(&dest) {
                if let Err(e) = export_gem_for_source_in(std::path::Path::new(ROOT), world, &rel) {
                    log::warn!("{e}");
                }
            }
        }
        // Скелет + клипы (.gesk, этап 16c): файл на диске и .meta; в
        // библиотеки не грузится — читается вместе со скиновым .gem.
        AssetKind::Skeleton => {}
        // Клипы анимации (.gean, AN1): файл на диске и .meta; в скины
        // вливается при загрузке меша (merge по имени скелета).
        AssetKind::AnimationClip => {}
        AssetKind::Texture => {
            // Импорт текстур (по образцу Unigine): .gtex собирается сразу
            // (пресет постфикса фиксируется в .meta), слой — в библиотеку.
            match crate::texture_import::load_texture_for_library(&format!("{ROOT}/{rel}")) {
                Ok((rgba, w, h, mips)) => {
                    Arc::make_mut(&mut world.textures).push_mips(
                        format!("{ROOT}/{rel}"),
                        &rgba,
                        w,
                        h,
                        &mips,
                    );
                }
                Err(e) => {
                    log::warn!("импорт {rel}: {e}");
                    return false;
                }
            }
        }
        // Сцена и префаб — только файл на диске (двойной клик грузит сцену;
        // спавн префабов — этап 14b).
        AssetKind::Scene | AssetKind::Prefab => {}
        // Звук (этап 11d/37a): декод в библиотеку мира (ключ = путь, как
        // у текстур); битый файл — остаётся на диске, в библиотеку не идёт.
        AssetKind::Sound => match graphon_audio::buffer::load_audio(&dest) {
            Ok(asset) => {
                log::info!(
                    "звук «{rel}»: {:.2} сек, {} кан.",
                    asset.duration_secs(),
                    asset.channels
                );
                Arc::make_mut(&mut world.audio_buffers).push(
                    format!("{ROOT}/{rel}"),
                    asset.samples,
                    asset.freq,
                    asset.channels,
                );
            }
            Err(e) => {
                log::warn!("импорт {rel}: {e}");
                return false;
            }
        },
        AssetKind::Folder => unreachable!("classify не возвращает Folder для файлов"),
    }
    world.touch();
    log::info!("импорт: {rel}");
    true
}

/// Экспорт мешей ассета-источника в первоклассные .gem/.gesk (этап 16c):
/// файлы появляются рядом с source и сразу грузятся в библиотеку под
/// ключами «file:<rel>» — превью, спавн и сцены работают как с .gem.
pub(crate) fn export_to_gem(world: &mut World, session: &mut EditorSession, rel: &str) {
    match export_gem_for_source_in(std::path::Path::new(ROOT), world, rel) {
        Ok(n) => {
            log::info!("экспорт {rel}: {n} меш(ей) → .gem/.gesk");
            world.rescan_assets();
            session.refs_dirty = true;
            session.browser.invalidate();
        }
        Err(e) => log::warn!("{e}"),
    }
}

/// Мировое ядро экспорта (BL6): source (.gltf/.glb/.blend) → первоклассные
/// .gem (+ .gesk при скине) рядом с source, пуш в библиотеку. Без session
/// и без rescan — ресcan/инвалидация у вызывающих (контекстное меню само,
/// дроп/диалог — после import_one, реимпорт — в reimport_mesh). Возвращает
/// число экспортированных мешей.
pub(crate) fn export_gem_for_source_in(
    root: &Path,
    world: &mut World,
    rel: &str,
) -> Result<usize, String> {
    let path = root.join(rel);
    let src = if is_blend(&path) {
        crate::blend::ensure_glb(&path).map_err(|e| format!("экспорт {rel}: {e}"))?
    } else {
        path.clone()
    };
    // Покраска (П5а) живёт у .blend: sidecar `<blend>.paint` — для
    // glTF/GLB это тот же файл.
    let items = crate::gem_convert::export_source_gems(&src, &path)
        .map_err(|e| format!("экспорт {rel}: {e}"))?;
    let parent = Path::new(rel)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("");
    {
        let meshes = Arc::make_mut(&mut world.meshes);
        for it in &items {
            let file = it
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel_gem = if parent.is_empty() {
                file
            } else {
                format!("{parent}/{file}")
            };
            meshes.push_full(
                format!("file:{rel_gem}"),
                graphon_render::mesh::LoadedMesh {
                    cpu: it.cpu.clone(),
                    skin: it.skin.clone(),
                    morphs: it.morphs.clone(),
                    bvh: None,
                    surfaces: it.surfaces.clone(),
                    lods: it.lods.clone(),
                    cols: it.cols.clone(),
                },
            );
        }
    }
    Ok(items.len())
}

/// «Импорт как сцену» (этапы 18b/18c): иерархия source → префаб .gesp
/// рядом с source. Файл-данные, мир не трогается — без undo (как импорт).
pub(crate) fn import_scene_as_prefab(world: &mut World, session: &mut EditorSession, rel: &str) {
    match crate::importer::import_as_prefab(rel, &world.assets) {
        Ok(info) => {
            world.rescan_assets();
            session.refs_dirty = true;
            session.browser.invalidate_asset(&info.rel);
            // Ключ тайла префаба — сам rel (см. entry_tiles).
            session.browser.select_single(&info.rel);
            log::info!(
                "готово: {} (меш-нод {}, пустышек {})",
                info.rel,
                info.mesh_nodes,
                info.groups
            );
        }
        Err(e) => log::warn!("{e}"),
    }
}

/// «Импорт как граф» (SG14b): .wgsl кодогена → соседний .gsg, открытие
/// в панели шейдер-графа. Ошибка разбора — статус с диагностикой строки.
pub(crate) fn import_wgsl_as_graph(world: &mut World, session: &mut EditorSession, rel: &str) {
    match crate::importer::import_wgsl_as_graph(rel) {
        Ok(gsg_rel) => {
            world.rescan_assets();
            session.refs_dirty = true;
            session.browser.invalidate_asset(&gsg_rel);
            session.browser.select_single(&gsg_rel);
            session.shader_editing = Some(gsg_rel);
            session.shader_editor_open = true;
            log::info!("импорт графа: {rel} → готово");
        }
        Err(e) => {
            // SG16: ошибка видима пользователю (модалка отчёта), не только в лог.
            session.load_error = Some(e);
        }
    }
}

/// Назначить рукописный .wgsl выделенному объекту (DnD в вьюпорт и пункт
/// контекст-меню): uid из загрузки, класс обязан совпасть с веткой рендера
/// (surface — непрозрачный, glass — прозрачный); пост/compute назначаются
/// в стеках сцены. Ошибка договора — в окно отчёта шейдера.
pub(crate) fn assign_shader_code_to_selected(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    label: &str,
) {
    let Some(instance) = session.selected else {
        log::info!("шейдер назначается выделенному объекту — выделения нет");
        return;
    };
    let transparent = world
        .instances
        .get(instance)
        .is_some_and(|o| o.instance.transparent);
    match world.load_shader_code(rel) {
        Ok(uid) => {
            if world.graph_applies(uid, transparent) {
                session.assign_shader(world, instance, uid);
                log::info!("шейдер «{label}» назначен инстансу {instance}");
            } else {
                log::warn!(
                    "шейдер «{label}» — класс не surface/glass (или не совпал с прозрачностью); пост/compute назначаются в стеках сцены"
                );
            }
        }
        Err(e) => {
            session.shader_report = Some(("Ошибка рукописного шейдера".into(), e));
        }
    }
}

/// «Проверить» рукописный .wgsl: валидация договором shader_code с отчётом
/// в окне (класс/uid или текст ошибки). Загруженный ассет остаётся в мире —
/// это и есть подготовка к назначению.
pub(crate) fn check_shader_code(world: &mut World, session: &mut EditorSession, rel: &str) {
    match world.load_shader_code(rel) {
        Ok(uid) => {
            let kind = world
                .shader_kind_of(uid)
                .map(|k| format!("{k:?}"))
                .unwrap_or_default();
            session.shader_report = Some((
                "Шейдер валиден".into(),
                format!("{rel}\nкласс: {kind}\nuid: {uid}"),
            ));
        }
        Err(e) => {
            session.shader_report = Some(("Ошибка рукописного шейдера".into(), e));
        }
    }
}

/// Открыть файл в приложении по умолчанию (внешний текстовый редактор).
pub(crate) fn open_in_external_editor(rel: &str) {
    let path = PathBuf::from(ROOT).join(rel);
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", &path.display().to_string()])
        .spawn();
    if let Err(e) = result {
        log::warn!("открытие {rel} во внешнем редакторе: {e}");
    }
}

/// Свободное имя «рукописный_<класс>[_N].wgsl» в `dir`, запись стартера
/// (эталон договора — заодно рабочий материал), прогрузка под uid, обновление
/// браузера. Возвращает rel созданного файла.
pub(crate) fn new_shader_code(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    kind: graphon_render::SgKind,
) -> String {
    use graphon_render::SgKind;
    let class = match kind {
        SgKind::Surface => "surface",
        SgKind::Glass => "glass",
        SgKind::Post => "post",
        SgKind::Sky => "sky",
        SgKind::Compute => "compute",
        // Функция (SG19) и свободный граф (SG20a) рукописного стартера
        // не имеют.
        SgKind::Function | SgKind::Free => "function",
    };
    let root = PathBuf::from(ROOT);
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("рукописный_{class}.wgsl")
        } else {
            format!("рукописный_{class}_{i}.wgsl")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if let Err(e) = std::fs::write(root.join(&rel), graphon_render::shader_code::starter(kind)) {
        log::warn!("создание {rel}: {e}");
        return rel;
    }
    match world.load_shader_code(&rel) {
        Ok(_) => log::info!("создан рукописный шейдер {rel}"),
        Err(e) => log::warn!("создан {rel}, но валидация не прошла: {e}"),
    }
    session.browser.listing = None;
    session.browser.select_single(&rel);
    session.refs_dirty = true;
    rel
}

/// Создать материал-инстанс (SG17c) рядом с .gsg: <stem>_inst.gsm с
/// parent = uid+путь графа, прогрузка, обновление браузера. Возвращает rel.
pub(crate) fn new_material_instance(
    world: &mut World,
    session: &mut EditorSession,
    parent_rel: &str,
) -> String {
    let uid = match world.shader_uid_of(parent_rel) {
        Some(u) => Some(u),
        None => world.load_shader_graph(parent_rel).ok(),
    };
    let Some(uid) = uid else {
        log::warn!("создание инстанса: граф {parent_rel} не загрузился");
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Граф {parent_rel} не загрузился — инстанс не создан"),
        );
        return String::new();
    };
    let root = PathBuf::from(ROOT);
    let dir = match parent_rel.rfind('/') {
        Some(i) => &parent_rel[..i],
        None => "",
    };
    let stem = last_seg(parent_rel)
        .strip_suffix(".gsg")
        .unwrap_or_else(|| last_seg(parent_rel));
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}_inst.gsm")
        } else {
            format!("{stem}_inst_{i}.gsm")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        log::warn!("создание инстанса: свободных имён нет");
        session.add_toast(
            crate::toast::Kind::Warn,
            "Свободных имён нет — инстанс не создан",
        );
        return rel;
    }
    let inst = crate::material_instance::MaterialInstance::new(stem, uid, parent_rel);
    let Ok(text) = inst.to_gsm_string() else {
        log::warn!("создание {rel}: не согласуется");
        session.add_toast(crate::toast::Kind::Error, "Материал-инстанс не согласуется");
        return rel;
    };
    if let Err(e) = std::fs::write(root.join(&rel), text) {
        log::warn!("создание {rel}: {e}");
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Создание {rel} не удалось: {e}"),
        );
        return rel;
    }
    match world.load_material_instance(&rel) {
        Ok(_) => {
            log::info!("создан материал-инстанс {rel}");
            session.add_toast(
                crate::toast::Kind::Success,
                format!("Материал-инстанс создан: {rel}"),
            );
        }
        Err(e) => {
            log::warn!("создан {rel}, но загрузка не прошла: {e}");
            session.add_toast(
                crate::toast::Kind::Warn,
                format!("Инстанс записан, но не загрузился: {e}"),
            );
        }
    }
    session.browser.listing = None;
    session.browser.select_single(&rel);
    session.refs_dirty = true;
    rel
}

/// Создать материал-ассет (43) рядом с шейдером: <stem>.gmat с шейдером =
/// uid+путь источника (.gsg или .gsm), прогрузка, обновление браузера.
/// Возвращает rel.
pub(crate) fn new_material_asset(
    world: &mut World,
    session: &mut EditorSession,
    shader_rel: &str,
) -> String {
    let dir = match shader_rel.rfind('/') {
        Some(i) => &shader_rel[..i],
        None => "",
    };
    let stem = last_seg(shader_rel)
        .strip_suffix(".gsg")
        .or_else(|| last_seg(shader_rel).strip_suffix(".gsm"))
        .unwrap_or_else(|| last_seg(shader_rel));
    new_material_asset_at(world, session, dir, stem, Some(shader_rel))
}

/// «Создать материал» (Unity Create > Material): одиночный .gmat в папке
/// со встроенным PBR (shader = None — аналог Lit по умолчанию); шейдер-
/// граф выбирается в инспекторе.
pub(crate) fn new_material_asset_default(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
) {
    new_material_asset_at(world, session, dir, "Новый материал", None);
}

/// Создать .gmat с дефолтными значениями: <stem>.gmat в dir, шейдер —
/// ссылка на ассет (None = встроенный PBR). Возвращает rel.
pub(crate) fn new_material_asset_at(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    stem: &str,
    shader_rel: Option<&str>,
) -> String {
    let mut mat = crate::graphon_material::GraphonMaterial::new(stem);
    mat.shader = shader_rel.map(|path| crate::scene::GesRef {
        uid: 0,
        path: path.to_string(),
    });
    write_material_asset(world, session, dir, stem, mat)
}

/// Записать готовый материал в dir/<stem>.gmat (уникальное имя — при
/// коллизии stem_1…stem_999), прогрузка, обновление браузера. Возвращает
/// rel ("" — свободных имён нет/запись не удалась).
pub(crate) fn write_material_asset(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    stem: &str,
    mat: crate::graphon_material::GraphonMaterial,
) -> String {
    let root = PathBuf::from(ROOT);
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.gmat")
        } else {
            format!("{stem}_{i}.gmat")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        log::warn!("создание материала: свободных имён нет");
        session.add_toast(
            crate::toast::Kind::Warn,
            "Свободных имён нет — материал не создан",
        );
        return rel;
    }
    let Ok(text) = mat.to_gmat_string() else {
        log::warn!("создание {rel}: не согласуется");
        session.add_toast(crate::toast::Kind::Error, "Материал не согласуется");
        return rel;
    };
    if let Err(e) = std::fs::write(root.join(&rel), text) {
        log::warn!("создание {rel}: {e}");
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Создание {rel} не удалось: {e}"),
        );
        return rel;
    }
    match world.load_material_asset(&rel) {
        Ok(_) => {
            log::info!("создан материал {rel}");
            session.add_toast(
                crate::toast::Kind::Success,
                format!("Материал создан: {rel}"),
            );
        }
        Err(e) => {
            log::warn!("создан {rel}, но загрузка не прошла: {e}");
            session.add_toast(
                crate::toast::Kind::Warn,
                format!("Материал записан, но не загрузился: {e}"),
            );
        }
    }
    session.browser.listing = None;
    session.browser.select_single(&rel);
    session.refs_dirty = true;
    rel
}

/// Дублировать материал (Unity-семантика): копия .gmat ссылается на ТОТ
/// ЖЕ шейдер — правки графа видны всем его материалам; независимы только
/// значения параметров и PBR-поля копии.
pub(crate) fn duplicate_material(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
) -> String {
    let root = PathBuf::from(ROOT);
    let text = match std::fs::read_to_string(root.join(rel)) {
        Ok(t) => t,
        Err(e) => {
            log::warn!("дублирование {rel}: {e}");
            return String::new();
        }
    };
    let mut mat = match crate::graphon_material::GraphonMaterial::from_gmat_str(&text) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("дублирование {rel}: .gmat не парсится: {e}");
            return String::new();
        }
    };
    let dir = match rel.rfind('/') {
        Some(i) => &rel[..i],
        None => "",
    };
    let stem = last_seg(rel)
        .strip_suffix(".gmat")
        .unwrap_or_else(|| last_seg(rel));

    // Новый .gmat: <stem>_copy*.gmat, имя «X копия», шейдер общий.
    let mut new_rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}_copy.gmat")
        } else {
            format!("{stem}_copy_{i}.gmat")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            new_rel = candidate;
            break;
        }
    }
    if new_rel.is_empty() {
        log::warn!("дублирование {rel}: нет свободного имени для .gmat");
        return String::new();
    }
    mat.name = format!("{} копия", mat.name);
    if let Some(g) = &mut mat.shader {
        g.uid = 0; // резолвится загрузчиком по пути
    }
    if let Err(e) = std::fs::write(
        root.join(&new_rel),
        mat.to_gmat_string().unwrap_or_default(),
    ) {
        log::warn!("копия материала {new_rel}: {e}");
        return new_rel;
    }
    match world.load_material_asset(&new_rel) {
        Ok(_) => log::info!("дублирован материал {rel} → {new_rel}"),
        Err(e) => log::warn!("{new_rel} записан, но загрузка не прошла: {e}"),
    }
    session.browser.listing = None;
    session.browser.select_single(&new_rel);
    session.refs_dirty = true;
    new_rel
}

/// Пресет «создать шейдер-граф»: пустая поверхность, Unlit, Custom Lighting
/// (свет нодами графа — как Unity Shader Graph Custom Lighting) или
/// граф-функция .gsf (SG19 — аналог Unity Sub Graph).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum MaterialPreset {
    Surface,
    Unlit,
    CustomLighting,
    Function,
}

/// «Создать шейдер-граф» / «Создать шейдер-функцию» (Unity Create > Shader
/// Graph / Sub Graph): .gsg по пресету или .gsf-функция — материал
/// создаётся отдельно и выбирает граф пикером в инспекторе (материалы
/// и шейдеры — независимые ассеты).
pub(crate) fn new_shader_graph_asset(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    preset: MaterialPreset,
) {
    let root = PathBuf::from(ROOT);
    let (base_name, ext) = match preset {
        MaterialPreset::Surface => ("Новый шейдер-граф", "gsg"),
        MaterialPreset::Unlit => ("Новый unlit шейдер-граф", "gsg"),
        MaterialPreset::CustomLighting => ("Новый custom lighting шейдер-граф", "gsg"),
        MaterialPreset::Function => ("Новая шейдер-функция", "gsf"),
    };
    let mut gsg_rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{base_name}.{ext}")
        } else {
            format!("{base_name} ({}).{ext}", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            gsg_rel = candidate;
            break;
        }
    }
    if gsg_rel.is_empty() {
        return;
    }
    let stem = last_seg(&gsg_rel)
        .strip_suffix(&format!(".{ext}"))
        .unwrap_or(base_name)
        .to_string();
    let g = match preset {
        MaterialPreset::Surface => graphon_render::ShaderGraph::new_surface(&stem),
        MaterialPreset::Unlit => graphon_render::ShaderGraph::new_unlit(&stem),
        MaterialPreset::CustomLighting => graphon_render::ShaderGraph::new_custom_lighting(&stem),
        MaterialPreset::Function => graphon_render::ShaderGraph::new_function(&stem),
    };
    if let Err(e) = std::fs::write(root.join(&gsg_rel), g.to_gsg_string().unwrap_or_default()) {
        log::warn!("создание {gsg_rel}: {e}");
        return;
    }
    // Функция грузится своей дорожкой (SG19): тот же YAML, другой реестр.
    let load = if preset == MaterialPreset::Function {
        world.load_shader_function(&gsg_rel).map(|_| ())
    } else {
        world.load_shader_graph(&gsg_rel).map(|_| ())
    };
    match load {
        Ok(()) => {
            log::info!("создан шейдер-граф {gsg_rel}");
            session.browser.listing = None;
            session.browser.select_single(&gsg_rel);
            session.refs_dirty = true;
        }
        Err(e) => log::warn!("{gsg_rel}: загрузка: {e}"),
    }
}

/// «Добавить сцену» (ПКМ по пустому месту браузера): пустая .ges-сцена
/// в показанной папке — тот же [`crate::scene::SceneData::empty`], что у
/// «Новой сцены» редактора, плюс sidecar .meta с uid (реестр ссылок).
/// Двойной клик по тайлу открывает её.
pub(crate) fn new_scene_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            "Новая сцена.ges".to_string()
        } else {
            format!("Новая сцена ({}).ges", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    if let Err(e) = crate::scene::SceneData::empty().save_ges(&path.to_string_lossy(), None) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Scene);
    session.browser.listing = None;
    log::info!("создана сцена: {rel}");
}

/// «Создать кривую/градиент» (ПКМ по пустому месту браузера): .gecv-ассет
/// дефолтного содержимого (затухание 1→0.2 / белый→прозрачный) в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает редактор кривой.
pub(crate) fn new_curve_file(
    session: &mut EditorSession,
    dir: &str,
    asset: crate::curve::CurveAsset,
) {
    let root = PathBuf::from(ROOT);
    let stem = if asset.is_curve() {
        "Новая кривая"
    } else {
        "Новый градиент"
    };
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.gecv")
        } else {
            format!("{stem} ({}).gecv", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match asset.to_gecv_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Curve);
    session.browser.listing = None;
    log::info!("создана кривая: {rel}");
}

/// «Создать NLA-композицию» (ПКМ по пустому месту браузера): пустой
/// .genla-ассет (дорожек нет — добавляются в окне «НЛА») в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает окно «НЛА».
pub(crate) fn new_nla_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая NLA-композиция";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.genla")
        } else {
            format!("{stem} ({}).genla", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match graphon_render::nla::NlaAsset::new_empty().to_genla_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::NlaComposition);
    session.browser.listing = None;
    log::info!("создана NLA-композиция: {rel}");
}

/// «Создать анимационную машину» (ПКМ по пустому месту браузера): пустой
/// .geam-ассет (записей нет — добавляются в окне «Анимационная машина»)
/// в показанной папке + sidecar .meta с uid. Двойной клик открывает окно.
pub(crate) fn new_machine_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая анимационная машина";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.geam")
        } else {
            format!("{stem} ({}).geam", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match crate::anim_machine::MachineAsset::new_empty().to_geam_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::AnimMachine);
    session.browser.listing = None;
    log::info!("создана анимационная машина: {rel}");
}

/// «Создать карту ввода» (ПКМ по пустому месту браузера): .geim-ассет/// дефолтного содержимого (бывший хардкод действий/осей) в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает окно «Ввод».
pub(crate) fn new_input_map_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая карта ввода";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.geim")
        } else {
            format!("{stem} ({}).geim", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match crate::input_map::InputMapAsset::default_map().to_geim_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::InputMap);
    session.browser.listing = None;
    log::info!("создана карта ввода: {rel}");
}

/// Контекст-меню тайла ассета: избранное, реимпорт, «используется в».
pub(crate) fn asset_context_menu(
    resp: &egui::Response,
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    kind: AssetKind,
) {
    resp.context_menu(|ui| {
        let favorite = session.browser.settings.is_asset_favorite(rel);
        if ui.button(if favorite { "Убрать из избранного" } else { "★ В избранное" }).clicked() {
            session.browser.settings.toggle_asset(rel);
            session.browser.settings.save();
            session.browser.listing = None;
            ui.close();
        }
        if ui.button("Переименовать").clicked() {
            session.browser.rename_file = Some(rel.to_string());
            session.browser.rename_buffer = last_seg(rel).to_string();
            session.browser.edit_focus_pending = true;
            ui.close();
        }
        // Безвозвратное удаление (файл + .meta + .paint): диалог
        // подтверждения применяет confirm_delete. Папки — свои меню
        // (дерево/тайл сетки).
        if kind != AssetKind::Folder
            && ui
                .button("🗑 Удалить")
                .on_hover_text("Безвозвратно удалить файл (+ .meta)")
                .clicked()
        {
            session.browser.delete_pending = Some(vec![(rel.to_string(), false)]);
            ui.close();
        }
        if matches!(
            kind,
            AssetKind::Mesh
                | AssetKind::Texture
                | AssetKind::Sound
                | AssetKind::Skeleton
                | AssetKind::Curve
                | AssetKind::NlaComposition
                | AssetKind::AnimMachine
        ) && ui.button("⟳ Реимпорт").on_hover_text("Перечитать ассет с диска на месте").clicked()
        {
            match world.reimport_asset(rel) {
                Ok(()) => {
                    session.browser.invalidate_asset(rel);
                    ui.close();
                }
                Err(e) => log::warn!("{e}"),
            }
        }
        // Экспорт в нативный формат (этап 16c, воркфлоу Unigine): рядом с
        // source появляются <stem>.gem (+ .gesk при скине) и грузятся в
        // библиотеку. У самого .gem источника — не предлагается.
        if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(rel))
            && ui
                .button("Экспорт в .gem")
                .on_hover_text("Конвертировать меши файла в нативный формат (.gem/.gesk)")
                .clicked()
        {
            export_to_gem(world, session, rel);
            ui.close();
        }
        // Создать инстанс (SG17c): соседний .gsm поверх .gsg —
        // переиспользуемый набор оверрайдов параметров.
        if kind == AssetKind::ShaderGraph
            && ui
                .button("Создать инстанс (.gsm)")
                .on_hover_text("Материал-инстанс: оверрайды параметров поверх графа")
                .clicked()
        {
            new_material_instance(world, session, rel);
            ui.close();
        }
        // Создать материал (43): .gmat с этим шейдером — полный материал
        // (текстура/PBR/параметры), назначаемый объектам и поверхностям.
        if matches!(kind, AssetKind::ShaderGraph | AssetKind::MaterialInstance)
            && ui
                .button("Создать материал (.gmat)")
                .on_hover_text("Материал-ассет: шейдер + текстура + PBR, назначается объектам")
                .clicked()
        {
            new_material_asset(world, session, rel);
            ui.close();
        }
        // Дублировать материал (Unity-семантика): копия .gmat делит шейдер
        // с оригиналом — правки графа видны обоим; независимы значения.
        if kind == AssetKind::Material
            && ui
                .button("Дублировать")
                .on_hover_text("Копия .gmat с тем же шейдером (правки графа общие)")
                .clicked()
        {
            duplicate_material(world, session, rel);
            ui.close();
        }
        // Импорт как сцену (этапы 18b/18c): иерархия glTF → префаб .gesp
        // рядом с source, PBR-факторы материалов — в материалы нод.
        if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(rel))
            && ui
                .button("Импорт как сцену (.gesp)")
                .on_hover_text("Иерархия файла → префаб: ноды с мешами, материалы, спавн из браузера")
                .clicked()
        {
            import_scene_as_prefab(world, session, rel);
            ui.close();
        }
        // Импорт как граф (SG14b): .wgsl из кодогена → соседний .gsg и
        // сразу в редактор графа.
        if kind == AssetKind::ShaderCode
            && ui
                .button("Импорт как граф (.gsg)")
                .on_hover_text("Обратный разбор WGSL кодогена в узловой граф (SG14)")
                .clicked()
        {
            import_wgsl_as_graph(world, session, rel);
            ui.close();
        }
        // Рукописный шейдер (SG16): проверка договора, назначение, внешний
        // редактор. Двойной клик — импорт как граф (экспорты графа).
        if kind == AssetKind::ShaderCode
            && ui
                .button("Проверить")
                .on_hover_text("Валидация рукописного шейдера: класс, бинды, I/O")
                .clicked()
        {
            check_shader_code(world, session, rel);
            ui.close();
        }
        if kind == AssetKind::ShaderCode
            && ui
                .button("Назначить выделенному")
                .on_hover_text("Назначить материалом выделенного объекта (surface/glass)")
                .clicked()
        {
            assign_shader_code_to_selected(world, session, rel, rel);
            ui.close();
        }
        if kind == AssetKind::ShaderCode
            && ui
                .button("Открыть во внешнем редакторе")
                .on_hover_text("Редактировать файл приложением по умолчанию (.wgsl)")
                .clicked()
        {
            open_in_external_editor(rel);
            ui.close();
        }
        if ui.button("🔗 Используется в…").clicked() {
            session.browser.params_open = true;
            ui.close();
        }
        // Стек compute-графов (SG15): .gsg класса Compute заменяет
        // built-in GTAO (порядок стека — правкой .ges).
        if kind == AssetKind::ShaderGraph
            && ui
                .button("В стек compute (AO)")
                .on_hover_text("Добавить .gsg в стек compute-графов сцены (замена built-in GTAO; undo — Ctrl+Z)")
                .clicked()
        {
            session.add_compute_graph(world, rel);
            ui.close();
        }
        // Пост-цепочка (SG7c): .gsg класса Post — в fullscreen-стек сцены.
        if kind == AssetKind::ShaderGraph
            && ui
                .button("В цепочку пост-эффектов")
                .on_hover_text("Добавить .gsg в пост-стек сцены (до тонмапа; undo — Ctrl+Z)")
                .clicked()
        {
            session.add_post_graph(world, rel);
            ui.close();
        }
        if ui.button("Показать в проводнике").clicked() {
            // explorer /select требует канонический вид: без "\\?\…" от canonicalize
            // и с кавычками только вокруг пути (raw_arg) — иначе открывает Документы.
            let abs = std::env::current_dir().unwrap_or_default().join(ROOT).join(rel);
            let path = std::fs::canonicalize(&abs).unwrap_or(abs);
            let mut sel = path.display().to_string();
            if let Some(rest) = sel.strip_prefix(r"\\?\UNC\") {
                sel = format!(r"\\{}", rest);
            } else if let Some(rest) = sel.strip_prefix(r"\\?\") {
                sel = rest.to_string();
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new("explorer")
                    .raw_arg(format!("/select,\"{}\"", sel))
                    .spawn();
            }
            #[cfg(not(windows))]
            {
                let _ = std::process::Command::new("xdg-open").arg(sel).spawn();
            }
            ui.close();
        }
    });
}
