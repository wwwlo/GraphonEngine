//! Материалы и параметры объекта: PickChange/asset_pick_ui, material_section ~255 строк, sg/instance-параметры, скрипты поведения, физика/коллайдеры/джойнты (этап R10: механический вынос без изменения логики).
use super::*;

/// Результат пикера ассета: ничего / снять / выбран файл (rel от корня).
pub(crate) enum PickChange {
    None,
    Clear,
    Assign(String),
}

/// Файлы проекта заданных типов (rel от корня, по алфавиту) — перечень
/// для пикеров инспектора. Обход дерева выполняется, только пока список
/// открыт (закрытый ComboBox не сканирует диск).
pub(crate) fn project_asset_rels(kinds: &[crate::content_browser::AssetKind]) -> Vec<String> {
    use crate::content_browser::walk_files;
    let mut out = Vec::new();
    walk_files(
        std::path::Path::new(crate::content_browser::ROOT),
        "",
        &mut out,
    );
    let mut rels: Vec<String> = out
        .into_iter()
        .filter(|e| kinds.contains(&e.kind))
        .map(|e| e.rel)
        .collect();
    rels.sort();
    rels
}

/// Пикер ассета (44a): ComboBox «(нет)» + файлы проекта заданных типов.
/// Раньше назначение материала/графа было возможно только DnD на вьюпорт.
/// pub(crate): переиспользуется пикерами кривых панели «Частицы» (.gecv).
pub(crate) fn asset_pick_ui(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    kinds: &[crate::content_browser::AssetKind],
    current: Option<&str>,
) -> PickChange {
    asset_pick_ui_labeled(ui, id_salt, kinds, current, current)
}

/// Пикер с короткой подписью выбранного (полный rel — в hover и списке):
/// длинные пути раздували строку пикеров кривых шире узкой панели частиц
/// (ловушка egui-layout-guard 2a — эллипсис середины, как у sg_blackboard).
pub(crate) fn asset_pick_ui_labeled(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    kinds: &[crate::content_browser::AssetKind],
    current: Option<&str>,
    label: Option<&str>,
) -> PickChange {
    let mut change = PickChange::None;
    let combo = egui::ComboBox::from_id_salt(id_salt)
        .selected_text(label.unwrap_or("(нет)"))
        .show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), "(нет)").clicked() {
                change = PickChange::Clear;
            }
            for rel in project_asset_rels(kinds) {
                if ui
                    .selectable_label(current == Some(rel.as_str()), &rel)
                    .clicked()
                {
                    change = PickChange::Assign(rel);
                }
            }
        });
    if let Some(rel) = current {
        combo.response.on_hover_text(rel);
    }
    change
}

/// PBR-строки материала (общие для секции «Материал» и мультиселекта
/// PM5): albedo-пикер, шероховатость, металличность, emissive,
/// пропускание, IOR, шахматка. true — что-то изменено.
/// Ключ библиотеки по rel от корня ассетов («textures/x.png» →
/// «assets/textures/x.png»).
pub(crate) fn texture_key_of(rel: &str) -> String {
    format!("{}/{}", crate::content_browser::ROOT, rel)
}

/// Слой текстуры по ключу: уже загружена — индекс, иначе PNG читается и
/// доливается в свою библиотеку (data — линейная, 44b). 0 — не получилось.
pub(crate) fn ensure_texture_layer(world: &mut World, key: &str, data: bool) -> u32 {
    let loaded = if data {
        world.textures_data.id_of(key)
    } else {
        world.textures.id_of(key)
    };
    if let Some(layer) = loaded {
        return layer;
    }
    let Ok((rgba, w, h, mips)) = crate::texture_import::load_texture_for_library(key) else {
        log::warn!("текстура {key}: файл не читается — слой не назначен");
        return 0;
    };
    let len = if data {
        std::sync::Arc::make_mut(&mut world.textures_data).push_mips(
            key.to_string(),
            &rgba,
            w,
            h,
            &mips,
        )
    } else {
        std::sync::Arc::make_mut(&mut world.textures).push_mips(key.to_string(), &rgba, w, h, &mips)
    };
    log::info!("текстура {key} добавлена в библиотеку (инспектор)");
    len
}

/// Список имён для слотового пикера: файлы PNG проекта + уже загруженные
/// слои, которых в проекте нет (процедурные).
pub(crate) fn texture_slot_items(world: &World) -> Vec<String> {
    let mut items = project_asset_rels(&[crate::content_browser::AssetKind::Texture]);
    let keys: Vec<String> = items.iter().map(|r| texture_key_of(r)).collect();
    // Слой «engine:missing» (резерв libraries) в пикер не попадает —
    // назначается только самим фолбэком потерянных ссылок.
    for l in 1..world.textures.len() as u32 {
        if l == graphon_render::textures::MISSING_TEXTURE_LAYER {
            continue;
        }
        let name = world.textures.name_of(l).to_string();
        if !keys.contains(&name) && !items.contains(&name) {
            items.push(name);
        }
    }
    for l in 1..world.textures_data.len() as u32 {
        if l == graphon_render::textures::MISSING_TEXTURE_LAYER {
            continue;
        }
        let name = world.textures_data.name_of(l).to_string();
        if !keys.contains(&name) && !items.contains(&name) {
            items.push(name);
        }
    }
    items.sort();
    items
}

/// Миниатюра слоя библиотеки текстур (квадрат 36px рядом с пикером слота).
/// Ключ слоя → rel без «assets/»; процедурные ключи превью не имеют.
pub(crate) fn layer_thumb_ui(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    layer: u32,
) {
    if layer == 0 {
        return;
    }
    let key = if (layer as usize) < world.textures.len() {
        world.textures.name_of(layer).to_string()
    } else {
        world
            .textures_data
            .name_of(layer - world.textures.len() as u32)
            .to_string()
    };
    if key.starts_with("procedural:") {
        return;
    }
    let rel = key.strip_prefix("assets/").unwrap_or(&key);
    if let Some(handle) = crate::content_browser::asset_ops::texture_thumb(ui, session, rel) {
        ui.add(egui::Image::new((handle.id(), egui::vec2(36.0, 36.0))));
    }
}

/// Слотовый пикер inline-материала (44d): ComboBox «(нет)» + текстуры
/// проекта; выбор лениво грузит слой. Миниатюра слоя — слева от пикера.
/// true — слой изменён.
pub(crate) fn inline_texture_slot_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    id_salt: egui::Id,
    label: &str,
    layer: &mut u32,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        layer_thumb_ui(ui, world, session, *layer);
        let names = texture_slot_items(world);
        let selected = if *layer == 0 {
            "нет".to_string()
        } else if (*layer as usize) < world.textures.len() {
            world.textures.name_of(*layer).to_string()
        } else {
            world
                .textures_data
                .name_of(*layer - world.textures.len() as u32)
                .to_string()
        };
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                if ui.selectable_label(*layer == 0, "(нет)").clicked() {
                    *layer = 0;
                    changed = true;
                }
                for name in &names {
                    // Выбранным помечается файловый ключ или слой с тем же именем.
                    let is_current = *layer != 0
                        && (world.textures.id_of(name) == Some(*layer)
                            || world.textures_data.id_of(name) == Some(*layer));
                    if ui.selectable_label(is_current, name).clicked() {
                        // data-библиотека — если имя известно только там.
                        let is_data = world.textures.id_of(name).is_none()
                            && world.textures_data.id_of(name).is_some();
                        let key = if name.starts_with("assets/") || name.starts_with("procedural:")
                        {
                            name.clone()
                        } else {
                            texture_key_of(name)
                        };
                        let new_layer = ensure_texture_layer(world, &key, is_data);
                        if new_layer != 0 {
                            *layer = new_layer;
                            changed = true;
                        }
                    }
                }
            });
    });
    changed
}

pub(crate) fn material_pbr_rows_ui(
    ui: &mut egui::Ui,
    mat: &mut graphon_render::snapshot::MaterialSnapshot,
    transparent: &mut bool,
) -> bool {
    let mut dirty = false;
    let mut albedo_srgb = srgb_of(mat.albedo);
    ui.horizontal(|ui| {
        ui.label("Albedo");
        if ui.color_edit_button_srgb(&mut albedo_srgb).changed() {
            dirty = true;
            mat.albedo = lin_of(albedo_srgb);
        }
    });
    dirty |= drag_f32(ui, "Шероховатость", &mut mat.roughness, 0.01);
    dirty |= drag_f32(ui, "Металличность", &mut mat.metalness, 0.01);
    dirty |= drag_f32(ui, "Emissive", &mut mat.emissive_intensity, 0.1);
    dirty |= drag_f32(ui, "Пропускание", &mut mat.transmission, 0.01);
    dirty |= drag_f32(ui, "Сила просвета", &mut mat.sss_gain, 0.01);
    dirty |= drag_f32(ui, "IOR", &mut mat.ior, 0.01);
    dirty |= drag_f32(ui, "Срез альфы", &mut mat.alpha_cutoff, 0.01);
    dirty |= ui.checkbox(&mut mat.checker, "Шахматка").changed();
    dirty |= ui.checkbox(transparent, "Прозрачный (стекло)").changed();
    dirty
}

