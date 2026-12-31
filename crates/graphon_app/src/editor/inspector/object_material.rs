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
    #[cfg(test)]
    if kinds == [crate::content_browser::AssetKind::Texture] {
        if let Some(root) = TEST_TEXTURE_ROOT.with_borrow(Clone::clone) {
            return project_asset_rels_in(&root, kinds);
        }
    }
    project_asset_rels_in(std::path::Path::new(crate::content_browser::ROOT), kinds)
}

fn project_asset_rels_in(
    root: &std::path::Path,
    kinds: &[crate::content_browser::AssetKind],
) -> Vec<String> {
    use crate::content_browser::walk_files;
    let mut out = Vec::new();
    walk_files(root, "", &mut out);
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
/// pub(crate): переиспользуется пикерами кривых в инспекторе частиц (.gecv).
pub(crate) fn asset_pick_ui(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    kinds: &[crate::content_browser::AssetKind],
    current: Option<&str>,
) -> PickChange {
    let label = current.map(|path| crate::sg_blackboard::clip_middle(path, 22));
    asset_pick_ui_labeled(ui, id_salt, kinds, current, label.as_deref())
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
    asset_pick_ui_labeled_filtered(ui, id_salt, kinds, current, label, |_| true)
}

/// Вариант пикера с дополнительным фильтром rel-путей (например, UI — только PNG).
pub(crate) fn asset_pick_ui_labeled_filtered(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    kinds: &[crate::content_browser::AssetKind],
    current: Option<&str>,
    label: Option<&str>,
    accept: impl Fn(&str) -> bool,
) -> PickChange {
    asset_pick_ui_impl(ui, id_salt, kinds, current, label, 0, accept)
}

/// Keep the serialized reference unchanged; use the current registry path for
/// the caption and carry the UID through the click if the path is reused.
pub(crate) fn material_ref_pick_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    kinds: &[crate::content_browser::AssetKind],
    assets: &crate::asset_ids::AssetRegistry,
    reference: Option<&crate::scene::GesRef>,
    caption: impl FnOnce(&str) -> String,
) -> (PickChange, Option<String>) {
    let uid = reference.map_or(0, |r| r.uid);
    let path = reference.map(|r| assets.path_of(uid).unwrap_or(&r.path).to_owned());
    let label = path.as_deref().map(caption);
    let change = asset_pick_ui_impl(
        ui,
        id,
        kinds,
        path.as_deref(),
        label.as_deref(),
        uid,
        |_| true,
    );
    (change, path)
}

fn asset_pick_ui_impl(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    kinds: &[crate::content_browser::AssetKind],
    current: Option<&str>,
    label: Option<&str>,
    uid: u64,
    accept: impl Fn(&str) -> bool,
) -> PickChange {
    if kinds == [crate::content_browser::AssetKind::Texture] {
        let (response, choice) = crate::texture_picker::field(
            ui,
            id_salt,
            current,
            label,
            crate::texture_picker::Options::optional("(нет)", "(нет)"),
            || {
                project_asset_rels(kinds)
                    .into_iter()
                    .filter(|rel| accept(rel))
                    .collect()
            },
        );
        return asset_drop_target(ui, response.rect, kinds, accept, "Назначить текстуру")
            .map_or(choice, |drag| PickChange::Assign(drag.rel));
    }

    let mut change = PickChange::None;
    let combo = egui::ComboBox::from_id_salt(id_salt)
        .selected_text(label.unwrap_or("(нет)"))
        .show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), "(нет)").clicked() {
                change = PickChange::Clear;
            }
            for rel in project_asset_rels(kinds)
                .into_iter()
                .filter(|rel| accept(rel))
            {
                if ui
                    .selectable_label(current == Some(rel.as_str()), &rel)
                    .clicked()
                {
                    change = PickChange::Assign(rel);
                }
            }
        });
    let combo_rect = combo.response.rect;
    if let Some(rel) = current {
        combo.response.on_hover_text(rel);
        crate::content_browser::reveal_ref_button(ui, rel, uid);
    }
    // DnD ассета из браузера прямо на ComboBox: тот же результат, что выбор
    // в списке, — Assign(rel) через call-site мутацию/undo.
    if let Some(drag) = asset_drop_target(ui, combo_rect, kinds, accept, "Назначить ассет")
    {
        change = PickChange::Assign(drag.rel);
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
    let Ok(asset) = crate::texture_import::load_material_asset(key) else {
        log::warn!("текстура {key}: файл не читается — слой не назначен");
        return 0;
    };
    let len = if data {
        std::sync::Arc::make_mut(&mut world.textures_data).push_asset(asset)
    } else {
        std::sync::Arc::make_mut(&mut world.textures).push_asset(asset)
    };
    log::info!("текстура {key} добавлена в библиотеку (инспектор)");
    len
}