/// PBR-значения inline-поверхности (без опций поверхности — они в
/// «Параметрах поверхности»): albedo + скаляры + шахматка. Единые decimals.
/// true — что-то изменено.
pub(crate) fn snapshot_pbr_rows_ui(
    ui: &mut egui::Ui,
    mat: &mut graphon_render::snapshot::MaterialSnapshot,
) -> bool {
    let mut dirty = false;
    let mut albedo_srgb = srgb_of(mat.albedo);
    ui.horizontal(|ui| {
        ui.label("Albedo");
        if ui.color_edit_button_srgb(&mut albedo_srgb).changed() {
            dirty = true;
            mat.albedo = lin_of(albedo_srgb);
        }
    });
    dirty |= drag_f32_dec(ui, "Шероховатость", &mut mat.roughness, 0.01);
    dirty |= drag_f32_dec(ui, "Металличность", &mut mat.metalness, 0.01);
    dirty |= drag_f32_dec(ui, "Emissive", &mut mat.emissive_intensity, 0.1);
    dirty |= drag_f32_dec(ui, "Пропускание", &mut mat.transmission, 0.01);
    dirty |= drag_f32_dec(ui, "Сила просвета", &mut mat.sss_gain, 0.01);
    dirty |= drag_f32_dec(ui, "IOR", &mut mat.ior, 0.01);
    dirty |= ui.checkbox(&mut mat.checker, "Шахматка").changed();
    dirty
}

/// Материал выделенной поверхности (41d), инспектор по образцу Unity:
/// пикер материала-ассета, строка «Шейдер:» с кнопкой «Открыть», фолдаут
/// «Параметры поверхности» (тип/срез альфы/тесселяция), фолдаут «Свойства
/// шейдера» (параметры графа/инстанса рисует вызывающий), фолдаут
/// «Встроенный PBR» (гейт: граф не назначен). Без оверрайда правится
/// сидировка материалом объекта — первая правка материализует оверрайд.
/// Заголовок-секция рисует вызывающий.
/// Рабочая копия материала-ассета для секции: (rel, .gmat) из реестра мира.
fn working_asset_of(
    world: &World,
    uid: u64,
) -> Option<(String, crate::graphon_material::GraphonMaterial)> {
    world
        .material_paths
        .get(&uid)
        .cloned()
        .and_then(|rel| world.materials.get(&uid).cloned().map(|m| (rel, m)))
}

/// Конвертация встроенного материала поверхности в общий ассет .gmat
/// (Unity: материал всегда ассет): PBR-факторы, слоты карт (слои
/// библиотеки → пути), шейдер (uid → путь), sg_params и custom_params
/// переезжают в ассет; assign_surface_material заменяет SurfaceMat —
/// per-object значения очищаются, правки начинают распространяться всем
/// пользователям материала. Файл — assets/materials/<имя объекта>.gmat.
/// Возвращает rel ("" — не создан; правки кадра при этом теряются —
/// правка и клик в один кадр редкость).
fn create_material_from_surface(
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    si: u32,
    sm: &crate::world::SurfaceMat,
) -> String {
    use crate::content_browser::asset_ops::write_material_asset;
    use crate::graphon_material::GraphonMaterial;
    use crate::scene::GesRef;
    use graphon_render::textures::{MISSING_TEXTURE_LAYER, TextureLibrary};

    let stem = {
        let name = world.instances[idx].name.trim();
        let raw = if name.is_empty() { "Материал" } else { name };
        let s = crate::gem_convert::sanitize_file_part(raw);
        if s.is_empty() {
            "Материал".to_string()
        } else {
            s
        }
    };
    let mut mat = GraphonMaterial::new(&stem);
    mat.albedo = [sm.material.albedo.x, sm.material.albedo.y, sm.material.albedo.z];
    mat.roughness = sm.material.roughness;
    mat.metalness = sm.material.metalness;
    mat.emissive = sm.material.emissive_intensity;
    mat.checker = sm.material.checker;
    mat.transmission = sm.material.transmission;
    mat.sss_gain = sm.material.sss_gain;
    mat.ior = sm.material.ior;
    mat.alpha_cutoff = sm.material.alpha_cutoff;
    mat.forward = sm.material.forward;
    mat.alpha_hashed = sm.material.alpha_hashed;
    mat.transparent = sm.transparent;
    // Слот карты: слой библиотеки → путь (0 — белый «нет», 1 — missing;
    // процедурные/служебные ключи не файловые — в ассет не едут).
    let tex_ref = |lib: &TextureLibrary, layer: u32| -> Option<GesRef> {
        if layer <= MISSING_TEXTURE_LAYER {
            return None;
        }
        let path = lib.name_of_layer(layer)?;
        if path.starts_with("engine:") || path.starts_with("procedural:") {
            return None;
        }
        Some(GesRef {
            uid: world.assets.uid_of(path).unwrap_or(0),
            path: path.to_string(),
        })
    };
    mat.texture = tex_ref(&world.textures, sm.material.texture);
    mat.texture_normal = tex_ref(&world.textures_data, sm.material.texture_normal);
    mat.texture_mr = tex_ref(&world.textures_data, sm.material.texture_mr);
    mat.texture_emissive = tex_ref(&world.textures, sm.material.texture_emissive);
    // Шейдер (raw .gsg на поверхности): uid → путь реестра.
    if sm.material.shader != 0 {
        match world.assets.path_of(sm.material.shader) {
            Some(path) => {
                mat.shader = Some(GesRef {
                    uid: sm.material.shader,
                    path: path.to_string(),
                })
            }
            None => log::warn!(
                "конвертация: шейдер uid {} не в реестре — материал без графа",
                sm.material.shader
            ),
        }
    }
    mat.sg_params = sm.sg_params.clone();
    mat.custom_params = sm.material_params.clone();
    let rel = write_material_asset(world, session, "materials", &stem, mat);
    if rel.is_empty() {
        return rel;
    }
    let uid = world
        .material_paths
        .iter()
        .find(|(_, r)| r.as_str() == rel)
        .map(|(u, _)| *u)
        .unwrap_or(0);
    if uid == 0 {
        log::warn!("конвертация: {rel} записан, но не прогрузился");
        return String::new();
    }
    // assign_surface_material заменяет SurfaceMat: sg_params/material_params
    // поверхности очищаются — значения теперь живут в ассете.
    session.assign_surface_material(world, idx, si, uid);
    rel
}

pub(crate) fn material_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    edits: &mut ObjectEdits,
) {
    // Поверхность всегда выбрана (41d): PBR-строки и «Граф» правят её
    // оверрайд (или сидировку, пока оверрайда нет).
    if let Some((si, mut sm)) = edits.surface.clone() {
        // Материал-ассет (43): назначен — секция правит ассет (обновляются
        // все пользователи материала); PBR-строки inline скрыты.
        let mut removed = false;
        // Рабочая копия ассета: фолдауты правят её, запись на диск — один
        // цикл в конце (save_material_asset: диск → мир → undo).
        let mut working_asset: Option<(String, crate::graphon_material::GraphonMaterial)> =
            if sm.material_asset != 0 {
                working_asset_of(world, sm.material_asset)
            } else {
                None
            };
        if sm.material_asset != 0 {
            if working_asset.is_none() {
                // Ассет потерян (файл удалён/не читается): без этой строки
                // секция пуста — снять ссылку и переназначить нечем, объект
                // рисуется маджентой (extract, потерянный .gmat).
                let what = if sm.material_asset == crate::world::MISSING_MATERIAL_UID {
                    "Материал потерян: файл удалён или не читается".to_string()
                } else {
                    format!(
                        "Материал потерян (uid {}): файл удалён или не читается",
                        sm.material_asset
                    )
                };
                ui.colored_label(ui.visuals().error_fg_color, what);
                ui.horizontal(|ui| {
                    ui.label("Материал:");
                    if ui.button("Снять материал").clicked() {
                        session.assign_surface_material(world, idx, si, 0);
                        removed = true;
                    }
                });
            } else {
                let materials = [crate::content_browser::AssetKind::Material];
                ui.horizontal(|ui| {
                    ui.label("Материал:");
                    match asset_pick_ui(
                        ui,
                        egui::Id::new(("surf_mat_pick", si)),
                        &materials,
                        working_asset.as_ref().map(|(rel, _)| rel.as_str()),
                    ) {
                        PickChange::Assign(p) => match world.load_material_asset(&p) {
                            Ok(uid) => {
                                session.assign_surface_material(world, idx, si, uid);
                                removed = true;
                            }
                            Err(e) => log::warn!("материал «{p}»: {e}"),
                        },
                        PickChange::Clear => {
                            session.assign_surface_material(world, idx, si, 0);
                            removed = true;
                        }
                        PickChange::None => {}
                    }
                    if ui
                        .small_button("Снять материал")
                        .on_hover_text("Вернуть материал объекта")
                        .clicked()
                    {
                        session.assign_surface_material(world, idx, si, 0);
                        removed = true;
                    }
                });
            }
        } else {
            // Пикер материала (44a): назначить .gmat поверхности прямо из
            // инспектора; ассетная ветка отрисуется со следующего кадра.
            let mut assigned = false;
            let mut convert = false;
            ui.horizontal(|ui| {
                ui.label("Материал:");
                let materials = [crate::content_browser::AssetKind::Material];
                if let PickChange::Assign(p) =
                    asset_pick_ui(ui, egui::Id::new(("surf_mat_pick", si)), &materials, None)
                {
                    match world.load_material_asset(&p) {
                        Ok(uid) => {
                            session.assign_surface_material(world, idx, si, uid);
                            assigned = true;
                        }
                        Err(e) => log::warn!("материал «{p}»: {e}"),
                    }
                }
                // Конвертация inline → ассет (Unity: материал всегда ассет):
                // текущие значения поверхности становятся общим .gmat.
                if ui
                    .small_button("Создать материал")
                    .on_hover_text(
                        "Сделать общий ассет .gmat из встроенных значений поверхности — \
                         правки будут применяться ко всем объектам с этим материалом",
                    )
                    .clicked()
                {
                    convert = true;
                }
            });
            if convert {
                let rel = create_material_from_surface(world, session, idx, si, &sm);
                if !rel.is_empty() {
                    // Ассет назначен — перечитаем поверхность из мира
                    // (assign заменил оверрайд), кадр без правок.
                    if let Some(slot) = world.instances.get(idx) {
                        match slot.instance.surface_mats.get(&si) {
                            Some(updated) => sm = updated.clone(),
                            None => edits.surface = None,
                        }
                    }
                    edits.dirty_surface = false;
                    if let Some((_, sm_slot)) = edits.surface.as_mut() {
                        *sm_slot = sm;
                    }
                    return;
                }
            }
            if assigned {
                if let Some(slot) = world.instances.get(idx) {
                    match slot.instance.surface_mats.get(&si) {
                        Some(updated) => sm = updated.clone(),
                        None => edits.surface = None,
                    }
                }
                edits.dirty_surface = false;
                if let Some((_, sm_slot)) = edits.surface.as_mut() {
                    *sm_slot = sm;
                }
                return;
            }
        }
        // ── Строка «Шейдер:» (Shader у Unity — вверху секции) ──
        // .gmat: пикер (Unity Shader dropdown) — «(нет)» = встроенный PBR;
        // смена сохраняется сразу (все пользователи материала обновляются;
        // sg_params переносятся по совпадению имён — fill_param_rows читает
        // оверрайды только по именам параметров нового графа). Inline: пикер
        // .gsg/.gsm/.wgsl, назначенному — путь + «Открыть» + «Снять граф».
        // asset_shader — гейт мёртвых строк .gmat: при назначенном графе
        // его PBR/карты/тесс рендер не читает (renderer_encode.rs:195,
        // frame_data.rs:977); живые только тип и срез альфы (cutout графа
        // идёт через sg_alpha, mesh.wgsl:258).
        let mut asset_shader = if sm.material_asset != 0 {
            world
                .resolve_material_asset(sm.material_asset)
                .map(|r| r.shader)
                .unwrap_or(0)
        } else {
            0
        };
        let mut asset_dirty = false;
        if working_asset.is_some() {
            // Путь шейдера — из рабочей копии (правда ассета), не из
            // resolve: только что выбранный граф виден в этом же кадре.
            let current = working_asset
                .as_ref()
                .and_then(|(_, m)| m.shader.as_ref().map(|g| g.path.clone()));
            let mut picked: Option<Option<String>> = None;
            ui.horizontal(|ui| {
                ui.label("Шейдер:");
                let shaders = [
                    crate::content_browser::AssetKind::ShaderGraph,
                    crate::content_browser::AssetKind::MaterialInstance,
                    crate::content_browser::AssetKind::ShaderCode,
                ];
                let label = current
                    .as_deref()
                    .map(|p| crate::sg_blackboard::clip_middle(p, 42));
                match asset_pick_ui_labeled(
                    ui,
                    egui::Id::new(("mat_shader_pick", si)),
                    &shaders,
                    current.as_deref(),
                    label.as_deref(),
                ) {
                    PickChange::Assign(p) => picked = Some(Some(p)),
                    PickChange::Clear => picked = Some(None),
                    PickChange::None => {}
                }
                if let Some(path) = &current {
                    open_shader_button_ui(ui, session, path);
                } else {
                    ui.weak("нет (встроенный PBR)")
                        .on_hover_text("шейдер не назначен — материал рисует встроенный PBR-путь");
                }
            });
            if let Some(new_shader) = picked {
                // Структурная смена (Unity Rebind): сохранить сразу, чтобы
                // гейты ниже и resolve видели новый граф в этом же кадре.
                if let Some((rel, mut working)) = working_asset.take() {
                    working.shader = new_shader.map(|path| crate::scene::GesRef { uid: 0, path });
                    save_material_asset(world, session, &rel, working);
                    working_asset = working_asset_of(world, sm.material_asset);
                    asset_shader = world
                        .resolve_material_asset(sm.material_asset)
                        .map(|r| r.shader)
                        .unwrap_or(0);
                }
            }
        } else {
            let mut graph_assigned = false;
            ui.horizontal(|ui| {
                ui.label("Шейдер:");
                let shaders = [
                    crate::content_browser::AssetKind::ShaderGraph,
                    crate::content_browser::AssetKind::MaterialInstance,
                    crate::content_browser::AssetKind::ShaderCode,
                ];
                if sm.material.shader == 0 {
                    match asset_pick_ui(ui, egui::Id::new(("surf_shader_pick", si)), &shaders, None)
                    {
                        PickChange::Assign(rel) => match world.load_shader_any(&rel) {
                            Ok(uid) => {
                                session.assign_surface_shader(world, idx, si, uid);
                                graph_assigned = true;
                            }
                            Err(e) => log::warn!("шейдер «{rel}»: {e}"),
                        },
                        PickChange::Clear => {}
                        PickChange::None => {}
                    }
                    ui.label("нет (встроенный PBR)").on_hover_text(
                        "шейдер не назначен — поверхность рисует встроенный PBR-путь",
                    );
                } else {
                    let path = world
                        .assets
                        .path_of(sm.material.shader)
                        .unwrap_or("<не в реестре>")
                        .to_string();
                    ui.label(path.clone());
                    open_shader_button_ui(ui, session, &path);
                    if ui
                        .small_button("Снять граф")
                        .on_hover_text("Вернуть материал объекта")
                        .clicked()
                    {
                        session.assign_surface_shader(world, idx, si, 0);
                        removed = true;
                    }
                }
            });
            if graph_assigned {
                // Шейдер перечитан из мира — обновим копию кадра.
                if let Some(slot) = world.instances.get(idx) {
                    match slot.instance.surface_mats.get(&si) {
                        Some(updated) => sm = updated.clone(),
                        None => edits.surface = None,
                    }
                }
                edits.dirty_surface = false;
                if let Some((_, sm_slot)) = edits.surface.as_mut() {
                    *sm_slot = sm;
                }
                return;
            }
        }
        // ── Свойства шейдера (Exposed Properties у Unity): сразу под
        // шапкой, как в окне материала (material_body_ui) — слито с
        // пикером, отдельной секции нет. Активный шейдер — резолвнутый
        // из назначенного .gmat или inline поверхности.
        let active_shader = if sm.material_asset != 0 {
            asset_shader
        } else {
            sm.material.shader
        };
        // Класс графа против прозрачности поверхности: extract молча роняет
        // такой граф (graph_applies — kind есть, вариант не собирается) —
        // предупреждаем здесь, а не молча. Те же входы, что у extract:
        // объектная прозрачность || прозрачность ассета (или поверхности).
        if active_shader != 0 {
            let inst_transparent = world
                .instances
                .get(idx)
                .map(|s| s.instance.transparent)
                .unwrap_or(false);
            let eff_transparent = if sm.material_asset != 0 {
                world
                    .resolve_material_asset(sm.material_asset)
                    .map(|a| a.transparent)
                    .unwrap_or(false)
            } else {
                sm.transparent
            };
            if let Some(kind) = world.shader_kind_of(active_shader) {
                if !world.graph_applies(active_shader, inst_transparent || eff_transparent) {
                    ui.colored_label(
                        crate::sg_blackboard::WARN_ORANGE,
                        format!(
                            "Граф не применяется: класс {kind:?} не подходит под прозрачность поверхности — объект рисуется встроенным PBR (смените «Тип» или граф)"
                        ),
                    )
                    .on_hover_text(
                        "Рендер игнорирует граф, чей класс не совпадает с веткой прозрачности: Surface — непрозрачный, Glass — прозрачный. Раньше это молча давало встроенный PBR.",
                    );
                }
            }
        }
        if !object_graph_params_live(world, session, active_shader).is_empty() {
            ui.separator();
            sg_params_section(
                ui,
                world,
                session,
                &mut sm,
                &mut edits.dirty_surface,
                active_shader,
            );
            // Параметры инстанса (SG17c): назначен .gsm — подписью ниже.
            if world.material_instances.contains_key(&active_shader) {
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Инстанс (.gsm)").weak());
                instance_params_section(ui, world, session, active_shader);
            }
        }
        // ── ▾ Параметры поверхности (Surface Options у Unity) ──
        // .gmat правит ассет (рабочая копия), inline — оверрайд поверхности.
        // Тесселяция глушится при назначенном графе: рендер тесселирует
        // только встроенный PBR-путь (frame_data.rs:977/787).
        if let Some((_, working)) = working_asset.as_mut() {
            section_ui(
                ui,
                "mat_surface_opts",
                "Параметры поверхности",
                |ui| {
                    asset_dirty |= surface_type_row_ui(ui, &mut working.transparent);
                    asset_dirty |= alpha_clip_rows_ui(ui, &mut working.alpha_cutoff);
                    asset_dirty |= super::object::render_path_rows_ui(
                        ui,
                        &mut working.forward,
                        &mut working.alpha_hashed,
                        working.alpha_cutoff > 0.0,
                    );
                    if asset_shader != 0 {
                        ui.weak("Тесселяция недоступна: назначен шейдер-граф");
                    } else {
                        asset_dirty |= tess_rows_ui(ui, &mut working.tess);
                    }
                },
            );
        } else {
            section_ui(
                ui,
                "mat_surface_opts",
                "Параметры поверхности",
                |ui| {
                    let mut dirty = surface_type_row_ui(ui, &mut sm.transparent);
                    dirty |= alpha_clip_rows_ui(ui, &mut sm.material.alpha_cutoff);
                    dirty |= super::object::render_path_rows_ui(
                        ui,
                        &mut sm.material.forward,
                        &mut sm.material.alpha_hashed,
                        sm.material.alpha_cutoff > 0.0,
                    );
                    if sm.material.shader != 0 {
                        // Рендер тесселирует только встроенный PBR-путь
                        // (frame_data.rs:977/787) — блок не рисуем, пометка вместо.
                        ui.weak("Тесселяция недоступна: назначен шейдер-граф");
                    } else {
                        dirty |= tess_rows_ui(ui, &mut sm.material.tess);
                    }
                    if dirty {
                        edits.dirty_surface = true;
                    }
                },
            );
        }
        // ── ▾ Карты и PBR материала (.gmat, гейт: у ассета нет шейдера) ──
        // При назначенном графе PBR/карты/высота ассета мёртвы (как у inline,
        // renderer_encode.rs:195) — не рисуем, чтобы не править игнорируемое.
        if let Some((_, working)) = working_asset.as_mut().filter(|_| asset_shader == 0) {
            // Правки рабочей копии ассета внутри фолдаута; запись — одним
            // циклом ниже (save_material_asset сам сравнивает с диском).
            section_ui(
                ui,
                "mat_asset_pbr",
                "Карты и PBR материала",
                |ui| {
                    asset_dirty |= gmat_texture_rows_ui(ui, world, session, working);
                    asset_dirty |= gmat_pbr_rows_ui(ui, working);
                },
            );
        }
        // ── ▾ Встроенный PBR (inline, гейт: граф не назначен) ──
        // При назначенном графе inline-PBR мёртв (renderer_encode.rs:195) —
        // не рисуем, чтобы не править игнорируемое. Гейт по material_asset,
        // не по working_asset: после take() в цикле сохранения копия пуста,
        // но .gmat-ветка этот блок не должна рисовать никогда.
        if sm.material_asset == 0 && sm.material.shader == 0 {
            section_ui(ui, "mat_builtin_pbr", "Встроенный PBR", |ui| {
                let mut dirty = snapshot_pbr_rows_ui(ui, &mut sm.material);
                // Слоты текстур (44d): альбедо/emissive — цветная библиотека,
                // normal/MR — линейная data; слой 0 — «нет».
                dirty |= inline_texture_slot_ui(
                    ui,
                    world,
                    session,
                    egui::Id::new(("surf_inline_albedo", si)),
                    "Карта альбедо:",
                    &mut sm.material.texture,
                );
                dirty |= inline_texture_slot_ui(
                    ui,
                    world,
                    session,
                    egui::Id::new(("surf_inline_normal", si)),
                    "Карта нормалей:",
                    &mut sm.material.texture_normal,
                );
                dirty |= inline_texture_slot_ui(
                    ui,
                    world,
                    session,
                    egui::Id::new(("surf_inline_mr", si)),
                    "Карта металл-шерох.:",
                    &mut sm.material.texture_mr,
                );
                dirty |= inline_texture_slot_ui(
                    ui,
                    world,
                    session,
                    egui::Id::new(("surf_inline_emissive", si)),
                    "Карта emissive:",
                    &mut sm.material.texture_emissive,
                );
                if dirty {
                    edits.dirty_surface = true;
                }
            });
        }
        // Значения материального набора (42d) по назначенному .gmat (43):
        // фолбэк строки — material_params ассета.
        let asset_fallback = if sm.material_asset != 0 {
            world
                .resolve_material_asset(sm.material_asset)
                .map(|a| a.material_params)
                .unwrap_or_default()
        } else {
            Default::default()
        };
        // Кастомные параметры поверхности (42c): значения per-surface,
        // без оверрайда — дефолты layout'а «Мир → Кастомные параметры».
        if !world.custom_params.surface.is_empty() {
            ui.separator();
            ui.small("Кастомные параметры поверхности");
            let mut values = edits
                .surface_params
                .clone()
                .map(|(_, m)| m)
                .unwrap_or_default();
            let dirty = custom_value_rows_ui(
                ui,
                &world.custom_params.surface,
                &mut values,
                &BTreeMap::new(),
            );
            if dirty || ui.small_button("Сбросить параметры").clicked() {
                edits.surface_params = Some((si, values));
                edits.dirty_surface_params = true;
            }
        }
        // Значения материального набора (42d). Чистый Unity: назначен
        // .gmat — значения пишутся в custom_params ассета (все пользователи
        // обновляются); inline — оверрайд поверхности.
        if !world.custom_params.material.is_empty() {
            ui.separator();
            ui.small("Кастомные параметры материала");
            if let Some((_, working)) = working_asset.as_mut() {
                if custom_value_rows_ui(
                    ui,
                    &world.custom_params.material,
                    &mut working.custom_params,
                    &asset_fallback,
                ) {
                    asset_dirty = true;
                }
                if ui.small_button("Сбросить параметры материала").clicked() {
                    working.custom_params.clear();
                    asset_dirty = true;
                }
            } else {
                if custom_value_rows_ui(
                    ui,
                    &world.custom_params.material,
                    &mut sm.material_params,
                    &asset_fallback,
                ) {
                    edits.dirty_surface = true;
                }
                if ui.small_button("Сбросить параметры материала").clicked() {
                    sm.material_params.clear();
                    edits.dirty_surface = true;
                }
            }
            // Миграция: per-surface значения поверх ассета больше не
            // редактируются построчно — снять можно только здесь.
            if sm.material_asset != 0 && !sm.material_params.is_empty() {
                ui.horizontal(|ui| {
                    ui.weak("Локальные оверрайды материала");
                    if ui
                        .small_button("снять")
                        .on_hover_text(
                            "Старые per-object значения: объект снова следует общему материалу",
                        )
                        .clicked()
                    {
                        sm.material_params.clear();
                        edits.dirty_surface = true;
                    }
                });
            }
        }
        // Единый цикл записи ассета за кадр (поверхностные опции, PBR-строки,
        // кастомные параметры): save_material_asset сам сравнивает с диском.
        if asset_dirty {
            if let Some((rel, working)) = working_asset.take() {
                save_material_asset(world, session, &rel, working);
            }
        }
        // Снимок кадра обновляется из мира: «Снять» мог убрать оверрайд.
        if removed {
            if let Some(slot) = world.instances.get(idx) {
                if slot.instance.surface_mats.get(&si).is_none() {
                    edits.surface = None;
                }
            }
            edits.dirty_surface = false;
        } else if let Some((_, sm_slot)) = edits.surface.as_mut() {
            *sm_slot = sm;
        }
    }
}