#[cfg(test)]
thread_local! {
    pub(super) static TEXTURE_SLOT_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static TEST_TEXTURE_ROOT: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Список имён для слотового пикера: файлы PNG проекта + уже загруженные
/// слои, которых в проекте нет (процедурные).
pub(crate) fn texture_slot_items(world: &World) -> Vec<String> {
    #[cfg(test)]
    {
        TEXTURE_SLOT_SCANS.with(|count| count.set(count.get() + 1));
        if let Some(root) = TEST_TEXTURE_ROOT.with_borrow(Clone::clone) {
            return texture_slot_items_in(world, &root);
        }
    }
    texture_slot_items_in(world, std::path::Path::new(crate::content_browser::ROOT))
}

fn texture_slot_items_in(world: &World, root: &std::path::Path) -> Vec<String> {
    let mut items = project_asset_rels_in(root, &[crate::content_browser::AssetKind::Texture]);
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

/// Слотовый пикер inline-материала. data — линейная карта (normal/MR).
pub(crate) fn inline_texture_slot_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    _session: &mut EditorSession,
    id_salt: egui::Id,
    label: &str,
    layer: &mut u32,
    data: bool,
) -> bool {
    use crate::content_browser::AssetKind;
    use crate::texture_picker::{field, Options};
    ui.horizontal(|ui| {
        ui.label(label);
        let library = if data {
            &world.textures_data
        } else {
            &world.textures
        };
        let selected = (*layer != 0).then(|| library.name_of(*layer));
        let (response, choice) = field(
            ui,
            id_salt,
            selected,
            None,
            Options::optional("нет", "(нет)"),
            || texture_slot_items(world),
        );
        let choice = asset_drop_target(
            ui,
            response.rect,
            &[AssetKind::Texture],
            |rel| !rel.is_empty(),
            "Назначить текстуру",
        )
        .map_or(choice, |drag| PickChange::Assign(drag.rel));
        let next = match choice {
            PickChange::None => return false,
            PickChange::Clear => 0,
            PickChange::Assign(name) => {
                let key = if name.starts_with("assets/") || name.starts_with("procedural:") {
                    name
                } else {
                    texture_key_of(&name)
                };
                let new_layer = ensure_texture_layer(world, &key, data);
                if new_layer == 0 {
                    return false;
                }
                new_layer
            }
        };
        if *layer == next {
            return false;
        }
        *layer = next;
        true
    })
    .inner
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
    dirty |= super::object::glass_depth_row_ui(ui, *transparent, &mut mat.glass_depth);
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
    use graphon_render::textures::{TextureLibrary, MISSING_TEXTURE_LAYER};

    let stem = {
        let name = world.instances[idx].name.trim();
        let raw = if name.is_empty() {
            "Материал"
        } else {
            name
        };
        let s = crate::gem_convert::sanitize_file_part(raw);
        if s.is_empty() {
            "Материал".to_string()
        } else {
            s
        }
    };
    let mut mat = GraphonMaterial::new(&stem);
    mat.albedo = [
        sm.material.albedo.x,
        sm.material.albedo.y,
        sm.material.albedo.z,
    ];
    mat.roughness = sm.material.roughness;
    mat.metalness = sm.material.metalness;
    mat.emissive = sm.material.emissive_intensity;
    mat.checker = sm.material.checker;
    mat.transmission = sm.material.transmission;
    mat.sss_gain = sm.material.sss_gain;
    mat.ior = sm.material.ior;
    mat.glass_depth = sm.material.glass_depth;
    mat.cull = sm.material.cull;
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

/// Редактор многопроходного .gmat: фазы, зависимости и GPU state всех проходов.
fn material_passes_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    mat: &mut crate::graphon_material::GraphonMaterial,
    material_uid: u64,
) -> bool {
    use crate::content_browser::AssetKind;
    use crate::graphon_material::{
        GraphonMaterialPass, MaterialFrameTarget, MaterialPassBlend, MaterialPassColorTarget,
        MaterialPassCompare, MaterialPassDepth, MaterialPassExecution, MaterialPassLoad,
        MaterialPassPhase, MaterialPassStore, MaterialPassTarget,
    };
    let mut dirty = false;
    section_ui(ui, "mat_passes", "Проходы материала", |ui| {
        if ui
            .checkbox(&mut mat.base_pass, "Базовый проход (gbuffer/glass)")
            .on_hover_text("false — материал целиком задан списком проходов")
            .changed()
        {
            dirty = true;
        }
        dirty |= super::material_pass_advanced::targets_ui(ui, mat);
        let target_specs = mat.targets.clone();
        let pass_catalog: super::material_pass_advanced::PassCatalog = mat
            .passes
            .iter()
            .map(|p| (p.name.clone(), p.phase))
            .collect();
        let external_catalog = super::material_pass_advanced::external_catalog(world, material_uid);
        let mut actions: Vec<(usize, i32)> = Vec::new();
        for (i, p) in mat.passes.iter_mut().enumerate() {
            ui.push_id(("mat_pass", i), |ui| {
                ui.horizontal(|ui| {
                    if ui.small_button("↑").on_hover_text("выше").clicked() {
                        actions.push((i, -1));
                    }
                    if ui.small_button("↓").on_hover_text("ниже").clicked() {
                        actions.push((i, 1));
                    }
                    if ui.small_button("✕").on_hover_text("удалить").clicked() {
                        actions.push((i, i32::MIN));
                    }
                    if ui
                        .text_edit_singleline(&mut p.name)
                        .on_hover_text("имя прохода")
                        .changed()
                    {
                        dirty = true;
                    }
                    egui::ComboBox::from_id_salt(("mat_pass_phase", i))
                        .selected_text(p.phase.label())
                        .show_ui(ui, |ui| {
                            for (phase, label) in [
                                (MaterialPassPhase::PreLighting, "до света"),
                                (MaterialPassPhase::PostLighting, "после света"),
                                (MaterialPassPhase::PostFogging, "после тумана"),
                            ] {
                                if ui.selectable_value(&mut p.phase, phase, label).changed() {
                                    dirty = true;
                                }
                            }
                        });
                    egui::ComboBox::from_id_salt(("mat_pass_execution", i))
                        .selected_text(p.execution.label())
                        .show_ui(ui, |ui| {
                            for execution in [
                                MaterialPassExecution::Geometry,
                                MaterialPassExecution::Fullscreen,
                            ] {
                                if ui
                                    .selectable_value(
                                        &mut p.execution,
                                        execution,
                                        execution.label(),
                                    )
                                    .changed()
                                {
                                    dirty = true;
                                }
                            }
                        });
                });
                let mut path = None;
                ui.horizontal(|ui| {
                    ui.label("Шейдер:");
                    let (change, current) = material_ref_pick_ui(
                        ui,
                        egui::Id::new(("mat_pass_shader", i)),
                        &[AssetKind::ShaderGraph],
                        &world.assets,
                        p.shader.as_ref(),
                        |s| crate::sg_blackboard::clip_middle(s, 22),
                    );
                    path = current;
                    if let PickChange::Assign(rel) = change {
                        p.shader = Some(crate::scene::GesRef { uid: 0, path: rel });
                        dirty = true;
                    }
                    if let Some(path) = &path {
                        open_shader_button_ui(ui, session, path);
                    } else {
                        ui.weak("не назначен");
                    }
                });
                if let Some(path) = &path {
                    match world
                        .shader_uid_of(path)
                        .and_then(|uid| world.shader_kind_of(uid))
                    {
                        Some(graphon_render::SgKind::MaterialPass) => {}
                        Some(kind) => {
                            ui.colored_label(
                                crate::sg_blackboard::ERROR_RED,
                                format!("класс {kind:?}, нужен MaterialPass"),
                            );
                        }
                        None => {
                            ui.colored_label(
                                crate::sg_blackboard::ERROR_RED,
                                "шейдер не загружен/не найден",
                            );
                        }
                    }
                }
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "{} · цели: {} · чтения: {} · {}",
                        p.execution.label(),
                        p.color.len(),
                        p.reads.len(),
                        p.depth.as_ref().map_or("без depth", |_| "с depth")
                    ));
                    if p.depth.is_none() && ui.small_button("+ depth").clicked() {
                        p.depth = Some(MaterialPassDepth {
                            target: Some(MaterialPassTarget::Frame(MaterialFrameTarget::Depth)),
                            compare: MaterialPassCompare::LessEqual,
                            write: false,
                            output: false,
                            load: MaterialPassLoad::Load,
                            store: MaterialPassStore::Store,
                            clear: 1.0,
                            stencil: None,
                        });
                        dirty = true;
                    }
                });
                dirty |= super::material_pass_advanced::pass_ui(
                    ui,
                    world,
                    session,
                    p,
                    i,
                    &target_specs,
                    &pass_catalog,
                    &external_catalog,
                );
            });
            ui.separator();
        }
        // Переименования проходов обновляют локальные after-ссылки.
        for (index, (old_name, _)) in pass_catalog.iter().enumerate() {
            let new_name = mat.passes[index].name.clone();
            if old_name != &new_name {
                for pass in &mut mat.passes {
                    for after in &mut pass.after {
                        if after == old_name {
                            *after = new_name.clone();
                        }
                    }
                }
            }
        }
        for (i, dir) in actions {
            if dir == i32::MIN {
                mat.passes.remove(i);
            } else {
                let j = (i as i32 + dir).clamp(0, mat.passes.len() as i32 - 1) as usize;
                mat.passes.swap(i, j);
            }
            dirty = true;
        }
        if ui
            .button("＋ Проход")
            .on_hover_text("добавить MaterialPass-оверлей в gi_applied")
            .clicked()
        {
            let mut p = GraphonMaterialPass::new(&format!("pass {}", mat.passes.len() + 1));
            p.phase = MaterialPassPhase::PostLighting;
            p.color.push(MaterialPassColorTarget {
                target: MaterialPassTarget::Frame(MaterialFrameTarget::GiApplied),
                load: MaterialPassLoad::Load,
                store: MaterialPassStore::Store,
                blend: MaterialPassBlend::Alpha,
                write: Default::default(),
                clear: None,
            });
            p.depth = Some(MaterialPassDepth {
                target: Some(MaterialPassTarget::Frame(MaterialFrameTarget::Depth)),
                compare: MaterialPassCompare::LessEqual,
                write: false,
                output: false,
                load: MaterialPassLoad::Load,
                store: MaterialPassStore::Store,
                clear: 1.0,
                stencil: None,
            });
            mat.passes.push(p);
            dirty = true;
        }
    });
    dirty
}