/// Кнопка «Открыть» назначенного шейдера в панели шейдер-графа.
/// `rel` — путь ассета из реестра (world.assets.path_of).
pub(crate) fn open_shader_button_ui(ui: &mut egui::Ui, session: &mut EditorSession, rel: &str) {
    if rel == "<не в реестре>" {
        return;
    }
    if ui
        .small_button("Открыть")
        .on_hover_text("Открыть в панели шейдер-графа")
        .clicked()
    {
        session.shader_editing = Some(rel.to_string());
        session.shader_editor_open = true;
    }
}

/// Список параметров назначенного шейдера (нет шейдера или uid вне
/// реестра — пусто). Материал-инстанс (SG17b) — параметры его корневого
/// графа. Общий для гейта заголовка и самих секций.
/// Параметры графа объекта с живой правкой (SG22h): если в панели
/// шейдер-графа открыт ТОТ ЖЕ ассет — список берётся из рабочей копии
/// (Blackboard), а не из сохранённого реестра мира — новые параметры
/// видны в свойствах объекта до Ctrl+S (как свойства материала в Unity
/// после правки графа). Инстанс-режим панели (.gsm) не считается: снarl
/// там держит родительский граф, таблицу оверрайдов правит сам .gsm.
pub(crate) fn object_graph_params_live(
    world: &World,
    session: &EditorSession,
    shader: u64,
) -> Vec<graphon_render::shader_graph::SgParam> {
    let panel = &session.shader_panel;
    if panel.instance_loaded.is_none() {
        if let Some(rel) = panel.loaded.as_deref() {
            if !rel.is_empty() && world.shader_uid_of(rel) == Some(shader) {
                // Рабочая копия панели поверх реестра (SG22h): правки
                // существующих параметров видны до Ctrl+S, новые —
                // дописываются в конец списка реестра.
                let mut merged = object_graph_params(world, shader);
                for p in &panel.params {
                    match merged.iter_mut().find(|m| m.name == p.name) {
                        Some(m) => *m = p.clone(),
                        None => merged.push(p.clone()),
                    }
                }
                return merged;
            }
        }
    }
    object_graph_params(world, shader)
}

pub(crate) fn object_graph_params(
    world: &World,
    shader: u64,
) -> Vec<graphon_render::shader_graph::SgParam> {
    if shader == 0 {
        return Vec::new();
    }
    // «Внутренние» параметры (exposed = false) в оверрайды не пробрасываются.
    let filter = |g: &graphon_render::shader_graph::ShaderGraph| {
        g.params.iter().filter(|p| p.exposed).cloned().collect()
    };
    if let Some(r) = world.resolve_material(shader) {
        return world
            .shader_graphs
            .get(&r.root_uid)
            .map(filter)
            .unwrap_or_default();
    }
    world
        .shader_graphs
        .get(&shader)
        .map(filter)
        .unwrap_or_default()
}

/// Миниатюра текстурного значения параметра графа (квадрат 40px, кэш
/// браузера). Пустой путь и процедурные ключи превью не имеют.
pub(crate) fn sg_texture_thumb_ui(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    t: &graphon_render::shader_graph::SgTexture,
) {
    if t.path.is_empty() || t.path.starts_with("procedural:") {
        return;
    }
    let rel = t.path.strip_prefix("assets/").unwrap_or(&t.path);
    if let Some(handle) = crate::content_browser::asset_ops::texture_thumb(ui, session, rel) {
        ui.add(egui::Image::new((handle.id(), egui::vec2(40.0, 40.0))));
    }
}

/// Параметры назначенного графа (SG9): виджеты поверх дефолтов ассета.
/// Переопределённое помечено «•», кнопка сброса убирает оверрайд.
/// Заголовок-секция рисует вызывающий (с гейтом по object_graph_params).
/// Шейдер передаёт вызывающий — разрешённый из назначенного .gmat или
/// inline (44a): гейт заголовка и тело должны видеть один и тот же uid,
/// иначе при .gmat заголовок есть, а строк нет.
/// Строки массива-параметра (42f) в редакторах оверрайдов: элементы
/// `[j]` — скалярные оверрайды с ключами «name[j]» (формат .gsm/.gmat
/// не меняется); фолбэк — array_defaults параметра. • — оверрайд элемента,
/// «сброс» убирает. true — изменено.
fn array_override_rows_ui(
    ui: &mut egui::Ui,
    p: &graphon_render::shader_graph::SgParam,
    overrides: &mut BTreeMap<String, SgParamValue>,
) -> bool {
    use graphon_render::shader_graph::SgParamValue;
    let Some(n) = p.count else { return false };
    let mut dirty = false;
    ui.horizontal(|ui| {
        let any = (0..n as usize).any(|j| overrides.contains_key(&format!("{}[{}]", p.name, j)));
        ui.monospace(egui::RichText::new(if any { "•" } else { " " }).small());
        ui.label(format!("{} [массив ×{n}]", p.name));
    });
    for j in 0..n as usize {
        let key = format!("{}[{}]", p.name, j);
        let overridden = overrides.contains_key(&key);
        let mut v = overrides
            .get(&key)
            .and_then(|v| match v {
                SgParamValue::Scalar(x) => Some(*x),
                _ => None,
            })
            .or_else(|| p.array_defaults.get(j).copied())
            .unwrap_or(0.0);
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
            ui.label(format!("[{j}]"));
            if ui.add(egui::DragValue::new(&mut v).speed(0.05)).changed() {
                overrides.insert(key.clone(), SgParamValue::Scalar(v));
                dirty = true;
            }
            if overridden && ui.small_button("сброс").clicked() {
                overrides.remove(&key);
                dirty = true;
            }
        });
    }
    dirty
}

/// Свойства шейдера (Exposed Properties у Unity). Работает с рабочей
/// копией поверхности вызывающего (material_section): inline-правки
/// отмечаются `dirty_surface` и доезжают до edits.surface финальным
/// синком секции; .gmat-ветка пишет в ассет сразу (все пользователи
/// обновляются). Порядок раскладки — сразу под строкой «Шейдер:»,
/// как в окне материала (material_body_ui).
pub(crate) fn sg_params_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    sm: &mut crate::world::SurfaceMat,
    dirty_surface: &mut bool,
    shader: u64,
) {
    use graphon_render::shader_graph::SgParamValue;
    let graph_params = object_graph_params_live(world, session, shader);
    if graph_params.is_empty() {
        return;
    }
    // Чистый Unity (общие материалы): назначен .gmat — правки пишутся в
    // sg_params ассета (asset_rows ниже), все пользователи обновляются.
    if sm.material_asset != 0 {
        let uid = sm.material_asset;
        sg_params_asset_rows_ui(
            ui,
            world,
            session,
            sm,
            dirty_surface,
            shader,
            uid,
            &graph_params,
        );
        return;
    }
    // Оверрайды пишутся поверхности (41d): без оверрайда — сидировка,
    // apply материализует её вместе со значениями. Inline — единственный
    // адрес значений (общего ассета нет, как MPB у Unity).
    // Фолбэк строки: у инстанса — мердж цепочки (SG17b), у обычного графа —
    // дефолты (пустая карта).
    let fallbacks = world
        .effective_material(shader, &std::collections::BTreeMap::new())
        .1;
    let tex_names: Vec<String> = world.texture_names();
    for p in &graph_params {
        let overridden = sm.sg_params.contains_key(&p.name);
        let mut value = sm
            .sg_params
            .get(&p.name)
            .cloned()
            .or_else(|| fallbacks.get(&p.name).cloned())
            .unwrap_or_else(|| p.default.clone());
        if let Some(_n) = p.count {
            // Массив (42f): элементы — скалярные оверрайды name[j].
            if array_override_rows_ui(ui, p, &mut sm.sg_params) {
                *dirty_surface = true;
            }
            continue;
        }
        let mut edit: Option<SgParamValue> = None;
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
            // Описание параметра (hints Godot-стиля) — подсказкой на имени.
            let name_resp = ui.label(&p.name);
            if let Some(d) = &p.desc {
                name_resp.on_hover_text(d);
            }
            if let SgParamValue::Texture(t) = &value {
                sg_texture_thumb_ui(ui, session, t);
            }
            // SG22b: общий редактор значений (все типы + слайдер).
            if crate::sg_blackboard::param_value_ui(
                ui,
                egui::Id::new("sg_param").with(&p.name),
                &mut value,
                &tex_names,
                p.range,
                false,
                p.options.as_deref(),
                true,
            ) {
                edit = Some(value.clone());
            }
            if overridden && ui.small_button("сброс").clicked() {
                reset = true;
            }
        });
        // Трансформ UV текстурного параметра (Tiling/Offset Unity) —
        // строками под полем; оверрайд пишется как и правка значения.
        if let SgParamValue::Texture(t) = &mut value {
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    if crate::sg_blackboard::texture_transform_ui(
                        ui,
                        egui::Id::new("sg_param_tr").with(&p.name),
                        t,
                    ) {
                        edit = Some(SgParamValue::Texture(t.clone()));
                    }
                });
            });
        }
        if let Some(v) = edit {
            sm.sg_params.insert(p.name.clone(), v);
            *dirty_surface = true;
        }
        if reset {
            sm.sg_params.remove(&p.name);
            *dirty_surface = true;
        }
    }
}