pub(crate) fn material_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    edits: &mut ObjectInspectorDraft,
) {
    // Поверхность всегда выбрана (41d): PBR-строки и «Граф» правят её
    // оверрайд (или сидировку, пока оверрайда нет).
    if let Some((si, mut sm)) = edits.surface.take() {
        // Материал-ассет (43): назначен — секция правит ассет (обновляются
        // все пользователи материала); PBR-строки inline скрыты.
        let mut removed = false;
        // Рабочая копия ассета: фолдауты правят её, запись на диск — один
        // цикл в конце (save_material_asset: диск → мир → undo).
        let mut working_asset = edits.material_working.take();
        let working_key = (sm.material_asset, world.material_registry_revision());
        match (world.material_paths.get(&sm.material_asset), world.materials.get(&sm.material_asset)) {
            (Some(rel), Some(material)) if sm.material_asset != 0 => {
                if edits.material_working_key != Some(working_key)
                    || !working_asset.as_ref().is_some_and(|(path, _)| path == rel)
                {
                    working_asset = Some((rel.clone(), material.clone()));
                }
            }
            _ => working_asset = None,
        }
        edits.material_working_key = Some(working_key);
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
                ui.horizontal_wrapped(|ui| {
                    ui.label("Материал:");
                    let current = working_asset.as_ref().map(|(rel, _)| crate::scene::GesRef {
                        uid: sm.material_asset,
                        path: rel.clone(),
                    });
                    let (change, _) = material_ref_pick_ui(
                        ui,
                        egui::Id::new(("surf_mat_pick", si)),
                        &materials,
                        &world.assets,
                        current.as_ref(),
                        |s| crate::sg_blackboard::clip_middle(s, 22),
                    );
                    match change {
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
                    // The independent assignment has already committed. Refresh from the world next frame.
                    edits.dirty_surface = false;
                    return;
                }
            }
            if assigned {
                // The independent assignment has already committed. Refresh from the world next frame.
                edits.dirty_surface = false;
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
        let resolve_flags = |world: &World| {
            (sm.material_asset != 0)
                .then(|| world.resolve_material_asset(sm.material_asset))
                .flatten()
                .map_or((0, sm.transparent), |r| (r.shader, r.transparent))
        };
        let (mut asset_shader, mut material_transparent) = resolve_flags(world);
        let mut asset_dirty = false;
        if working_asset.is_some() {
            // Путь шейдера — из рабочей копии (правда ассета), не из
            // resolve: только что выбранный граф виден в этом же кадре.
            let shader_ref = working_asset.as_ref().and_then(|(_, m)| m.shader.as_ref());
            let mut picked: Option<Option<String>> = None;
            ui.horizontal_wrapped(|ui| {
                ui.label("Шейдер:");
                let shaders = [
                    crate::content_browser::AssetKind::ShaderGraph,
                    crate::content_browser::AssetKind::ShaderCode,
                ];
                let (change, current) = material_ref_pick_ui(
                    ui,
                    egui::Id::new(("mat_shader_pick", si)),
                    &shaders,
                    &world.assets,
                    shader_ref,
                    |s| crate::sg_blackboard::clip_middle(s, 42),
                );
                match change {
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
                    (asset_shader, material_transparent) = resolve_flags(world);
                }
            }
        } else {
            let mut graph_assigned = false;
            ui.horizontal_wrapped(|ui| {
                ui.label("Шейдер:");
                let shaders = [
                    crate::content_browser::AssetKind::ShaderGraph,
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
                    ui.label(crate::sg_blackboard::clip_middle(&path, 22))
                        .on_hover_text(&path);
                    crate::content_browser::reveal_button(ui, &path);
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
                // The independent assignment has already committed. Refresh from the world next frame.
                edits.dirty_surface = false;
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
        if sm.material_asset != 0 && session.scene_of_entity(world.instances[idx].id) == Some(session.active_scene()) && matches!(world.shader_kind_of(active_shader), Some(graphon_render::SgKind::Surface | graphon_render::SgKind::Glass)) {
            planar_material_row(ui, world, session, sm.material_asset);
        }
        let glass_graph =
            world.shader_kind_of(active_shader) == Some(graphon_render::SgKind::Glass);
        // Как и в extract, назначенный материал определяет тип поверхности.
        if active_shader != 0 {
            if let Some(kind) = world.shader_kind_of(active_shader) {
                if !world.graph_applies(active_shader, material_transparent) {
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
        let material_row_owner = egui::Id::new((world.scene_serial, world.instances[idx].id, si, active_shader, sm.material_asset));
        let graph_params = (active_shader != 0).then(|| {
            inspector_graph_rows(world, session, world.instances[idx].id, si, active_shader)
        });
        if let Some(graph_params) = graph_params.filter(|rows| !rows.is_empty()) {
            ui.separator();
            sg_params_section(
                ui,
                world,
                session,
                &mut sm,
                &mut edits.dirty_surface,
                material_row_owner,
                &graph_params,
            );
        }
        // ── ▾ Параметры поверхности (Surface Options у Unity) ──
        // .gmat правит ассет (рабочая копия), inline — оверрайд поверхности.
        // Тесселяция глушится при назначенном графе: рендер тесселирует
        // только встроенный PBR-путь (frame_data.rs:977/787).
        if let Some((_, working)) = working_asset.as_mut() {
            asset_dirty |= material_passes_ui(ui, world, session, working, sm.material_asset);
            section_ui(
                ui,
                "mat_surface_opts",
                "Параметры поверхности",
                |ui| {
                    asset_dirty |= surface_type_row_ui(ui, &mut working.transparent);
                    asset_dirty |= super::object::glass_depth_row_ui(
                        ui,
                        working.transparent,
                        &mut working.glass_depth,
                    );
                    if working.transparent && glass_graph {
                        asset_dirty |= drag_f32_dec(ui, "IOR", &mut working.ior, 0.01);
                    }
                    // Звуковая поверхность .gmat (footsteps): необязательная
                    // классификация из каталога проекта.
                    let catalog = &world.project.surfaces;
                    if catalog.is_empty() {
                        ui.small("каталог пуст — «Проект» → «Поверхности»");
                    }
                    ui.horizontal(|ui| {
                        ui.label("Звуковая поверхность");
                        if surface_catalog_names_ui(
                            ui,
                            egui::Id::new(("mat_sound_surface", si)),
                            &mut working.surface,
                            catalog.iter().map(|surface| surface.name.as_str()),
                            120.0,
                        ) {
                            asset_dirty = true;
                        }
                    });
                    ui.small("для шагов; пусто — наследовать по объекту/проекту");
                    asset_dirty |= super::object::pbr_cull_row_ui(
                        ui,
                        !working.transparent && working.shader.is_none(),
                        &mut working.cull,
                    );
                    asset_dirty |= alpha_clip_rows_ui(ui, &mut working.alpha_cutoff);
                    asset_dirty |= super::object::render_path_rows_ui(
                        ui,
                        &mut working.forward,
                        &mut working.alpha_hashed,
                        &mut working.fade_distance,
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
                    dirty |= super::object::glass_depth_row_ui(
                        ui,
                        sm.transparent,
                        &mut sm.material.glass_depth,
                    );
                    if sm.transparent && glass_graph {
                        dirty |= drag_f32_dec(ui, "IOR", &mut sm.material.ior, 0.01);
                    }
                    dirty |= super::object::pbr_cull_row_ui(
                        ui,
                        !sm.transparent && sm.material.shader == 0,
                        &mut sm.material.cull,
                    );
                    dirty |= alpha_clip_rows_ui(ui, &mut sm.material.alpha_cutoff);
                    dirty |= super::object::render_path_rows_ui(
                        ui,
                        &mut sm.material.forward,
                        &mut sm.material.alpha_hashed,
                        &mut sm.material.fade_distance,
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
                    false,
                );
                dirty |= inline_texture_slot_ui(
                    ui,
                    world,
                    session,
                    egui::Id::new(("surf_inline_normal", si)),
                    "Карта нормалей:",
                    &mut sm.material.texture_normal,
                    true,
                );
                dirty |= inline_texture_slot_ui(
                    ui,
                    world,
                    session,
                    egui::Id::new(("surf_inline_mr", si)),
                    "Карта металл-шерох.:",
                    &mut sm.material.texture_mr,
                    true,
                );
                dirty |= inline_texture_slot_ui(
                    ui,
                    world,
                    session,
                    egui::Id::new(("surf_inline_emissive", si)),
                    "Карта emissive:",
                    &mut sm.material.texture_emissive,
                    false,
                );
                if dirty {
                    edits.dirty_surface = true;
                }
            });
        }
        // Значения материального набора (42d) по назначенному .gmat (43):
        // фолбэк строки — material_params ассета.
        // Кастомные параметры поверхности (42c): значения per-surface,
        // без оверрайда — дефолты layout'а «Мир → Кастомные параметры».
        if !world.custom_params.surface.is_empty() {
            ui.separator();
            ui.small("Кастомные параметры поверхности");
            let previous = edits.surface_params.take();
            let original_index = previous.as_ref().map(|(index, _)| *index);
            let mut values = previous.map(|(_, m)| m).unwrap_or_default();
            let dirty = custom_value_rows_ui(
                ui,
                "surface custom values",
                material_row_owner,
                &world.custom_params.surface,
                &mut values,
                &BTreeMap::new(),
            );
            if dirty || ui.small_button("Сбросить параметры").clicked() {
                edits.surface_params = Some((si, values));
                edits.dirty_surface_params = true;
            } else if let Some(index) = original_index {
                edits.surface_params = Some((index, values));
            }
        }
        // Значения материального набора (42d). Чистый Unity: назначен
        // .gmat — значения пишутся в custom_params ассета (все пользователи
        // обновляются); inline — оверрайд поверхности.
        if !world.custom_params.material.is_empty() {
            let asset_fallback = if sm.material_asset != 0 {
                world
                    .resolve_material_asset(sm.material_asset)
                    .map(|a| a.material_params)
                    .unwrap_or_default()
            } else {
                Default::default()
            };
            ui.separator();
            ui.small("Кастомные параметры материала");
            if let Some((_, working)) = working_asset.as_mut() {
                if custom_value_rows_ui(
                    ui,
                    "material custom values",
                    material_row_owner,
                    &world.custom_params.material,
                    &mut working.custom_params,
                    &asset_fallback,
                ) {
                    asset_dirty = true;
                }
                if ui.small_button("Сбросить параметры материала").clicked()
                {
                    working.custom_params.clear();
                    asset_dirty = true;
                }
            } else {
                if custom_value_rows_ui(
                    ui,
                    "material custom values",
                    material_row_owner,
                    &world.custom_params.material,
                    &mut sm.material_params,
                    &asset_fallback,
                ) {
                    edits.dirty_surface = true;
                }
                if ui.small_button("Сбросить параметры материала").clicked()
                {
                    sm.material_params.clear();
                    edits.dirty_surface = true;
                }
            }
            // Локальные оверрайды материала (per-renderer): мержатся
            // поверх custom_params ассета в extract, поэтому видны и
            // редактируются построчно. «сброс» снимает ключ, «в ассет»
            // переносит значение в custom_params .gmat для всех
            // пользователей (сохранится общим циклом записи ниже).
            if sm.material_asset != 0 && !sm.material_params.is_empty() {
                ui.horizontal(|ui| {
                    ui.weak(format!(
                        "Локальные оверрайды материала ({})",
                        sm.material_params.len()
                    ));
                    if ui
                        .small_button("снять все")
                        .on_hover_text(
                            "Убрать все per-object значения: объект снова следует общему материалу",
                        )
                        .clicked()
                    {
                        sm.material_params.clear();
                        edits.dirty_surface = true;
                    }
                });
                let mut actions = Vec::new();
                show_override_rows(ui, "local material overrides", material_row_owner, 0,
                    &sm.material_params, |_| 1, |ui, name, old_value| {
                    let mut value = *old_value;
                    let kind = world
                        .custom_params
                        .material
                        .iter()
                        .find(|p| &p.name == name)
                        .map(|p| p.kind)
                        .unwrap_or(crate::world::ParamKind::F32);
                    let mut changed = false;
                    let mut reset = false;
                    let mut to_asset = false;
                    ui.horizontal(|ui| {
                        ui.monospace(egui::RichText::new("•").small());
                        ui.label(name);
                        changed = custom_value_widget_ui(ui, kind, &mut value);
                        if ui
                            .small_button("сброс")
                            .on_hover_text(
                                "Снять локальный оверрайд: значение снова из общего материала",
                            )
                            .clicked()
                        {
                            reset = true;
                        }
                        if working_asset.is_some()
                            && ui
                                .small_button("в ассет")
                                .on_hover_text(
                                    "Перенести значение в .gmat для всех пользователей материала",
                                )
                                .clicked()
                        {
                            to_asset = true;
                        }
                    });
                    if changed || reset || to_asset {
                        actions.push((name.clone(), value, changed, reset, to_asset));
                    }
                });
                for (name, value, changed, reset, to_asset) in actions {
                    if changed {
                        sm.material_params.insert(name.clone(), value);
                        edits.dirty_surface = true;
                    }
                    if reset {
                        sm.material_params.remove(&name);
                        edits.dirty_surface = true;
                    }
                    if to_asset {
                        if let (Some((_, working)), Some(v)) =
                            (working_asset.as_mut(), sm.material_params.remove(&name))
                        {
                            working.custom_params.insert(name, v);
                            asset_dirty = true;
                            edits.dirty_surface = true;
                        }
                    }
                }
            }
        }
        // Единый цикл записи ассета за кадр (поверхностные опции, PBR-строки,
        // кастомные параметры): save_material_asset сам сравнивает с диском.
        if asset_dirty {
            if let Some((rel, mut working)) = working_asset.take() {
                // SG rows own their own undoable asset action; don't overwrite a change
                // made there in the same frame when another (e.g. PBR) control also changed.
                if world.material_registry_revision() != working_key.1 {
                    if let Some(live) = world.materials.get(&sm.material_asset) {
                        working.sg_params.clone_from(&live.sg_params);
                    }
                }
                save_material_asset(world, session, &rel, working);
            }
        }
        edits.material_working = working_asset;
        // Снимок кадра обновляется из мира: «Снять» мог убрать оверрайд.
        if removed {
            if let Some(slot) = world.instances.get(idx) {
                if slot.instance.surface_mats.get(&si).is_none() {
                    edits.surface = None;
                }
            }
            edits.dirty_surface = false;
        } else {
            edits.surface = Some((si, sm));
        }
    }
}

/// Кнопка «Открыть» назначенного шейдера в панели шейдер-графа.
/// `rel` — путь ассета из реестра (world.assets.path_of).
/// Named material -> scene-owned plane, shared by every draw using that material.
/// Keep broken refs visible until explicitly cleared (deleting a plane isn't a rebind).
pub(crate) fn planar_material_row(
    ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, material: u64,
) {
    if material == 0 { return; }
    let before = world.planar_material_bindings.get(&material).copied();
    let mut after = before;
    let owner = session.active_scene();
    let belongs = |id| session.scene_of_entity(id) == Some(owner);
    let name = before.map(|id| world.groups.iter().find(|g| g.id == id && belongs(g.id) && g.reflection_plane.is_some())
        .map_or_else(|| format!("Отсутствует: #{id}"), |g| g.name.clone()))
        .unwrap_or_else(|| "Глобальная".to_owned());
    let editable = session.can_switch_active_scene(world) && !crate::editor::save_prompt::pending(session);
    ui.add_enabled_ui(editable, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label("Плоскость отражения").on_hover_text("Привязка этого материала в активной сцене. Ассет .gmat не меняется.");
            egui::ComboBox::from_id_salt(("material_planar_plane", owner, material))
                .selected_text(crate::sg_blackboard::clip_middle(&name, 26))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut after, None, "Глобальная");
                    for g in world.groups.iter().filter(|g| belongs(g.id) && g.reflection_plane.is_some()) {
                        ui.selectable_value(&mut after, Some(g.id), format!("{} · #{}", g.name, g.id));
                    }
                });
        });
    });
    if after != before {
        world.set_planar_material_binding(material, after);
        session.push(crate::editor::undo::Command::PlanarMaterialBinding { owner, material, before, after });
    }
}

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
pub(super) fn inspector_graph_rows(
    world: &World,
    session: &mut EditorSession,
    object: u64,
    surface: u32,
    shader: u64,
) -> std::sync::Arc<[graphon_render::shader_graph::SgParam]> {
    let saved = world
        .shader_graphs
        .get(&shader)
        .map_or(&[][..], |g| g.params.as_slice());
    let panel = &session.shader_panel;
    let live = panel
        .loaded
        .as_deref()
        .filter(|rel| !rel.is_empty() && world.shader_uid_of(rel) == Some(shader))
        .map(|_| panel.params.as_slice());
    let scope = super::shader_rows_cache::Scope {
        scene: world.scene_serial,
        object,
        surface,
        shader,
    };
    session.details.shader_rows.resolve(scope, saved, live)
}

/// Строки массива-параметра (42f) в редакторах оверрайдов: элементы
/// `[j]` — скалярные оверрайды с ключами «name[j]» (формат .gsm/.gmat
/// не меняется); фолбэк — array_defaults параметра. • — оверрайд элемента,
/// «сброс» убирает. true — изменено.
pub(crate) fn array_override_rows_ui(
    ui: &mut egui::Ui,
    p: &graphon_render::shader_graph::SgParam,
    overrides: &mut BTreeMap<String, SgParamValue>,
) -> bool {
    let edits = array_edits_ui(ui, p, overrides);
    apply_array_edits(overrides, edits)
}

fn apply_array_edits(
    overrides: &mut BTreeMap<String, SgParamValue>,
    edits: Vec<(String, Option<f32>)>,
) -> bool {
    let dirty = !edits.is_empty();
    for (key, value) in edits {
        if let Some(value) = value {
            overrides.insert(key, SgParamValue::Scalar(value));
        } else {
            overrides.remove(&key);
        }
    }
    dirty
}

fn array_edits_ui(
    ui: &mut egui::Ui,
    p: &graphon_render::shader_graph::SgParam,
    overrides: &BTreeMap<String, SgParamValue>,
) -> Vec<(String, Option<f32>)> {
    let Some(n) = p.count else { return Vec::new() };
    let mut edits = Vec::new();
    ui.horizontal(|ui| {
        let prefix = format!("{}[", p.name);
        let any = overrides
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .any(|(k, _)| {
                k[prefix.len()..]
                    .strip_suffix(']')
                    .and_then(|v| v.parse::<u8>().ok())
                    .is_some_and(|j| j < n)
            });
        ui.monospace(egui::RichText::new(if any { "•" } else { " " }).small());
        ui.label(format!("{} [массив ×{n}]", p.name));
    });
    super::virtual_rows::show(
        ui,
        "array elements",
        ui.id().with(&p.name),
        0,
        usize::from(n),
        |_| 1,
        egui::Id::new,
        |ui, j| {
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
                    edits.push((key.clone(), Some(v)));
                }
                if overridden && ui.small_button("сброс").clicked() {
                    edits.push((key, None));
                }
            });
        },
    );
    edits
}

// Map keys are editable without incrementing the shader schema revision. Only
// index borrowed entries, never clone hidden names/values or build their widgets.
fn show_override_rows<T>(
    ui: &mut egui::Ui,
    slot: &'static str,
    owner: egui::Id,
    schema: u64,
    values: &BTreeMap<String, T>,
    units: impl Fn(&T) -> usize,
    mut paint: impl FnMut(&mut egui::Ui, &String, &T),
) {
    if values.len() <= super::virtual_rows::VIRTUALIZE_ABOVE {
        for (name, value) in values {
            paint(ui, name, value);
        }
        return;
    }
    use std::hash::{Hash, Hasher};
    let entries: Vec<_> = values.iter().collect();
    let mut revision = std::collections::hash_map::DefaultHasher::new();
    schema.hash(&mut revision);
    for &(name, value) in &entries {
        (name, units(value)).hash(&mut revision);
    }
    super::virtual_rows::show(
        ui,
        slot,
        owner,
        revision.finish(),
        entries.len(),
        |i| units(entries[i].1),
        |i| egui::Id::new(entries[i].0),
        |ui, i| {
            let (name, value) = entries[i];
            paint(ui, name, value);
        },
    );
}

fn show_sg_rows(
    ui: &mut egui::Ui,
    owner: egui::Id,
    revision: u64,
    params: &[graphon_render::shader_graph::SgParam],
    mut row: impl FnMut(&mut egui::Ui, &graphon_render::shader_graph::SgParam),
) {
    super::virtual_rows::show(
        ui,
        "sg properties",
        owner,
        revision,
        params.len(),
        |i| {
            let p = &params[i];
            if let Some(n) = p.count {
                1 + usize::from(n)
            } else if matches!(p.default, SgParamValue::Texture(_)) {
                3
            } else {
                1
            }
        },
        |i| egui::Id::new(&params[i].name),
        |ui, i| row(ui, &params[i]),
    );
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
    owner: egui::Id,
    graph_params: &[graphon_render::shader_graph::SgParam],
) {
    use graphon_render::shader_graph::SgParamValue;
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
            uid,
            owner,
            graph_params,
        );
        return;
    }
    // Оверрайды пишутся поверхности (41d): без оверрайда — сидировка,
    // apply материализует её вместе со значениями. Inline — единственный
    // адрес значений (общего ассета нет, как MPB у Unity).
    // Фолбэк строки — дефолты графа (пустая карта).
    show_sg_rows(
        ui,
        owner,
        session.details.shader_rows.revision,
        graph_params,
        |ui, p| {
            let overridden = sm.sg_params.contains_key(&p.name);
            let mut value = sm
                .sg_params
                .get(&p.name)
                .cloned()
                .unwrap_or_else(|| p.default.clone());
            if let Some(_n) = p.count {
                // Массив (42f): элементы — скалярные оверрайды name[j].
                if array_override_rows_ui(ui, p, &mut sm.sg_params) {
                    *dirty_surface = true;
                }
                return;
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
                // SG22b: общий редактор значений (все типы + слайдер).
                if crate::sg_blackboard::param_value_ui(
                    ui,
                    egui::Id::new("sg_param").with(&p.name),
                    &mut value,
                    Some(world),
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
        },
    );
}

/// Свойства шейдера при назначенном .gmat (Unity-модель общих материалов):
/// правка значения на одном объекте пишется в sg_params АССЕТА —
/// все пользователи материала обновляются (рабочая копия → один цикл
/// записи save_material_asset в конце кадра). Фолбэк строки: дефолты
/// графа < мердж цепочки .gsm < sg_params ассета. «•» — явное значение в
/// ассете, «сброс» возвращает дефолт. Локальные оверрайды
/// поверхности (per-renderer) мержатся поверх ассета в extract и
/// редактируются построчно блоком «Локальные оверрайды поверхности»
/// внизу: «сброс» снимает ключ, «в ассет» переносит значение в общий
/// материал.
fn sg_params_asset_rows_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    sm: &mut crate::world::SurfaceMat,
    dirty_surface: &mut bool,
    uid: u64,
    owner: egui::Id,
    graph_params: &[graphon_render::shader_graph::SgParam],
) {
    use graphon_render::shader_graph::SgParamValue;
    let (Some(rel), Some(source)) = (world.material_paths.get(&uid), world.materials.get(&uid))
    else {
        // Ассет потерян — material_section показывает «Материал потерян».
        return;
    };
    let mut working = std::borrow::Cow::Borrowed(source);
    show_sg_rows(
        ui,
        owner,
        session.details.shader_rows.revision,
        graph_params,
        |ui, p| {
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
                .unwrap_or_else(|| p.default.clone());
            if let Some(_n) = p.count {
                // Массив (42f): элементы — скалярные значения «name[j]» в ассете.
                let edits = array_edits_ui(ui, p, &working.sg_params);
                if !edits.is_empty() {
                    apply_array_edits(&mut working.to_mut().sg_params, edits);
                }
                return;
            }
            let mut edit: Option<SgParamValue> = None;
            let mut reset = false;
            ui.horizontal(|ui| {
            ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
            let name_resp = ui.label(&p.name);
            if let Some(d) = &p.desc {
                name_resp.on_hover_text(d);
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
                Some(world),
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
                working.to_mut().sg_params.insert(p.name.clone(), v);
            }
            if reset {
                working.to_mut().sg_params.remove(&p.name);
            }
        },
    );
    // Локальные оверрайды поверхности (per-renderer, MPB-модель): мержатся
    // поверх ассета в extract, поэтому видны и редактируются построчно.
    // «сброс» снимает ключ (значение снова из ассета), «в ассет» переносит
    // значение в .gmat для всех пользователей — сохранится общим циклом
    // записи ниже. Ключи вне текущего графа (остались после его правки)
    // показываем без range/options — снять можно всегда.
    if !sm.sg_params.is_empty() {
        ui.separator();
        ui.horizontal(|ui| {
            ui.weak(format!(
                "Локальные оверрайды поверхности ({})",
                sm.sg_params.len()
            ));
            if ui
                .small_button("снять все")
                .on_hover_text(
                    "Убрать все per-object значения: объект снова следует общему материалу",
                )
                .clicked()
            {
                sm.sg_params.clear();
                *dirty_surface = true;
            }
        });
        // A BTreeMap is not rank-addressable. Borrow names/values for indexing;
        // clone only a displayed editable value; apply mutations after traversal.
        let mut actions = Vec::new();
        show_override_rows(
            ui,
            "local sg overrides",
            owner,
            session.details.shader_rows.revision,
            &sm.sg_params,
            |v| {
                if matches!(v, SgParamValue::Texture(_)) {
                    3
                } else {
                    1
                }
            },
            |ui, name, old_value| {
                let mut value = old_value.clone();
                let param = graph_params.iter().find(|p| &p.name == name);
                let keyworded = param.is_some_and(|p| {
                    p.is_static
                        && working.keywords.contains(&p.name)
                        && matches!(p.default, SgParamValue::Bool(_))
                });
                let mut edit: Option<SgParamValue> = None;
                let mut reset = false;
                let mut to_asset = false;
                ui.horizontal(|ui| {
                ui.monospace(egui::RichText::new("•").small());
                let name_resp = ui.label(name);
                if let Some(d) = param.and_then(|p| p.desc.as_deref()) {
                    name_resp.on_hover_text(d);
                }
                if keyworded {
                    let mut on = true;
                    ui.add_enabled(false, egui::Checkbox::without_text(&mut on))
                        .on_hover_text(
                            "Включён keyword’ом материала: значение форсится в true при резолве. Список Keywords — в окне материала (двойной клик по .gmat).",
                        );
                    ui.weak("keyword");
                } else if crate::sg_blackboard::param_value_ui(
                    ui,
                    egui::Id::new("sg_param_local").with(&name),
                    &mut value,
                    Some(world),
                    param.and_then(|p| p.range),
                    false,
                    param.and_then(|p| p.options.as_deref()),
                    true,
                ) {
                    edit = Some(value.clone());
                }
                if ui
                    .small_button("сброс")
                    .on_hover_text("Снять локальный оверрайд: значение снова из общего материала")
                    .clicked()
                {
                    reset = true;
                }
                if ui
                    .small_button("в ассет")
                    .on_hover_text("Перенести значение в .gmat для всех пользователей материала")
                    .clicked()
                {
                    to_asset = true;
                }
            });
                // Трансформ UV текстурного оверрайда — строками под полем.
                if let SgParamValue::Texture(t) = &mut value {
                    ui.horizontal(|ui| {
                        ui.add_space(20.0);
                        ui.vertical(|ui| {
                            if crate::sg_blackboard::texture_transform_ui(
                                ui,
                                egui::Id::new("sg_param_local_tr").with(&name),
                                t,
                            ) {
                                edit = Some(SgParamValue::Texture(t.clone()));
                            }
                        });
                    });
                }
                if edit.is_some() || reset || to_asset {
                    actions.push((name.clone(), edit, reset, to_asset));
                }
            },
        );
        for (name, edit, reset, to_asset) in actions {
            if let Some(v) = edit {
                sm.sg_params.insert(name.clone(), v);
                *dirty_surface = true;
            }
            if reset {
                sm.sg_params.remove(&name);
                *dirty_surface = true;
            }
            if to_asset {
                if let Some(v) = sm.sg_params.remove(&name) {
                    working.to_mut().sg_params.insert(name, v);
                    *dirty_surface = true;
                }
            }
        }
    }
    if let std::borrow::Cow::Owned(changed) = working {
        let rel = rel.clone();
        save_material_asset(world, session, &rel, changed);
    }
}

/// Визуальный скрипт (23b) и поведения (этап 23) в одной секции:
/// статус/снятие/открытие графа + список поведений с добавлением/удалением.
pub(crate) fn script_behaviors_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    edits: &mut ObjectInspectorDraft,
) {
    let section_top = ui.cursor().min;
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
    // DnD .geb из браузера на секцию «Скрипт и поведения»: назначение
    // ассета объекту тем же путём, что дроп на выделенную сущность
    // (session.assign_behavior — существующая мутация и undo).
    let section_rect = egui::Rect::from_min_max(section_top, ui.min_rect().max);
    if let Some(drag) = asset_drop_target(
        ui,
        section_rect,
        &[crate::content_browser::AssetKind::BehaviorGraph],
        |rel| !rel.is_empty(),
        "Назначить скрипт",
    ) {
        match world.load_behavior_graph(&drag.key) {
            Ok(uid) => {
                session.assign_behavior(world, idx, Some(uid));
                session.add_toast(
                    crate::toast::Kind::Success,
                    format!("Скрипт «{}» назначен объекту", drag.label),
                );
            }
            Err(e) => {
                log::warn!("визуальный скрипт «{}»: {e}", drag.label);
                session.add_toast(
                    crate::toast::Kind::Error,
                    format!("Скрипт «{}» не назначен: {e}", drag.label),
                );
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
            egui::ComboBox::from_label("Покрытие для шин")
                .selected_text(params.vehicle_surface.label())
                .show_ui(ui, |ui| {
                    for surface in graphon_physics::VehicleSurface::ALL {
                        dirty |= ui
                            .selectable_value(&mut params.vehicle_surface, surface, surface.label())
                            .changed();
                    }
                });
            let (default_long, default_lat) = params
                .vehicle_surface
                .grip(params.friction.unwrap_or(graphon_physics::FRICTION));
            dirty |= drag_opt_f32(
                ui,
                "Сцепление шин продольное",
                &mut params.vehicle_grip_longitudinal,
                default_long,
                0.01,
            );
            dirty |= drag_opt_f32(
                ui,
                "Сцепление шин поперечное",
                &mut params.vehicle_grip_lateral,
                default_lat,
                0.01,
            );
            for value in [
                &mut params.vehicle_grip_longitudinal,
                &mut params.vehicle_grip_lateral,
            ] {
                if let Some(grip) = value.as_mut() {
                    let safe = if grip.is_finite() {
                        grip.clamp(0.0, 4.0)
                    } else {
                        0.0
                    };
                    if *grip != safe {
                        *grip = safe;
                        dirty = true;
                    }
                }
            }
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
pub(crate) fn physics_section(ui: &mut egui::Ui, world: &mut World, edits: &mut ObjectInspectorDraft) {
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
    section_ui(ui, "obj_joints", "Связи", |ui| {
        let objects = &world.instances;
        let candidates_present = objects
            .iter()
            .any(|o| o.physics.is_some() && o.id != self_id);
        let touched: Vec<_> = world
            .physics_joints
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, j)| j.a == self_id || j.b == self_id)
            .collect();
        // Keep only borrowed names and only when joints are actually rendered.
        let names: std::collections::HashMap<_, _> = if touched.is_empty() {
            Default::default()
        } else {
            objects.iter().map(|o| (o.id, o.name.as_str())).collect()
        };
        let mut dirty = false;
        let mut delete: Option<usize> = None;
        let mut add_other: Option<u64> = None;
        if touched.is_empty() {
            ui.small(if !candidates_present {
                "нет других тел с физикой"
            } else {
                "связей нет"
            });
        }
        for (ji, j0) in &touched {
            let other = if j0.a == self_id { j0.b } else { j0.a };
            let self_name = objects[idx].name.as_str();
            let other_name = names
                .get(&other)
                .map(|&name| std::borrow::Cow::Borrowed(name))
                .unwrap_or_else(|| format!("#{other}").into());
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
        if candidates_present {
            ui.horizontal(|ui| {
                ui.label("＋ Джойнт с…");
                egui::ComboBox::from_id_salt("joint_add")
                    .selected_text("выбрать тело")
                    .show_ui(ui, |ui| {
                        for o in objects
                            .iter()
                            .filter(|o| o.physics.is_some() && o.id != self_id)
                        {
                            if ui.selectable_label(false, &o.name).clicked() {
                                add_other = Some(o.id);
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

#[cfg(test)]
#[path = "virtual_material_tests.rs"]
mod virtual_material_tests;