/// Свойства шейдера при назначенном .gmat (Unity-модель общих материалов):
/// правка значения на одном объекте пишется в sg_params АССЕТА —
/// все пользователи материала обновляются (рабочая копия → один цикл
/// записи save_material_asset в конце кадра). Фолбэк строки: дефолты
/// графа < мердж цепочки .gsm < sg_params ассета. «•» — явное значение в
/// ассете, «сброс» возвращает дефолт. Оверрайды поверхности здесь больше
/// не редактируются — старые (сцены до Unity-модели) мержатся поверх
/// ассета и снимаются строкой «Локальные оверрайды» внизу.
fn sg_params_asset_rows_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    sm: &mut crate::world::SurfaceMat,
    dirty_surface: &mut bool,
    shader: u64,
    uid: u64,
    graph_params: &[graphon_render::shader_graph::SgParam],
) {
    use graphon_render::shader_graph::SgParamValue;
    let Some((rel, mut working)) = working_asset_of(world, uid) else {
        // Ассет потерян — material_section показывает «Материал потерян».
        return;
    };
    let mut fallbacks = world
        .effective_material(shader, &std::collections::BTreeMap::new())
        .1;
    for (k, v) in working.sg_params.clone() {
        fallbacks.insert(k, v);
    }
    let tex_names: Vec<String> = world.texture_names();
    let mut dirty = false;
    for p in graph_params {
        let overridden = working.sg_params.contains_key(&p.name);
        // Keyword форсит true на резолве — редактор значения бессилен;
        // показываем задизейбленный флажок и тег (список Keywords — в окне
        // материала, двойной клик по .gmat).
        let keyworded = p.is_static
            && working.keywords.contains(&p.name)
            && matches!(p.default, SgParamValue::Bool(_));
        let mut value = working
            .sg_params
            .get(&p.name)
            .cloned()
            .or_else(|| fallbacks.get(&p.name).cloned())
            .unwrap_or_else(|| p.default.clone());
        if let Some(_n) = p.count {
            // Массив (42f): элементы — скалярные значения «name[j]» в ассете.
            if array_override_rows_ui(ui, p, &mut working.sg_params) {
                dirty = true;
            }
            continue;
        }
        let mut edit: Option<SgParamValue> = None;
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
            let name_resp = ui.label(&p.name);
            if let Some(d) = &p.desc {
                name_resp.on_hover_text(d);
            }
            if let SgParamValue::Texture(t) = &value {
                sg_texture_thumb_ui(ui, session, t);
            }
            // SG22b: общий редактор значений (все типы + слайдер).
            if keyworded {
                let mut on = true;
                ui.add_enabled(false, egui::Checkbox::without_text(&mut on))
                    .on_hover_text(
                        "Включён keyword’ом материала: значение форсится в true при резолве. Список Keywords — в окне материала (двойной клик по .gmat).",
                    );
                ui.weak("keyword");
            } else if crate::sg_blackboard::param_value_ui(
                ui,
                egui::Id::new("sg_param_asset").with(&p.name),
                &mut value,
                &tex_names,
                p.range,
                false,
                p.options.as_deref(),
                true,
            ) {
                edit = Some(value.clone());
            }
            if overridden && !keyworded && ui.small_button("сброс").clicked() {
                reset = true;
            }
        });
        // Трансформ UV текстурного параметра (Tiling/Offset Unity) — тоже
        // в sg_params ассета.
        if let SgParamValue::Texture(t) = &mut value {
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    if crate::sg_blackboard::texture_transform_ui(
                        ui,
                        egui::Id::new("sg_param_asset_tr").with(&p.name),
                        t,
                    ) {
                        edit = Some(SgParamValue::Texture(t.clone()));
                    }
                });
            });
        }
        if let Some(v) = edit {
            working.sg_params.insert(p.name.clone(), v);
            dirty = true;
        }
        if reset {
            working.sg_params.remove(&p.name);
            dirty = true;
        }
    }
    if dirty {
        save_material_asset(world, session, &rel, working);
    }
    // Миграция: per-surface оверрайды, сделанные до Unity-модели, мержатся
    // поверх ассета и больше не редактируются построчно — снять можно
    // только здесь (объект снова следует общему материалу).
    let stale = sm.sg_params.len();
    if stale > 0 {
        ui.separator();
        ui.horizontal(|ui| {
            ui.weak(format!("Локальные оверрайды поверхности: {stale}"));
            if ui
                .small_button("снять")
                .on_hover_text("Старые per-object значения: объект снова следует общему материалу")
                .clicked()
            {
                sm.sg_params.clear();
                *dirty_surface = true;
            }
        });
    }
}

/// Параметры материала-инстанса (SG17c): правки пишутся прямо в .gsm
/// (файл + мир + undo Command::MaterialInstance). • — оверрайд данного
/// .gsm; фолбэк строки — мердж цепочки выше.
pub(crate) fn instance_params_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    shader: u64,
) {
    use graphon_render::shader_graph::SgParamValue;
    let Some(mut inst) = world.material_instances.get(&shader).cloned() else {
        return;
    };
    let Some(rel) = world.material_instance_paths.get(&shader).cloned() else {
        return;
    };
    let resolved = world.resolve_material(shader);
    // Живая правка родительского графа (SG22h): открыт в панели — новые
    // параметры видны в таблице инстанса до сохранения.
    let graph_params = resolved
        .as_ref()
        .map(|r| r.root_uid)
        .map(|root| object_graph_params_live(world, session, root))
        .unwrap_or_default();
    let chain = resolved.map(|r| r.merged).unwrap_or_default();
    let tex_names: Vec<String> = world.texture_names();
    ui.horizontal(|ui| {
        if ui
            .small_button("Открыть инстанс")
            .on_hover_text("Таблица оверрайдов в панели графа")
            .clicked()
        {
            session.shader_editing = Some(rel.clone());
            session.shader_editor_open = true;
        }
        if ui.small_button("Открыть граф").clicked() {
            session.shader_editing = Some(inst.parent.path.clone());
            session.shader_editor_open = true;
        }
    });
    let mut array_dirty = false;
    for p in &graph_params {
        let overridden = inst.params.contains_key(&p.name);
        let mut value = inst
            .params
            .get(&p.name)
            .cloned()
            .or_else(|| chain.get(&p.name).cloned())
            .unwrap_or_else(|| p.default.clone());
        if let Some(_n) = p.count {
            // Массив (42f): элементы — скалярные оверрайды name[j] в .gsm.
            if array_override_rows_ui(ui, p, &mut inst.params) {
                array_dirty = true;
            }
            continue;
        }
        let mut edit: Option<SgParamValue> = None;
        let mut reset = false;
        // Propagate-вверх (Unity Apply to Parent): значение уедет родителю
        // (.gsm — оверрайд, .gsg — дефолт параметра), оверрайд снимется.
        let mut up = false;
        ui.horizontal(|ui| {
            ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
            // Описание параметра (hints Godot-стиля) — подсказкой на имени.
            let name_resp = ui.label(&p.name);
            if let Some(d) = &p.desc {
                name_resp.on_hover_text(d);
            }
            if let SgParamValue::Texture(t) = &value {
                sg_texture_thumb_ui(ui, session, t);
            }
            // SG22b: общий редактор значений (все типы + слайдер).
            if crate::sg_blackboard::param_value_ui(
                ui,
                egui::Id::new("gsm_param_ins").with(&p.name),
                &mut value,
                &tex_names,
                p.range,
                false,
                p.options.as_deref(),
                true,
            ) {
                edit = Some(value.clone());
            }
            if overridden && ui.small_button("сброс").clicked() {
                reset = true;
            }
            // Propagate-вверх (Unity Apply to Parent): значение уедет
            // родителю (.gsm — оверрайд, .gsg — дефолт параметра),
            // локальный оверрайд снимется.
            if overridden
                && ui
                    .small_button("↑")
                    .on_hover_text("Применить к родителю — значение уедет вверх, оверрайд снимется")
                    .clicked()
            {
                up = true;
            }
        });
        // Трансформ UV текстурного параметра — строками под полем.
        if let SgParamValue::Texture(t) = &mut value {
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    if crate::sg_blackboard::texture_transform_ui(
                        ui,
                        egui::Id::new("gsm_param_tr").with(&p.name),
                        t,
                    ) {
                        edit = Some(SgParamValue::Texture(t.clone()));
                    }
                });
            });
        }
        if edit.is_some() || reset || up {
            // Снапшот «до» — с диска (мир мог отстать от ручной правки).
            let path = crate::gltf::resolve_asset_path(&rel);
            let before = std::fs::read_to_string(&path).unwrap_or_default();
            if up {
                // Родитель первым: при ошибке локальный оверрайд остаётся.
                let parent_rel = inst.parent.path.clone();
                if let Some(v) = inst.params.get(&p.name).cloned() {
                    match crate::shader_graph_panel::propagate_param_up(
                        world,
                        session,
                        None,
                        &parent_rel,
                        &p.name,
                        v,
                    ) {
                        Ok(()) => {
                            inst.params.remove(&p.name);
                        }
                        Err(e) => {
                            log::warn!("пропагейт «{}»: {e}", p.name);
                            session.add_toast(crate::toast::Kind::Error, format!("Пропагейт: {e}"));
                        }
                    }
                }
            } else if reset {
                inst.params.remove(&p.name);
            } else if let Some(v) = edit {
                inst.params.insert(p.name.clone(), v);
            }
            let after = match inst.to_gsm_string() {
                Ok(t) => t,
                Err(e) => {
                    log::warn!("{rel}: {e}");
                    continue;
                }
            };
            if after != before {
                if let Err(e) = std::fs::write(&path, &after) {
                    log::warn!("запись {rel}: {e}");
                    continue;
                }
                if let Err(e) = world.load_material_instance(&rel) {
                    log::warn!("{e}");
                }
                session.push_material_instance(rel.clone(), before, after);
            }
        }
    }
    // Чужие параметры (SG22j): оверрайды вне корневого графа — рантайм
    // их не читает; предупреждение + чистка одной кнопкой.
    let unknown = world.unknown_instance_params(&inst);
    if !unknown.is_empty() {
        ui.colored_label(
            egui::Color32::from_rgb(0xe0, 0xa0, 0x40),
            format!(
                "Чужие параметры ({}): {} — рантайм не читает",
                unknown.len(),
                unknown.join(", ")
            ),
        );
        if ui
            .small_button("Убрать чужие")
            .on_hover_text("Удалить из .gsm и сохранить")
            .clicked()
        {
            for n in &unknown {
                inst.params.remove(n);
            }
            let path = crate::gltf::resolve_asset_path(&rel);
            let before = std::fs::read_to_string(&path).unwrap_or_default();
            if let Ok(after) = inst.to_gsm_string() {
                if after != before && std::fs::write(&path, &after).is_ok() {
                    if let Err(e) = world.load_material_instance(&rel) {
                        log::warn!("{e}");
                    }
                    session.push_material_instance(rel.clone(), before, after);
                }
            }
        }
    }
    // Значения материального набора (42d): тот же цикл записи в .gsm —
    // общие для всех пользователей материала, сильнее дефолтов layout'а,
    // слабее оверрайдов объектов/поверхностей.
    let mat_layout = world.custom_params.material.clone();
    if !mat_layout.is_empty() {
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Кастомные параметры").weak());
        for p in &mat_layout {
            let overridden = inst.material_params.contains_key(&p.name);
            let mut value = inst
                .material_params
                .get(&p.name)
                .copied()
                .unwrap_or(p.default);
            let mut edit: Option<f32> = None;
            let mut reset = false;
            let mut up = false;
            ui.horizontal(|ui| {
                ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
                ui.label(&p.name);
                if custom_value_widget_ui(ui, p.kind, &mut value) {
                    edit = Some(value);
                }
                if overridden && ui.small_button("сброс").clicked() {
                    reset = true;
                }
                // Propagate-вверх material_params (42d) — только .gsm-родителю:
                // у корневого .gsg такой карты нет.
                if overridden
                    && inst.parent.path.ends_with(".gsm")
                    && ui
                        .small_button("↑")
                        .on_hover_text(
                            "Применить к родителю — значение уедет вверх, оверрайд снимется",
                        )
                        .clicked()
                {
                    up = true;
                }
            });
            if edit.is_some() || reset || up || array_dirty {
                // Снапшот «до» — с диска (мир мог отстать от ручной правки).
                let path = crate::gltf::resolve_asset_path(&rel);
                let before = std::fs::read_to_string(&path).unwrap_or_default();
                if up {
                    // Родитель первым: при ошибке локальный оверрайд остаётся.
                    let parent_rel = inst.parent.path.clone();
                    if let Some(v) = inst.material_params.get(&p.name).copied() {
                        match crate::shader_graph_panel::propagate_material_param_up(
                            world,
                            session,
                            None,
                            &parent_rel,
                            &p.name,
                            v,
                        ) {
                            Ok(()) => {
                                inst.material_params.remove(&p.name);
                            }
                            Err(e) => {
                                log::warn!("пропагейт «{}»: {e}", p.name);
                                session.add_toast(
                                    crate::toast::Kind::Error,
                                    format!("Пропагейт: {e}"),
                                );
                            }
                        }
                    }
                } else if reset {
                    inst.material_params.remove(&p.name);
                } else if let Some(v) = edit {
                    inst.material_params.insert(p.name.clone(), v);
                }
                let after = match inst.to_gsm_string() {
                    Ok(t) => t,
                    Err(e) => {
                        log::warn!("{rel}: {e}");
                        continue;
                    }
                };
                if after != before {
                    if let Err(e) = std::fs::write(&path, &after) {
                        log::warn!("запись {rel}: {e}");
                        continue;
                    }
                    if let Err(e) = world.load_material_instance(&rel) {
                        log::warn!("{e}");
                    }
                    session.push_material_instance(rel.clone(), before, after);
                }
            }
        }
    }
}

/// Визуальный скрипт (23b) и поведения (этап 23) в одной секции:
/// статус/снятие/открытие графа + список поведений с добавлением/удалением.
pub(crate) fn script_behaviors_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    edits: &mut ObjectEdits,
) {
    ui.horizontal(|ui| {
        ui.label("Скрипт:");
        let uids: Vec<u64> = world
            .instances
            .get(idx)
            .map(|o| o.behavior_graph.clone())
            .unwrap_or_default();
        if let Some(super::script_section::BehaviorRowAction::Remove(uid)) =
            super::script_section::behavior_rows_ui(ui, world, session, &uids)
        {
            session.remove_behavior(world, idx, uid);
        }
    });
    // Параметры скриптов (34d): переменные всех назначенных графов (имя
    // переменной уникально — первый встреченный граф побеждает);
    // оверрайд — только отличия от стартовых значений .geb.
    {
        let uids: Vec<u64> = world
            .instances
            .get(idx)
            .map(|o| o.behavior_graph.clone())
            .unwrap_or_default();
        let mut seen: std::collections::BTreeSet<String> = Default::default();
        let mut any_vars = false;
        for uid in &uids {
            let Some(g) = world.behavior_graphs.get(uid) else {
                continue;
            };
            if !g.vars.is_empty() && !any_vars {
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Параметры скрипта").weak());
                any_vars = true;
            }
            let mut dirty = false;
            for v in &g.vars {
                if !seen.insert(v.name.clone()) {
                    continue;
                }
                let current = edits
                    .script_params
                    .get(&v.name)
                    .cloned()
                    .unwrap_or(v.value.clone());
                let mut value = current.clone();
                ui.horizontal(|ui| {
                    ui.label(&v.name);
                    match &mut value {
                        crate::behavior_graph::BgValue::F32(x) => {
                            ui.add(egui::DragValue::new(x).speed(0.05));
                        }
                        crate::behavior_graph::BgValue::Vec3(arr) => {
                            for c in arr {
                                ui.add_sized([64.0, 18.0], egui::DragValue::new(c).speed(0.05));
                            }
                        }
                        crate::behavior_graph::BgValue::Bool(b) => {
                            ui.checkbox(b, "");
                        }
                        crate::behavior_graph::BgValue::Entity(_) => {
                            ui.label("(сущность)");
                        }
                        crate::behavior_graph::BgValue::Str(s) => {
                            ui.add_sized([140.0, 18.0], egui::TextEdit::singleline(s));
                        }
                    }
                });
                if value != current {
                    if value == v.value {
                        edits.script_params.remove(&v.name);
                    } else {
                        edits.script_params.insert(v.name.clone(), value);
                    }
                    dirty = true;
                }
            }
            if dirty {
                edits.dirty_script_params = true;
            }
        }
    }
    ui.add_space(4.0);
}

/// Строки физики (общие для вкладки «Физика» и мультиселекта PM5):
/// вид тела, коллайдер, размер, масса; добавление/снятие. true — изменено.
/// `scale` — мировой масштаб объекта (якоря): размер коллайдера без
/// оверрайда выводится из него, первая правка материализует `size`.
pub(crate) fn physics_rows_ui(
    ui: &mut egui::Ui,
    world: &World,
    physics: &mut Option<graphon_physics::BodyParams>,
    scale: Vec3,
) -> bool {
    let mut dirty = false;
    match physics.as_mut() {
        Some(params) => {
            use graphon_physics::{BodyKind, ColliderKind};
            ui.horizontal(|ui| {
                ui.label("Тело");
                let kinds = [
                    (BodyKind::Static, "static"),
                    (BodyKind::Dynamic, "dynamic"),
                    (BodyKind::Kinematic, "kinematic"),
                ];
                // changed() кнопки комбобокса при выборе пункта НЕ выставляется
                // (регресс: вид тела/коллайдера не менялся) — ловим на самих
                // selectable_value внутри попапа.
                let mut picked = false;
                egui::ComboBox::from_id_salt("phys_body")
                    .selected_text(
                        kinds
                            .iter()
                            .find(|(k, _)| *k == params.kind)
                            .map(|(_, t)| *t)
                            .unwrap_or("?"),
                    )
                    .show_ui(ui, |ui| {
                        for (k, t) in kinds {
                            picked |= ui.selectable_value(&mut params.kind, k, t).changed();
                        }
                    });
                dirty |= picked;
            });
            ui.horizontal(|ui| {
                ui.label("Коллайдер");
                let shapes = [
                    (ColliderKind::Box, "box"),
                    (ColliderKind::Sphere, "sphere"),
                    (ColliderKind::Capsule, "capsule"),
                    (ColliderKind::Cylinder, "cylinder"),
                    (ColliderKind::Cone, "cone"),
                    (ColliderKind::Hull, "hull"),
                    (ColliderKind::Mesh, "mesh"),
                ];
                let mut picked = false;
                egui::ComboBox::from_id_salt("phys_collider")
                    .selected_text(
                        shapes
                            .iter()
                            .find(|(k, _)| *k == params.collider)
                            .map(|(_, t)| *t)
                            .unwrap_or("?"),
                    )
                    .show_ui(ui, |ui| {
                        for (k, t) in shapes {
                            picked |= ui.selectable_value(&mut params.collider, k, t).changed();
                        }
                    });
                dirty |= picked;
            });
            dirty |= collider_size_ui(ui, params.collider, &mut params.size, scale);
            dirty |= drag_f32(ui, "Масса", &mut params.mass, 0.1);
            // 52b: авторские трение/упругость; «↺» — назад к дефолту
            // (None: трение 0.2 движка, упругость 0).
            dirty |= drag_opt_f32(
                ui,
                "Трение",
                &mut params.friction,
                graphon_physics::FRICTION,
                0.01,
            );
            dirty |= drag_opt_f32(ui, "Упругость", &mut params.restitution, 0.0, 0.01);
            // Сенсор/триггер: события столкновений fire, сопротивления нет.
            ui.horizontal(|ui| {
                ui.label("Сенсор");
                if ui
                    .checkbox(&mut params.sensor, "триггер (пропускает насквозь)")
                    .changed()
                {
                    dirty = true;
                }
            });
            if ui.button("Убрать физику").clicked() {
                *physics = None;
                dirty = true;
            }
            ui.small(if world.playing {
                "симуляция идёт (Play) — тела в play_physics"
            } else {
                "симуляция — только в Play"
            });
        }
        None => {
            ui.small("сущность вне симуляции");
            if ui.button("＋ Физика (static box)").clicked() {
                *physics = Some(graphon_physics::BodyParams::default());
                dirty = true;
            }
        }
    }
    dirty
}

/// Физика (этап 22): вид тела, коллайдер, размер, масса; добавление/снятие —
/// те же undo-команды, что у прочих полей (push_entity_edit).
/// Заголовок-секция рисует вызывающий.
pub(crate) fn physics_section(ui: &mut egui::Ui, world: &mut World, edits: &mut ObjectEdits) {
    let mut physics = edits.physics;
    if physics_rows_ui(ui, world, &mut physics, edits.scale) {
        edits.dirty_physics = true;
    }
    edits.physics = physics;
}

/// Блок авторского размера коллайдера (визуальное редактирование физики):
/// None — размер выводится из масштаба ноды (числа показаны, но серые
/// по смыслу «выведенные»), Some — оверрайд; то же поле тянут ручки во
/// вьюпорте. `derived` — размер из масштаба
/// ([`graphon_physics::derived_size`]). У mesh нет блока — размер из
/// запечённой геометрии. true — изменено.
pub(crate) fn collider_size_ui(
    ui: &mut egui::Ui,
    collider: graphon_physics::ColliderKind,
    size: &mut Option<[f32; 3]>,
    scale: Vec3,
) -> bool {
    use graphon_physics::ColliderKind;
    if collider == ColliderKind::Mesh || collider == ColliderKind::Hull {
        ui.horizontal(|ui| {
            ui.weak("Размер");
            ui.weak(if collider == ColliderKind::Mesh {
                "из меша"
            } else {
                "оболочка из меша"
            });
        });
        return false;
    }
    let derived = graphon_physics::derived_size(collider, scale);
    let mut changed = false;
    // Подписи строк: box — три оси, sphere — радиус, capsule/cylinder/cone —
    // радиус и полувысота (компоненты size: x — радиус, y — полувысота).
    let rows: &[(&str, usize)] = match collider {
        ColliderKind::Box => &[("X", 0), ("Y", 1), ("Z", 2)],
        ColliderKind::Sphere => &[("Радиус", 0)],
        ColliderKind::Capsule | ColliderKind::Cylinder | ColliderKind::Cone => {
            &[("Радиус", 0), ("Полувысота", 1)]
        }
        ColliderKind::Mesh | ColliderKind::Hull => unreachable!("mesh/hull отсечены выше"),
    };
    for (label, i) in rows {
        ui.horizontal(|ui| {
            ui.label(*label);
            let mut v = size.unwrap_or(derived)[*i];
            if ui
                .add(egui::DragValue::new(&mut v).speed(0.02).min_decimals(2))
                .changed()
            {
                let mut s = size.unwrap_or(derived);
                s[*i] = v.max(1e-3);
                *size = Some(s);
                changed = true;
            }
        });
    }
    if size.is_some() {
        if ui
            .small_button("↺ из масштаба")
            .on_hover_text("снять авторский размер — коллайдер снова из масштаба ноды")
            .clicked()
        {
            *size = None;
            changed = true;
        }
    } else {
        ui.weak("размер из масштаба — тянутся ручками во вьюпорте");
    }
    changed
}

/// ─── Джойнты (52e) ──────────────────────────────────────────────────────────

/// Вид связи по тегу комбобокса; Revolute сохраняет ось/лимиты прежнего
/// значения, при переходе из другого вида — ось Z без лимитов. Теги —
/// подписи на языке пользователя (не внутренние имена Rust-вариантов).
pub(crate) fn joint_kind_from_tag(
    tag: &str,
    prev: graphon_physics::JointKind,
) -> graphon_physics::JointKind {
    use graphon_physics::JointKind;
    match tag {
        "Жёсткая" => JointKind::Fixed,
        "Шаровая" => JointKind::Spherical,
        "Шарнирная" => match prev {
            JointKind::Revolute { axis, limits } => JointKind::Revolute { axis, limits },
            _ => JointKind::Revolute {
                axis: Vec3::Z,
                limits: None,
            },
        },
        _ => prev,
    }
}

pub(crate) fn joint_kind_tag(kind: graphon_physics::JointKind) -> &'static str {
    use graphon_physics::JointKind;
    match kind {
        JointKind::Fixed => "Жёсткая",
        JointKind::Revolute { .. } => "Шарнирная",
        JointKind::Spherical => "Шаровая",
        JointKind::Slider { .. } => "Призматическая",
        JointKind::Distance { .. } => "Дистанционная",
        JointKind::SwingTwist { .. } => "Swing-twist",
    }
}

/// Секция «Связи» выделенного тела: связи касаются сцены целиком
/// (world.physics_joints), правка без undo — как гравитация (настройки
/// сцены). Связи живут в .ges (`physics.joints:`), в Play заводятся
/// в start_play.
pub(crate) fn joints_section(ui: &mut egui::Ui, world: &mut World, idx: usize) {
    use graphon_physics::JointKind;
    let Some(obj) = world.instances.get(idx) else {
        return;
    };
    let self_id = obj.id;
    let names: std::collections::HashMap<u64, String> = world
        .instances
        .iter()
        .map(|o| (o.id, o.name.clone()))
        .collect();
    let candidates: Vec<(u64, String)> = world
        .instances
        .iter()
        .filter(|o| o.physics.is_some() && o.id != self_id)
        .map(|o| (o.id, o.name.clone()))
        .collect();
    // Копии касающихся связей (PhysicsJoint — Copy): имена и правки без
    // конфликта заёмов, запись — по индексу.
    let touched: Vec<(usize, crate::world::PhysicsJoint)> = world
        .physics_joints
        .iter()
        .enumerate()
        .filter(|(_, j)| j.a == self_id || j.b == self_id)
        .map(|(i, j)| (i, *j))
        .collect();

    section_ui(ui, "obj_joints", "Связи", |ui| {
        let mut dirty = false;
        let mut delete: Option<usize> = None;
        let mut add_other: Option<u64> = None;
        if touched.is_empty() {
            ui.small(if candidates.is_empty() {
                "нет других тел с физикой"
            } else {
                "связей нет"
            });
        }
        for (ji, j0) in &touched {
            let other = if j0.a == self_id { j0.b } else { j0.a };
            let self_name = names.get(&self_id).cloned().unwrap_or_default();
            let other_name = names
                .get(&other)
                .cloned()
                .unwrap_or_else(|| format!("#{other}"));
            ui.horizontal(|ui| {
                ui.label(format!("→ «{other_name}»"));
                let mut tag_picked = false;
                let mut tag = joint_kind_tag(j0.kind).to_string();
                egui::ComboBox::from_id_salt(format!("joint_kind_{ji}"))
                    .selected_text(&tag)
                    .show_ui(ui, |ui| {
                        for t in ["Жёсткая", "Шарнирная", "Шаровая"] {
                            tag_picked |= ui.selectable_value(&mut tag, t.to_string(), t).changed();
                        }
                    });
                if tag_picked {
                    if let Some(j) = world.physics_joints.get_mut(*ji) {
                        j.kind = joint_kind_from_tag(&tag, j0.kind);
                    }
                    dirty = true;
                }
                if ui
                    .small_button("✕")
                    .on_hover_text("Удалить связь")
                    .clicked()
                {
                    delete = Some(*ji);
                }
            });
            let Some(j) = world.physics_joints.get_mut(*ji) else {
                continue;
            };
            // Якоря: свой и чужой — подписаны именами тел (порядок зависит
            // от того, с какой стороны выделено).
            let (a_self, a_other) = if j0.a == self_id {
                (&mut j.anchor_a, &mut j.anchor_b)
            } else {
                (&mut j.anchor_b, &mut j.anchor_a)
            };
            dirty |= drag_vec3(ui, &format!("Якорь «{self_name}»"), a_self, 0.05);
            dirty |= drag_vec3(ui, &format!("Якорь «{other_name}»"), a_other, 0.05);
            if let JointKind::Revolute { axis, limits } = &mut j.kind {
                dirty |= drag_vec3(ui, "Ось", axis, 0.05);
                let mut has = limits.is_some();
                if ui.checkbox(&mut has, "Лимиты").changed() {
                    *limits = if has { Some((-1.0, 1.0)) } else { None };
                    dirty = true;
                }
                if let Some((min, max)) = limits {
                    dirty |= drag_f32(ui, "Мин, рад", min, 0.02);
                    dirty |= drag_f32(ui, "Макс, рад", max, 0.02);
                }
            }
            ui.add_space(2.0);
        }
        // Новая связь: выбор второй стороны из тел с физикой.
        if !candidates.is_empty() {
            ui.horizontal(|ui| {
                ui.label("＋ Джойнт с…");
                egui::ComboBox::from_id_salt("joint_add")
                    .selected_text("выбрать тело")
                    .show_ui(ui, |ui| {
                        for (id, name) in &candidates {
                            if ui.selectable_label(false, name).clicked() {
                                add_other = Some(*id);
                            }
                        }
                    });
            });
        }
        if let Some(other) = add_other {
            world.physics_joints.push(crate::world::PhysicsJoint {
                a: self_id,
                b: other,
                kind: JointKind::Fixed,
                anchor_a: Vec3::ZERO,
                anchor_b: Vec3::ZERO,
            });
            dirty = true;
        }
        if let Some(d) = delete {
            world.physics_joints.remove(d);
            dirty = true;
        }
        if dirty {
            world.touch();
        }
    });
}
