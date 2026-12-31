//! Инспектор объекта: ObjectEdits, inspect_object*, трансформы/LOD/кастом-параметры/поверхности/текстурные слоты (этап R10: механический вынос без изменения логики).
use super::*;

/// Reusable controls for immediate-mode widgets, not an undo snapshot. A section
/// synchronizes its variable-size inputs only when opened. No WorldObject is stored here.
#[derive(Default)]
pub(crate) struct ObjectInspectorDraft {
    source: Option<(u64, u64)>, // scene serial + stable object ID, not its index
    pub(crate) name_edit: String,
    pub(crate) dirty_name: bool,
    /// Трансформ в авторских единицах: позиция, поворот в градусах
    /// (модель хранит радианы, порядок YXZ), масштаб.
    pub(crate) pos: Vec3,
    pub(crate) rot_deg: Vec3,
    pub(crate) scale: Vec3,
    pub(crate) dirty_transform: bool,
    /// Выделенная поверхность (41d): индекс + рабочая копия материала.
    /// Оверрайда нет — копия сидируется материалом объекта (секция рендерит
    /// его), первая правка материализует оверрайд; None — у меша нет
    /// поверхностей (не бывает, защита).
    pub(crate) surface: Option<(u32, crate::world::SurfaceMat)>,
    pub(crate) dirty_surface: bool,
    // At most the selected .gmat, synchronized against the current registry (including hot reload).
    pub(crate) material_working_key: Option<(u64, u64)>, // (material UID, registry revision)
    pub(crate) material_working: Option<(String, crate::graphon_material::GraphonMaterial)>,
    /// Кастомные параметры выделенной поверхности (42c): индекс + рабочая
    /// копия оверрайдов значений (пустая карта = сброс на дефолты).
    pub(crate) surface_params: Option<(u32, BTreeMap<String, f32>)>,
    pub(crate) dirty_surface_params: bool,
    pub(crate) physics: Option<graphon_physics::BodyParams>,
    pub(crate) dirty_physics: bool,
    /// Источник навмеша (_walk): скрыт из render/GI/physics.
    pub(crate) nav_source: bool,
    pub(crate) dirty_nav_source: bool,
    /// Рабочая копия оверрайда переменных скрипта (34d).
    pub(crate) script_params: BTreeMap<String, crate::behavior_graph::BgValue>,
    pub(crate) dirty_script_params: bool,
    /// Теги геймплея (этап 45). Здоровье — не поле объекта: боевой слой
    /// живёт на переменных графа (обычно «hp» в .geb).
    pub(crate) tags: Vec<String>,
    pub(crate) dirty_tags: bool,
    /// Принудительный LOD-уровень (49c): None — авто.
    pub(crate) lod_override: Option<u8>,
    pub(crate) dirty_lod: bool,
    /// Режим reflection-проб объекта (этап Г; Unity ReflectionProbeUsage):
    /// blend (дефолт) / off / simple + якорная проба (id ноды, 0 — нет).
    pub(crate) refl_probes: crate::world::ReflectionProbeUsage,
    pub(crate) refl_probe_anchor: u64,
    pub(crate) dirty_refl_probes: bool,
    /// Слой объекта (ПР2): индекс в слоях проекта (0 — «default»).
    pub(crate) layer: u8,
    pub(crate) dirty_layer: bool,
    /// Ragdoll (В2-15): скин-нода в Play становится физической куклой.
    pub(crate) ragdoll: bool,
    pub(crate) dirty_ragdoll: bool,
    /// Игровой UI (канвас .gui): рабочая копия компонента. Секция рисуется
    /// только при наличии («＋Canvas» или DnD .gui); правки коммитятся с
    /// пересборкой рантайма UI (world/ui.rs rebuild_ui).
    pub(crate) canvas: Option<crate::scene::SceneCanvas>,
    pub(crate) dirty_canvas: bool,
    /// Звуковые поверхности (footsteps): поверхность объекта по умолчанию,
    /// привязки submesh по имени/индексу и режим vertex paint. Правки —
    /// авторские данные объекта, едут в undo-снимок и .ges.
    pub(crate) sound_default: String,
    pub(crate) sound_by_name: BTreeMap<String, String>,
    pub(crate) sound_by_index: BTreeMap<u32, String>,
    pub(crate) sound_vertex_paint: bool,
    pub(crate) dirty_sound_surfaces: bool,
    /// Риг шагов: None — система выключена (как в .ges).
    pub(crate) footsteps: Option<crate::scene::FootstepRig>,
    pub(crate) dirty_footsteps: bool,
    pub(crate) interactable: Option<crate::scene::Interactable>,
    pub(crate) dirty_interactable: bool,
    pub(crate) gameplay: crate::scene::GameplayComponents,
    pub(crate) dirty_gameplay: bool,
}

#[cfg(test)]
std::thread_local!(static UNDO_SNAPSHOTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

fn capture_object(object: &WorldObject) -> WorldObject {
    #[cfg(test)]
    UNDO_SNAPSHOTS.with(|n| n.set(n.get() + 1));
    object.clone()
}

/// A real edit transaction exists only after a widget changes an authored field.
struct ObjectEdits {
    before: WorldObject,
    draft: ObjectInspectorDraft,
}

fn sync_value<T: PartialEq + Clone>(dst: &mut T, src: &T) {
    if dst != src {
        dst.clone_from(src);
    }
}

impl ObjectInspectorDraft {
    fn begin(&mut self, serial: u64, obj: &WorldObject) {
        let source = Some((serial, obj.id));
        if self.source != source {
            *self = Self { source, ..Self::default() };
        }
        // Physics uses just this Copy field. Other tabs prepare only their own inputs.
        self.physics = obj.physics;
    }

    fn sync_node(&mut self, obj: &WorldObject) {
        let (pos, rot, scale) = decompose_trs(obj.instance.transform);
        self.pos = pos;
        self.rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
        self.scale = scale;
        sync_value(&mut self.name_edit, &obj.name);
        self.nav_source = obj.nav_source;
        self.lod_override = obj.instance.lod_override;
        self.refl_probes = obj.instance.reflection_probes;
        self.refl_probe_anchor = obj.instance.reflection_probe_anchor;
        self.layer = obj.layer;
        self.ragdoll = obj.ragdoll;
    }

    fn sync_surface(&mut self, obj: &WorldObject, surface: Option<u32>) {
        let Some(si) = surface else {
            self.surface = None;
            self.surface_params = None;
            return;
        };
        let mesh = &obj.instance;
        let (material, params, asset, material_params, transparent) = match mesh.surface_mats.get(&si) {
            Some(m) => (m.material, &m.sg_params, m.material_asset, &m.material_params, m.transparent),
            None => (mesh.material, &mesh.sg_params, mesh.material_asset, &mesh.material_params, mesh.transparent),
        };
        let (index, draft) = self.surface.get_or_insert_with(|| (si, crate::world::SurfaceMat {
            material, sg_params: Default::default(), material_asset: asset,
            material_params: Default::default(), transparent,
        }));
        *index = si;
        draft.material = material;
        draft.material_asset = asset;
        draft.transparent = transparent;
        sync_value(&mut draft.sg_params, params);
        sync_value(&mut draft.material_params, material_params);
        if let Some(params) = mesh.surface_params.get(&si) {
            let (index, draft) = self.surface_params.get_or_insert_with(|| (si, BTreeMap::new()));
            *index = si;
            sync_value(draft, params);
        } else {
            self.surface_params = None;
        }
    }

    fn sync_sound(&mut self, obj: &WorldObject) {
        sync_value(&mut self.sound_default, &obj.sound_surfaces.default);
        sync_value(&mut self.sound_by_name, &obj.sound_surfaces.by_name);
        sync_value(&mut self.sound_by_index, &obj.sound_surfaces.by_index);
        self.sound_vertex_paint = obj.sound_surfaces.vertex_paint;
        sync_value(&mut self.footsteps, &obj.footsteps);
    }

    pub(crate) fn sync_script(&mut self, obj: &WorldObject) {
        if !self.dirty_script_params {
            sync_value(&mut self.script_params, &obj.script_params);
        }
    }

    pub(crate) fn sync_gameplay(&mut self, obj: &WorldObject) {
        sync_value(&mut self.gameplay, &obj.gameplay);
    }

    #[cfg(test)]
    pub(crate) fn testing_draft(serial: u64, obj: &WorldObject) -> Self {
        let mut draft = Self::default();
        draft.begin(serial, obj);
        draft.sync_node(obj);
        draft
    }

    fn has_edits(&self) -> bool {
        self.dirty_name
            || self.dirty_transform
            || self.dirty_physics
            || self.dirty_nav_source
            || self.dirty_script_params
            || self.dirty_tags
            || self.dirty_surface
            || self.dirty_surface_params
            || self.dirty_lod
            || self.dirty_refl_probes
            || self.dirty_layer
            || self.dirty_ragdoll
            || self.dirty_canvas
            || self.dirty_sound_surfaces
            || self.dirty_footsteps
            || self.dirty_interactable
            || self.dirty_gameplay
    }

    /// May be called every frame: idle drawing neither allocates a transaction nor
    /// snapshots the entity. Validate identity in case a direct action replaced it.
    pub(crate) fn apply(mut self, world: &mut World, idx: usize, session: &mut EditorSession) {
        if !self.has_edits() { return; }
        let Some(obj) = world.instances.get(idx) else { return };
        if self.source != Some((world.scene_serial, obj.id)) { return; }
        // Empty names are rejected and controls can signal a change to the same value.
        // Such input is not an edit: no undo, dirty scene, expensive capture or rebuild.
        self.dirty_name &= !self.name_edit.trim().is_empty() && self.name_edit != obj.name;
        if self.dirty_transform {
            let (pos, rot, scale) = decompose_trs(obj.instance.transform);
            let rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
            self.dirty_transform = (self.pos, self.rot_deg, self.scale) != (pos, rot_deg, scale);
        }
        if self.dirty_physics { self.dirty_physics = self.physics != obj.physics; }
        if self.dirty_refl_probes {
            self.dirty_refl_probes = (self.refl_probes, self.refl_probe_anchor)
                != (obj.instance.reflection_probes, obj.instance.reflection_probe_anchor);
        }
        if !self.has_edits() { return; }
        let transaction = {
            let _timing = crate::inspector_cpu::scope(crate::inspector_cpu::Section::Draft);
            ObjectEdits { before: capture_object(obj), draft: self }
        };
        transaction.commit(world, idx, session);
    }

    fn finish(self: Box<Self>, world: &mut World, idx: usize, session: &mut EditorSession) {
        if self.has_edits() {
            (*self).apply(world, idx, session);
            // Returning a dirty buffer to the cache would replay an input next frame.
        } else {
            session.details.object_draft = Some(self);
        }
    }
}

impl ObjectEdits {
    fn commit(self, world: &mut World, idx: usize, session: &mut EditorSession) {
        let _timing = crate::inspector_cpu::scope(crate::inspector_cpu::Section::Apply);
        let draft = self.draft;
        // Переименование больше ничего не ребиндит: дети ссылаются на
        // родителя по стабильному id (этап 14a).
        if draft.dirty_name && !draft.name_edit.trim().is_empty() {
            world.instances[idx].name = draft.name_edit;
        }
        if draft.dirty_script_params && world.instances[idx].script_params != draft.script_params {
            world.instances[idx].script_params = draft.script_params;
        }
        if draft.dirty_tags && world.instances[idx].tags != draft.tags {
            world.instances[idx].tags = draft.tags;
            // Теговый слой изменён вручную — кэш find_by_tag протух.
            world.tag_version += 1;
        }
        if draft.dirty_layer && world.instances[idx].layer != draft.layer {
            world.instances[idx].layer = draft.layer;
        }
        if draft.dirty_nav_source && world.instances[idx].nav_source != draft.nav_source {
            world.instances[idx].nav_source = draft.nav_source;
        }
        if draft.dirty_ragdoll && world.instances[idx].ragdoll != draft.ragdoll {
            world.instances[idx].ragdoll = draft.ragdoll;
        }
        {
            let obj = &mut world.instances[idx];
            if draft.dirty_surface {
                if let Some((si, sm)) = draft.surface {
                    obj.instance.surface_mats.insert(si, sm);
                }
            }
            if draft.dirty_surface_params {
                if let Some((si, map)) = draft.surface_params {
                    // Пустая карта — сброс оверрайдов значений (дефолты).
                    if map.is_empty() {
                        obj.instance.surface_params.remove(&si);
                    } else {
                        obj.instance.surface_params.insert(si, map);
                    }
                }
            }
            if draft.dirty_lod {
                obj.instance.lod_override = draft.lod_override;
            }
            if draft.dirty_refl_probes {
                obj.instance.reflection_probes = draft.refl_probes;
                obj.instance.reflection_probe_anchor = draft.refl_probe_anchor;
            }
            if draft.dirty_physics {
                obj.physics = draft.physics;
            }
            if draft.dirty_canvas {
                obj.canvas = draft.canvas;
            }
            if draft.dirty_sound_surfaces {
                obj.sound_surfaces.default = draft.sound_default;
                obj.sound_surfaces.by_name = draft.sound_by_name;
                obj.sound_surfaces.by_index = draft.sound_by_index;
                obj.sound_surfaces.vertex_paint = draft.sound_vertex_paint;
            }
            if draft.dirty_footsteps {
                obj.footsteps = draft.footsteps;
            }
            if draft.dirty_interactable {
                obj.interactable = draft.interactable;
            }
            if draft.dirty_gameplay {
                obj.gameplay = draft.gameplay;
            }
        }
        if draft.dirty_canvas {
            // Состав канвасов сцены изменился — единый рантайм UI
            // пересобирается целиком (world/ui.rs rebuild_ui: глобальный
            // + канвасы сущностей).
            world.rebuild_ui();
        }
        if draft.dirty_transform {
            // Через мировой трансформ: у объекта с родителем он конвертируется
            // в локальную систему, дети перекопозируются.
            let rot_rad = vec3(
                draft.rot_deg.x.to_radians(),
                draft.rot_deg.y.to_radians(),
                draft.rot_deg.z.to_radians(),
            );
            let transform = trs(draft.pos, rot_rad, draft.scale);
            world.set_world_transform(idx, transform);
        }
        let after = capture_object(&world.instances[idx]);
        session.push_entity_edit(
            world,
            EntitySlot::Object(idx),
            EntityValue::Object(self.before),
            EntityValue::Object(after),
        );
        world.touch();
    }
}

/// Список .gui-ассетов (пикер канваса): сортированные rel-ключи.
pub(crate) fn gui_assets_of(world: &World) -> Vec<String> {
    let mut guis: Vec<String> = world
        .asset_db
        .by_rel
        .keys()
        .filter(|r| r.to_ascii_lowercase().ends_with(".gui"))
        .cloned()
        .collect();
    guis.sort();
    guis
}

/// Секция «Игровой UI» (Этап 3/4) — переиспользуемый виджет: пикер .gui,
/// «Снять», порядок перекрытия. `dirty` выставляется при любой правке;
/// применение и rebuild рантайма — на вызывающей стороне (inspect_object /
/// inspect_group / inspect_camera: правка коммитится общим снимком секции,
/// как у прочих полей инспектора).
pub(crate) fn canvas_section_ui(
    ui: &mut egui::Ui,
    world: &World,
    canvas: &mut Option<crate::scene::SceneCanvas>,
    dirty: &mut bool,
) {
    section_ui(ui, "node_canvas", "Игровой UI", |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label("канвас");
            let current = canvas.as_ref().map(|c| c.doc.clone()).unwrap_or_default();
            let mut picked = current.clone();
            let combo = egui::ComboBox::from_id_salt("node_canvas_pick")
                .width(86.0)
                .selected_text(if current.is_empty() {
                    "нет".to_string()
                } else {
                    crate::sg_blackboard::clip_middle(&current, 12)
                })
                .show_ui(ui, |ui| {
                    for rel in gui_assets_of(world) {
                        ui.selectable_value(&mut picked, rel.clone(), rel);
                    }
                });
            crate::content_browser::reveal_button(ui, &current);
            let combo_rect = combo.response.rect;
            if !current.is_empty() {
                combo.response.on_hover_text(&current);
            }
            // DnD .gui из браузера прямо на ComboBox — та же замена канваса,
            // что выбор из списка (порядок и биндинги сбрасываются, как у пикера).
            if let Some(drag) = asset_drop_target(
                ui,
                combo_rect,
                &[crate::content_browser::AssetKind::UiDocument],
                |rel| {
                    world.asset_db.by_rel.contains_key(rel)
                        && rel.to_ascii_lowercase().ends_with(".gui")
                },
                "Заменить канвас",
            ) {
                *canvas = Some(crate::scene::SceneCanvas {
                    view_model: String::new(),
                    item_templates: Vec::new(),
                    doc: drag.rel,
                    order: canvas.as_ref().map(|c| c.order).unwrap_or(0),
                    bindings: Vec::new(),
                });
                *dirty = true;
            }
            if picked != current {
                *canvas = Some(crate::scene::SceneCanvas {
                    view_model: String::new(),
                    item_templates: Vec::new(),
                    doc: picked,
                    order: canvas.as_ref().map(|c| c.order).unwrap_or(0),
                    bindings: Vec::new(),
                });
                *dirty = true;
            }
            if canvas.is_some() && ui.small_button("Снять").clicked() {
                *canvas = None;
                *dirty = true;
            }
        });
        if let Some(c) = canvas {
            ui.horizontal(|ui| {
                ui.label("порядок");
                let mut order = c.order;
                if ui
                    .add(egui::DragValue::new(&mut order).speed(1).prefix("z: "))
                    .changed()
                {
                    c.order = order;
                    *dirty = true;
                }
            });
            ui.small("события и свойства канваса адресуют эту сущность");
            // Data-binding (Этап 4.2): переменная графа → свойство элемента.
            // Синхронизатор пишет в Play после тиков; одна строка — одна
            // пара. Пустой var/path игнорируются синхронизатором.
            ui.separator();
            ui.small("биндинги: переменная графа → свойство");
            let mut remove: Option<usize> = None;
            // Ширины — доли доступной: секция живёт во футере узкой панели
            // «Иерархия» (дефолт 250 px), фиксированные 110+180 переполняли.
            let row_w = ui.available_width();
            let var_w = (row_w * 0.36).clamp(48.0, 140.0);
            let path_w = (row_w * 0.46).clamp(70.0, 220.0);
            for (i, b) in c.bindings.iter_mut().enumerate() {
                let row = ui.horizontal(|ui| {
                    let mut var = b.var.clone();
                    let mut path = b.path.clone();
                    let v = ui
                        .add_sized([var_w, 18.0], egui::TextEdit::singleline(&mut var))
                        .changed();
                    ui.label("→");
                    let p = ui
                        .add_sized([path_w, 18.0], egui::TextEdit::singleline(&mut path))
                        .changed();
                    if v {
                        b.var = var;
                    }
                    if p {
                        b.path = path;
                    }
                    v || p
                });
                if row.inner {
                    *dirty = true;
                }
                if ui.small_button("✕").clicked() {
                    remove = Some(i);
                }
            }
            if let Some(i) = remove {
                c.bindings.remove(i);
                *dirty = true;
            }
            if ui.small_button("+ биндинг").clicked() {
                c.bindings.push(crate::scene::CanvasBinding {
                    var: "hp".into(),
                    path: "bar.progress_bar.value".into(),
                    ..Default::default()
                });
                *dirty = true;
            }
            ui.separator();
            ui.small("ViewModel (.guivm)");
            if ui
                .text_edit_singleline(&mut c.view_model)
                .on_hover_text(
                    "Путь к схеме типов относительно assets/; пусто — автоматическая схема",
                )
                .changed()
            {
                *dirty = true;
            }
            ui.small("Шаблоны элементов (.guit)");
            let mut remove_template = None;
            for (index, mount) in c.item_templates.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("Шаблон {}", index + 1));
                    if ui.small_button("✕").clicked() {
                        remove_template = Some(index);
                    }
                });
                ui.small("Свойство List / контейнер .gui / файл .guit");
                if ui
                    .text_edit_singleline(&mut mount.collection)
                    .on_hover_text("Имя list-свойства ViewModel")
                    .changed()
                {
                    *dirty = true;
                }
                if ui
                    .text_edit_singleline(&mut mount.host)
                    .on_hover_text("Имя элемента-контейнера из .gui")
                    .changed()
                {
                    *dirty = true;
                }
                if ui
                    .text_edit_singleline(&mut mount.template)
                    .on_hover_text("Путь к .guit относительно assets/")
                    .changed()
                {
                    *dirty = true;
                }
                ui.horizontal(|ui| {
                    ui.label("Шаг, px");
                    if ui
                        .add(
                            egui::DragValue::new(&mut mount.row_step)
                                .range(0.0..=10000.0)
                                .speed(1.0),
                        )
                        .changed()
                    {
                        *dirty = true;
                    }
                });
            }
            if let Some(index) = remove_template {
                c.item_templates.remove(index);
                *dirty = true;
            }
            if ui.small_button("+ шаблон").clicked() {
                c.item_templates.push(graphon_ui::UiItemTemplateMount {
                    collection: "items".into(),
                    host: "inventory".into(),
                    template: "ui/templates/inventory_slot.guit".into(),
                    row_step: 38.0,
                });
                *dirty = true;
            }
        } else {
            ui.small("нет (пикер выше или DnD .gui из браузера на сущность)");
        }
    });
}

/// Legacy all-sections view used by direct inspector callers.
#[allow(dead_code)]
pub(crate) fn inspect_object(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
) {
    inspect_object_category(ui, world, idx, session, crate::details::InspectorCategory::All);
}

pub(crate) fn inspect_object_category(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
    category: crate::details::InspectorCategory,
) {
    use crate::details::InspectorCategory as Cat;
    let Some(obj) = world.instances.get(idx) else { return };
    let skinned = world.meshes.skin_of(obj.instance.mesh).is_some();
    // Viewport DnD also uses the selected surface, even while the Material
    // category is hidden. Retain the cheap index normalization for every filter.
    let surface_count = world.meshes.asset(obj.instance.mesh).surface_count();
    if session
        .selected_surface
        .is_none_or(|s| s as usize >= surface_count)
    {
        session.selected_surface = Some(0);
    }
    if !prefab_section(ui, world, session, idx) {
        return;
    }
    // Общая секция ноды (как у Unigine): имя + видимость, тип, id.
    let mut edits = {
        let _timing = crate::inspector_cpu::scope(crate::inspector_cpu::Section::Selection);
        let mut edits = session.details.object_draft.take().unwrap_or_default();
        edits.begin(world.scene_serial, &world.instances[idx]);
        edits.sync_node(&world.instances[idx]);
        edits
    };
    object_identity_ui(ui, world, session, idx, &mut edits);

    // A single dispatch path: “All” presents the very same controls and IDs.
    for group in Cat::groups().filter(|group| category == Cat::All || *group == category) {
        if group == Cat::Animation && !skinned {
            if category != Cat::All {
                ui.weak("Анимация доступна для меша со скелетом.");
            }
            continue;
        }
        if category == Cat::All {
            ui.separator();
            ui.strong(group.label());
        }
        ui.push_id(group.key(), |ui| match group {
            Cat::General => general_object_ui(ui, world, idx, session, &mut edits),
            Cat::Geometry => geometry_object_ui(ui, world, idx, session, &mut edits),
            Cat::Material => material_object_ui(ui, world, idx, session, &mut edits),
            Cat::Animation => animation_object_ui(ui, world, idx, &mut edits),
            Cat::Behavior => behavior_object_ui(ui, world, idx, session, &mut edits),
            Cat::Audio => footsteps_section_ui(ui, world, idx, &mut edits),
            Cat::All => unreachable!("only concrete categories have inspector sections"),
        });
    }
    edits.finish(world, idx, session);
}

fn general_object_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
    edits: &mut ObjectInspectorDraft,
) {
    // Слой (ПР2): индекс в слоях проекта — в Play переводится в
    // collision_layer тела. Имена — из project.gproj, пустое — «Слой N».
    ui.horizontal(|ui| {
        ui.label("Слой");
        let before = edits.layer;
        egui::ComboBox::from_id_salt("obj_layer")
            .selected_text(world.project.layer_label(edits.layer as usize))
            .show_ui(ui, |ui| {
                for i in 0..crate::project::LAYER_COUNT {
                    ui.selectable_value(&mut edits.layer, i as u8, world.project.layer_label(i));
                }
            });
        if edits.layer != before {
            edits.dirty_layer = true;
        }
    });
    let mut paste = false;
    section_ui(ui, "obj_transform", "Трансформ", |ui| {
        paste |= transform_clip_menu_ui(ui, session, edits.pos, edits.rot_deg, Some(edits.scale));
        transform_rows(ui, edits);
    });
    if paste {
        if let Some(cb) = session.transform_clipboard {
            cb.paste_into(&mut edits.pos, &mut edits.rot_deg, Some(&mut edits.scale));
            edits.dirty_transform = true;
        }
    }
    section_ui(ui, "obj_tags", "Теги", |ui| {
        sync_value(&mut edits.tags, &world.instances[idx].tags);
        ui.horizontal_wrapped(|ui| {
            ui.label("теги");
            let mut remove_i: Option<usize> = None;
            for (i, t) in edits.tags.iter().enumerate() {
                let known = world.project.tags.iter().any(|r| r == t);
                let label = if known {
                    format!("{t} ✕")
                } else {
                    format!("{t}? ✕")
                };
                let text = if known {
                    egui::RichText::new(label)
                } else {
                    egui::RichText::new(label).color(egui::Color32::GOLD)
                };
                let resp = ui
                    .add(egui::Button::new(text).small())
                    .on_hover_text(if known {
                        "Снять тег"
                    } else {
                        "Тега нет в словаре проекта — сцена предупредит при загрузке"
                    });
                if resp.clicked() {
                    remove_i = Some(i);
                }
            }
            if let Some(i) = remove_i {
                edits.tags.remove(i);
                edits.dirty_tags = true;
            }
        });
        // Добавление — отдельной строкой: в хвосте обёрнутого ряда чипов
        // комбобоксу не хватает ширины и его подпись срезается клипом.
        ui.horizontal(|ui| {
            ui.label("добавить");
            let mut add = String::new();
            egui::ComboBox::from_id_salt("obj_tag_add")
                .selected_text("из словаря…")
                .show_ui(ui, |ui| {
                    for t in &world.project.tags {
                        if !edits.tags.contains(t) {
                            ui.selectable_value(&mut add, t.clone(), t.as_str());
                        }
                    }
                });
            if !add.is_empty() {
                edits.tags.push(add);
                edits.dirty_tags = true;
            }
        });
    });
    if world.playing && !world.instances[idx].behavior_graph.is_empty() {
        ui.separator();
        ui.small("⚠ объект анимируется — transform перезаписывается каждый кадр");
    }
}

fn geometry_object_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
    edits: &mut ObjectInspectorDraft,
) {
    let mesh = world.meshes.name_of(world.instances[idx].instance.mesh);
    if let Some(path) = mesh.strip_prefix("file:") {
        ui.horizontal(|ui| {
            ui.label("Меш");
            crate::content_browser::reveal_button(ui, mesh);
            ui.add(egui::Label::new(path).truncate())
                .on_hover_text(path);
        });
    }
    // Тени (38a): та же undo-механика, что у «Видимость».
    ui.horizontal_wrapped(|ui| {
        let mut shadows = world.instances[idx].instance.cast_shadows;
        if ui.checkbox(&mut shadows, "Отбрасывает тени").changed() {
            let slot = EntitySlot::Object(idx);
            let before_v = world.get_entity(slot);
            world.instances[idx].instance.cast_shadows = shadows;
            world.touch();
            if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                session.push_entity_edit(world, slot, b, a);
            }
        }
        if ui
            .checkbox(&mut edits.nav_source, "Навмеш (_walk)")
            .on_hover_text("Только геометрия для запекания: без рендера, GI и физики")
            .changed()
        {
            edits.dirty_nav_source = true;
        }
    });
    // LOD (49c): принудительный уровень детализации (Авто/0..3).
    section_ui(ui, "obj_lod", "LOD", |ui| {
        lod_rows_ui(ui, world, idx, edits);
    });
    deformable_section_ui(ui, world, session, world.instances[idx].id);
}

fn material_object_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
    edits: &mut ObjectInspectorDraft,
) {
    let obj = &world.instances[idx];
    let obj_mesh = obj.instance.mesh;
    let obj_id = obj.id;
    // Поверхности (41d): слоты меша — выбор всегда активен, «Материал»
    // ниже правит выбранную поверхность.
    let surface_rows = {
        let _timing = crate::inspector_cpu::scope(crate::inspector_cpu::Section::Surfaces);
        session.details.surface_rows.resolve(world.scene_serial, obj_id, obj_mesh, &world.meshes)
    };
    surfaces_section(ui, world, session, idx, &surface_rows);
    let surface_title = session
        .selected_surface
        .and_then(|i| surface_rows.get(i as usize))
        .map_or("Материал", |r| r.material_title.as_str());
    section_ui(ui, "obj_material", surface_title, |ui| {
        edits.sync_surface(&world.instances[idx], session.selected_surface);
        material_section(ui, world, session, idx, edits);
    });
    // Reflection-пробы (этап Г плана «отражения объектами сцены»): режим
    // использования проб объектом (Unity ReflectionProbeUsage у
    // MeshRenderer) + якорная проба для Simple.
    section_ui(
        ui,
        "obj_refl_probes",
        "Пробы отражений",
        |ui| {
            refl_probes_rows_ui(ui, world, edits);
        },
    );
}

fn animation_object_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    edits: &mut ObjectInspectorDraft,
) {
    ui.horizontal_wrapped(|ui| {
        if ui.checkbox(&mut edits.ragdoll, "Ragdoll в Play").changed() {
            edits.dirty_ragdoll = true;
        }
        ui.small("физическая кукла из костей скелета");
    });
    // NLA-композиция (этап 53/57): назначение держит аниматор мира
    // (play_nla/stop_nla) — author_object пишет .ges из плейбека, так
    // что правка здесь сразу живая и переживает Ctrl+S. В ObjectEdits
    // не заводим: undo-снимки объектов плейбек не несут (как пульс
    // огней — рантайм-состояние), назначение/снятие не undoable.
    section_ui(ui, "obj_anim_nla", "Контроллер анимации", |ui| {
        anim_nla_row(ui, world, idx);
        anim_machine_row(ui, world, idx);
        anim_skeleton_row(ui, world, idx);
    });
}

fn behavior_object_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
    edits: &mut ObjectInspectorDraft,
) {
    section_ui(
        ui,
        "obj_interactable",
        "Взаимодействие",
        |ui| {
            sync_value(&mut edits.interactable, &world.instances[idx].interactable);
            let mut present = edits.interactable.is_some();
            if ui
                .checkbox(&mut present, "Компонент взаимодействия")
                .changed()
            {
                edits.interactable = present.then(crate::scene::Interactable::default);
                edits.dirty_interactable = true;
            }
            if let Some(component) = edits.interactable.as_mut() {
                edits.dirty_interactable |=
                    ui.checkbox(&mut component.enabled, "Доступно").changed();
                edits.dirty_interactable |= ui
                    .add(
                        egui::DragValue::new(&mut component.distance)
                            .speed(0.05)
                            .range(0.0..=100.0)
                            .prefix("Дальность, м "),
                    )
                    .changed();
                ui.label("Тип действия");
                egui::ComboBox::from_id_salt(("interaction_kind", world.instances[idx].id))
                    .selected_text(component.kind.label())
                    .show_ui(ui, |ui| {
                        for kind in [
                            crate::scene::InteractionKind::Press,
                            crate::scene::InteractionKind::Pickup,
                            crate::scene::InteractionKind::Use,
                            crate::scene::InteractionKind::Inspect,
                        ] {
                            edits.dirty_interactable |= ui
                                .selectable_value(&mut component.kind, kind, kind.label())
                                .changed();
                        }
                    });
                ui.label("Действие Input Action Map");
                edits.dirty_interactable |= ui
                    .add(egui::TextEdit::singleline(&mut component.action).desired_width(140.0))
                    .changed();
                if component.action.trim().is_empty() {
                    ui.colored_label(egui::Color32::YELLOW, "Не назначено действие ввода");
                }
                ui.label("Подсказка игроку");
                edits.dirty_interactable |= ui
                    .add(egui::TextEdit::singleline(&mut component.prompt).desired_width(140.0))
                    .changed();
                edits.dirty_interactable |= ui
                    .checkbox(&mut component.one_shot, "Одноразовое")
                    .changed();
                ui.label("Условие: Bool-переменная Behavior Graph объекта");
                edits.dirty_interactable |= ui
                    .add(
                        egui::TextEdit::singleline(&mut component.require_var)
                            .hint_text("Пусто = без условия")
                            .desired_width(170.0),
                    )
                    .changed();
                if !component.require_var.trim().is_empty() {
                    edits.dirty_interactable |= ui
                        .checkbox(&mut component.invert_requirement, "Требовать false")
                        .changed();
                }
                ui.label("Событие после успеха (необязательно)");
                edits.dirty_interactable |= ui
                    .add(
                        egui::TextEdit::singleline(&mut component.success_event)
                            .desired_width(170.0),
                    )
                    .changed();
                ui.label("Событие после отказа (необязательно)");
                edits.dirty_interactable |= ui
                    .add(
                        egui::TextEdit::singleline(&mut component.failure_event)
                            .desired_width(170.0),
                    )
                    .changed();
                let id = world.instances[idx].id;
                if let Some((distance, collider)) = world.interaction_trace(id) {
                    ui.small(format!(
                        "Play: в фокусе, {distance:.2} м, коллайдер #{collider}"
                    ));
                }
                if let Some(reason) = world.interaction_requirement_error(id, component) {
                    if world.playing {
                        ui.colored_label(egui::Color32::YELLOW, reason);
                    }
                }
                ui.small("Нужен физический коллайдер объекта или его дочерней ноды");
            }
        },
    );
    gameplay_components_section_ui(ui, world, idx, edits, &mut session.gameplay_schemas);
    section_ui(
        ui,
        "obj_script",
        "Скрипт и поведения",
        |ui| {
            edits.sync_script(&world.instances[idx]);
            script_behaviors_section(ui, world, session, idx, edits);
        },
    );
    // Игровой UI (канвас .gui): секция видна только когда канвас есть
    // («＋Canvas»-объект или DnD .gui из браузера); правки идут в общий
    // apply с rebuild_ui.
    if world.instances[idx].canvas.is_some() {
        sync_value(&mut edits.canvas, &world.instances[idx].canvas);
        canvas_section_ui(ui, world, &mut edits.canvas, &mut edits.dirty_canvas);
    }
    if vehicle_config_ref(world, &world.instances[idx]).is_some()
        && ui.link("Транспорт → Физика").clicked()
    {
        session.details.tab = crate::details::PanelTab::Physics;
    }
}

/// Вкладка «Физика» (PM3): тело/коллайдер/масса выделенного меша — те же
/// ObjectEdits/undo, что у прочих секций.
/// Строка назначения NLA-композиции скин-объекту: пикер .genla; назначение
/// идёт сразу в аниматор мира (`World::play_nla`/`stop_nla`) — монтаж играет
/// поверх слоёв клипов. Текущее значение — из плейбека аниматора (путь ассета
/// по `nla_paths`), поэтому назначения из нод «Играть NLA» тоже видны.
pub(crate) fn anim_nla_row(ui: &mut egui::Ui, world: &mut World, idx: usize) {
    ui.horizontal(|ui| {
        ui.label("NLA:").on_hover_text(
            "NLA-композиция (.genla): монтаж дорожек играет поверх слоёв клипов аниматора",
        );
        let current: Option<String> = world
            .animators
            .iter()
            .find(|a| a.instance == idx)
            .and_then(|a| a.nla.as_ref())
            .and_then(|pb| world.nla_paths.get(&pb.asset).cloned());
        match asset_pick_ui(
            ui,
            ui.id().with(("obj_nla", idx)),
            &[crate::content_browser::AssetKind::NlaComposition],
            current.as_deref(),
        ) {
            PickChange::Assign(rel) => {
                if let Err(e) = world.play_nla(idx, &rel) {
                    log::warn!("NLA «{rel}»: {e}");
                }
            }
            PickChange::Clear => world.stop_nla(idx),
            PickChange::None => {}
        }
    });
}

/// Строка «Аниматор:» — анимационная машина .geam: поле `animation_machine`
/// читалось при загрузке, но пикера в инспекторе не было. Назначение живое
/// (set_machine) и переживает Ctrl+S (author пишет из плейбека). touch —
/// здесь: set_machine рантайм-чист (ноды «Машина: назначить» звали бы его
/// в Play — как play_nla со своим touch внутри).
pub(crate) fn anim_machine_row(ui: &mut egui::Ui, world: &mut World, idx: usize) {
    ui.horizontal(|ui| {
        ui.label("Аниматор:").on_hover_text(
            "Анимационная машина (.geam): записи с кривыми смешивания, \
             переходы между ними гоняют скрипты",
        );
        let current: Option<String> = world
            .animators
            .iter()
            .find(|a| a.instance == idx)
            .and_then(|a| a.machine.as_ref())
            .and_then(|pb| world.machine_paths.get(&pb.asset).cloned());
        match asset_pick_ui(
            ui,
            ui.id().with(("obj_machine", idx)),
            &[crate::content_browser::AssetKind::AnimMachine],
            current.as_deref(),
        ) {
            PickChange::Assign(rel) => {
                if let Err(e) = world.set_machine(idx, &rel) {
                    log::warn!("машина «{rel}»: {e}");
                }
                world.touch();
            }
            PickChange::Clear => {
                world.clear_machine(idx);
                world.touch();
            }
            PickChange::None => {}
        }
    });
}

/// Строка «Скелет:» — явная привязка скелетного ассета .gskel/.gesk поверх
/// скелона скина: регдолл/ИК/NLA-оценка берут привязанный скелет при
/// совпадении раскладки (число костей + имена + родители), чужой — отказ
/// с подсказкой (ретаргет — отдельная задача). touch внутри assign/clear_skeleton.
pub(crate) fn anim_skeleton_row(ui: &mut egui::Ui, world: &mut World, idx: usize) {
    ui.horizontal(|ui| {
        ui.label("Скелет:").on_hover_text(
            "Скелет (.gskel/.gesk): регдолл/ИК/NLA оценивают им при совпадении \
             раскладки костей со скином (иначе отказ); пусто — скелет из скина \
             меша, как раньше",
        );
        let current: Option<String> = world
            .animators
            .iter()
            .find(|a| a.instance == idx)
            .and_then(|a| a.skeleton_asset)
            .and_then(|uid| world.skeleton_paths.get(&uid).cloned());
        match asset_pick_ui(
            ui,
            ui.id().with(("obj_skeleton", idx)),
            &[crate::content_browser::AssetKind::Skeleton],
            current.as_deref(),
        ) {
            PickChange::Assign(rel) => {
                if let Err(e) = world.assign_skeleton(idx, &rel) {
                    log::warn!("скелет «{rel}»: {e}");
                }
            }
            PickChange::Clear => world.clear_skeleton(idx),
            PickChange::None => {}
        }
    });
}

pub(crate) fn inspect_object_physics(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
) {
    if world.instances.get(idx).is_none() || !prefab_section(ui, world, session, idx) {
        return;
    }
    let mut edits = {
        let _timing = crate::inspector_cpu::scope(crate::inspector_cpu::Section::Selection);
        let mut edits = session.details.object_draft.take().unwrap_or_default();
        edits.begin(world.scene_serial, &world.instances[idx]);
        edits
    };
    section_ui(ui, "obj_physics", "Физика", |ui| {
        physics_section(ui, world, &mut edits);
    });
    joints_section(ui, world, idx);
    vehicle_section_ui(ui, world, &world.instances[idx], &mut edits);
    edits.finish(world, idx, session);
}

/// Бейдж префаб-инстанса (14b) с кнопкой возврата ноды. false — нода
/// возвращена, кадр инспектора завершён.
pub(crate) fn prefab_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
) -> bool {
    let Some(link) = world.link_of(world.instances[idx].id) else {
        return true;
    };
    // Обычные поля ниже правятся как у свободных объектов — история сама
    // уводит их в патчи (push_entity_edit).
    let source = world
        .prefab_instances
        .iter()
        .find(|i| i.instance_id == link.instance_id)
        .map(|i| i.source_path.clone())
        .unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("◈ префаб").weak());
        crate::content_browser::reveal_button(ui, &source);
        ui.small(crate::sg_blackboard::clip_middle(&source, 24))
            .on_hover_text(&source);
    });
    crate::editor::prefab_overrides::button(ui,world,link.instance_id);
    if ui.button("Вернуть ноду из префаба").clicked() {
        session.revert_entity(world, EntitySlot::Object(idx));
        return false;
    }
    ui.separator();
    true
}

/// Общая секция ноды у объекта: имя (переименование прыгуна не страшно:
/// анимация живёт по индексу), видимость (этап 24c: дубль глаза из
/// «Иерархии», та же undo), тип и id.
fn object_identity_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    edits: &mut ObjectInspectorDraft,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Имя");
        edits.dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut edits.name_edit).desired_width(150.0))
            .changed();
        let mut vis = world.instances[idx].enabled;
        if ui.checkbox(&mut vis, "Видимость").changed() {
            let slot = EntitySlot::Object(idx);
            let before_v = world.get_entity(slot);
            world.instances[idx].enabled = vis;
            world.touch();
            if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                session.push_entity_edit(world, slot, b, a);
            }
        }
    });
    type_id_rows_ui(
        ui,
        type_label_of(EntitySlot::Object(idx)),
        world.instances[idx].id,
    );
    ui.add_space(4.0);
}

/// Трансформ: позиция, поворот X/Y/Z (в градусах — авторская единица
/// сцены), масштаб — со сбросами ⟳. Заголовок-секция рисует вызывающий.
pub(crate) fn transform_rows(ui: &mut egui::Ui, edits: &mut ObjectInspectorDraft) {
    edits.dirty_transform |= drag_vec3_reset(ui, "Позиция", &mut edits.pos, 0.05, Vec3::ZERO);
    edits.dirty_transform |= drag_vec3_reset(ui, "Поворот°", &mut edits.rot_deg, 1.0, Vec3::ZERO);
    edits.dirty_transform |= drag_vec3_reset(ui, "Масштаб", &mut edits.scale, 0.05, Vec3::ONE);
}

/// LOD-уровень (49c): «Авто» — выбор по экранному размеру; фиксация — для
/// проверки переходов и «вечных» объектов. Пин ссылки `#base_LODk` ставит
/// то же поле при спавне/загрузке; комбо его показывает.
pub(crate) fn lod_rows_ui(ui: &mut egui::Ui, world: &World, idx: usize, edits: &mut ObjectInspectorDraft) {
    let count = world
        .meshes
        .asset(world.instances[idx].instance.mesh)
        .lod_count();
    ui.horizontal(|ui| {
        ui.label("Уровень");
        let labels = ["Авто", "0 (детально)", "1", "2", "3 (грубо)"];
        let current = edits.lod_override.map_or(0, |k| (k as usize + 1).min(4));
        egui::ComboBox::from_id_salt("obj_lod_override")
            .selected_text(labels[current])
            .show_ui(ui, |ui| {
                let mut chosen = current;
                for (i, l) in labels.iter().enumerate().take(1 + count.min(4)) {
                    ui.selectable_value(&mut chosen, i, *l);
                }
                if chosen != current {
                    edits.lod_override = if chosen == 0 {
                        None
                    } else {
                        Some((chosen - 1) as u8)
                    };
                    edits.dirty_lod = true;
                }
            });
    });
    if count <= 1 {
        ui.label(egui::RichText::new("у ассета нет уровней детализации").weak());
    }
}

/// Режим reflection-проб объекта (этап Г): Blend (авто, пробы по весу
/// объёма) / Off (выключены — остаётся SSR/небо) / Simple (только якорная
/// проба, пикер по нодам мира).
pub(crate) fn refl_probes_rows_ui(ui: &mut egui::Ui, world: &World, edits: &mut ObjectInspectorDraft) {
    ui.horizontal(|ui| {
        ui.label("Режим");
        let current = edits.refl_probes;
        let idx_of = |u: crate::world::ReflectionProbeUsage| match u {
            crate::world::ReflectionProbeUsage::Blend => 0usize,
            crate::world::ReflectionProbeUsage::Off => 1,
            crate::world::ReflectionProbeUsage::Simple => 2,
        };
        let labels = ["Blend (по объёму)", "Off", "Simple (якорь)"];
        egui::ComboBox::from_id_salt("obj_refl_probes_mode")
            .selected_text(labels[idx_of(current)])
            .show_ui(ui, |ui| {
                let mut chosen = idx_of(current);
                for (i, l) in labels.iter().enumerate() {
                    ui.selectable_value(&mut chosen, i, *l);
                }
                if chosen != idx_of(current) {
                    edits.refl_probes = match chosen {
                        1 => crate::world::ReflectionProbeUsage::Off,
                        2 => crate::world::ReflectionProbeUsage::Simple,
                        _ => crate::world::ReflectionProbeUsage::Blend,
                    };
                    edits.dirty_refl_probes = true;
                }
            });
    });
    if edits.refl_probes == crate::world::ReflectionProbeUsage::Simple {
        ui.horizontal(|ui| {
            ui.label("Якорь");
            let cur_name = world
                .reflection_probe_nodes
                .iter()
                .find(|v| v.id == edits.refl_probe_anchor)
                .map(|v| v.name.clone())
                .unwrap_or_else(|| "— не выбрана —".to_string());
            egui::ComboBox::from_id_salt("obj_refl_probe_anchor")
                .selected_text(cur_name)
                .show_ui(ui, |ui| {
                    let mut chosen = edits.refl_probe_anchor;
                    if ui.selectable_label(chosen == 0, "— нет —").clicked() {
                        chosen = 0;
                    }
                    for v in &world.reflection_probe_nodes {
                        if ui.selectable_label(chosen == v.id, &v.name).clicked() {
                            chosen = v.id;
                        }
                    }
                    if chosen != edits.refl_probe_anchor {
                        edits.refl_probe_anchor = chosen;
                        edits.dirty_refl_probes = true;
                    }
                });
        });
        if world.reflection_probe_nodes.is_empty() {
            ui.label(egui::RichText::new("в сцене нет проб отражений").weak());
        }
    }
}

/// DragValue одного кастомного параметра по типу слова (42a): f32 —
/// дробная скорость, i32/u32 — целые. true — значение изменено.
pub(crate) fn custom_value_widget_ui(
    ui: &mut egui::Ui,
    kind: crate::world::ParamKind,
    value: &mut f32,
) -> bool {
    match kind {
        crate::world::ParamKind::F32 => ui.add(egui::DragValue::new(value).speed(0.01)).changed(),
        crate::world::ParamKind::I32 => {
            let mut as_i32 = *value as i32;
            let hit = ui
                .add(egui::DragValue::new(&mut as_i32).speed(0.2))
                .changed();
            *value = as_i32 as f32;
            hit
        }
        crate::world::ParamKind::U32 => {
            let mut as_u32 = *value as u32;
            let hit = ui
                .add(egui::DragValue::new(&mut as_u32).speed(0.2))
                .changed();
            *value = as_u32 as f32;
            hit
        }
    }
}

/// Строки значений набора кастомных параметров (42c поверхностного, 42d
/// материального): имя + DragValue, фолбэк — значения назначенного
/// материала-ассета (43), затем дефолты layout'а. true — что-то изменено
/// (вызывающий пишет dirty/undo).
pub(crate) fn custom_value_rows_ui(
    ui: &mut egui::Ui,
    slot: &'static str,
    owner: egui::Id,
    params: &[crate::world::CustomParam],
    values: &mut BTreeMap<String, f32>,
    fallback: &BTreeMap<String, f32>,
) -> bool {
    let mut dirty = false;
    // These world layouts can be edited in place without a revision counter.
    let revision = if params.len() > super::virtual_rows::VIRTUALIZE_ABOVE {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for p in params {
            (&p.name, p.kind as u8).hash(&mut h);
        }
        h.finish()
    } else {
        0
    };
    super::virtual_rows::show(
        ui,
        slot,
        owner,
        revision,
        params.len(),
        |_| 1,
        |i| egui::Id::new(&params[i].name),
        |ui, i| {
            let p = &params[i];
            let mut value = values
                .get(&p.name)
                .copied()
                .or_else(|| fallback.get(&p.name).copied())
                .unwrap_or(p.default);
            let changed = ui
                .horizontal(|ui| {
                    ui.label(&p.name);
                    custom_value_widget_ui(ui, p.kind, &mut value)
                })
                .inner;
            if changed {
                values.insert(p.name.clone(), value);
                dirty = true;
            }
        },
    );
    dirty
}

/// Тип поверхности (Surface Options у Unity): непрозрачный в GBuffer,
/// прозрачный — forward-стекло. true — изменено.
pub(crate) fn surface_type_row_ui(ui: &mut egui::Ui, transparent: &mut bool) -> bool {
    let mut tag = if *transparent {
        "Прозрачный"
    } else {
        "Непрозрачный"
    };
    let mut picked = false;
    ui.horizontal(|ui| {
        ui.label("Тип")
            .on_hover_text("Непрозрачный — GBuffer; прозрачный — forward-стекло (бленд)");
        egui::ComboBox::from_id_salt("surf_type")
            .selected_text(tag)
            .show_ui(ui, |ui| {
                picked |= ui
                    .selectable_value(&mut tag, "Непрозрачный", "Непрозрачный")
                    .changed();
                picked |= ui
                    .selectable_value(&mut tag, "Прозрачный", "Прозрачный")
                    .changed();
            });
    });
    if picked {
        *transparent = tag == "Прозрачный";
    }
    picked
}

/// Срез альфы (Alpha Clipping у Unity): дискриминатор рендера — порог > 0
/// (mesh.wgsl:258, тени — вероятностный discard). Чекбокс ⇄ порог 0.5;
/// при снятии порог обнуляется. true — изменено.
pub(crate) fn alpha_clip_rows_ui(ui: &mut egui::Ui, alpha_cutoff: &mut f32) -> bool {
    let mut on = *alpha_cutoff > 0.0;
    let mut changed = false;
    ui.horizontal(|ui| {
        if ui
            .checkbox(&mut on, "Срез альфы")
            .on_hover_text("отбраковка по альфе карты альбедо (листва, решётки)")
            .changed()
        {
            *alpha_cutoff = if on { 0.5 } else { 0.0 };
            changed = true;
        }
    });
    if on {
        ui.horizontal(|ui| {
            ui.label("Порог")
                .on_hover_text("пиксели с альфой ниже порога отбраковываются");
            changed |= ui
                .add(
                    egui::DragValue::new(alpha_cutoff)
                        .speed(0.01)
                        .min_decimals(2)
                        .range(0.0..=1.0),
                )
                .changed();
        });
    }
    changed
}

/// Рендер-путь поверхности (общий для .gmat и inline): ряд комбо
/// «Отложенный/Forward»; при включённом срезе альфы — чекбокс «Hashed-альфа»
/// (Wyman'17: хэш-порог сохраняет покрытие на дистанции, шум добирает TAA;
/// действует на ОБОИХ путях: deferred — mesh.wgsl, forward — mesh_forward).
/// clip_on — срез включён (порог > 0): hashed живёт только в связке с ним.
/// Ниже — «Mesh blend» (depth fade, fade_distance в метрах): затухание
/// покрытия у пересечения с чужой геометрией; мягкое растворение — в связке
/// с hashed (fade-only материалу достаточно hashed без порога).
/// true — что-то изменено.
pub(crate) fn render_path_rows_ui(
    ui: &mut egui::Ui,
    forward: &mut bool,
    alpha_hashed: &mut bool,
    fade_distance: &mut f32,
    clip_on: bool,
) -> bool {
    let mut dirty = false;
    let tag = if *forward {
        "Forward"
    } else {
        "Отложенный"
    };
    let mut picked = false;
    ui.horizontal(|ui| {
        ui.label("Рендер-путь")
            .on_hover_text("Отложенный — GBuffer; Forward — shading во фрагменте (forward_lit), для листвы/alpha-test");
        egui::ComboBox::from_id_salt("surf_render_path")
            .selected_text(tag)
            .show_ui(ui, |ui| {
                picked |= ui.selectable_value(forward, false, "Отложенный").changed();
                picked |= ui.selectable_value(forward, true, "Forward").changed();
            });
    });
    dirty |= picked;
    if clip_on {
        dirty |= ui
            .checkbox(alpha_hashed, "Hashed-альфа")
            .on_hover_text("hashed alpha test (Wyman'17, scaled): порог среза = пространственный хэш — дальняя листва не взрывается в точки; остаточный шум добирает TAA. Работает и в отложенном пути")
            .changed();
    }
    ui.horizontal(|ui| {
        ui.label("Mesh blend, м").on_hover_text(
            "depth fade: покрытие гасится у пересечения с чужой геометрией (объект «врастает» в землю/стену); 0 — выкл. Мягкое растворение — с «Hashed-альфа» (без неё — ползущая жёсткая кромка); тени и SG-поверхности не фейдятся",
        );
        dirty |= ui
            .add(
                egui::DragValue::new(fade_distance)
                    .speed(0.01)
                    .min_decimals(2)
                    .range(0.0..=10.0),
            )
            .changed();
    });
    dirty
}

/// Блок тесселяции (общий для .gmat и inline-поверхности): подразделение
/// треугольников + выдавливание по слоту «Высота» (без него план кадра меш
/// не теселирует). Dynamic — пересчёт каждый кадр (анимированное смещение).
/// Стадия 2 — цепное повторное подразделение по близости камеры. Рендер
/// тесселирует только встроенный PBR-путь (shader == 0). true — изменено.
pub(crate) fn tess_rows_ui(
    ui: &mut egui::Ui,
    tess: &mut Option<graphon_render::tess::TessSettings>,
) -> bool {
    let mut dirty = false;
    let mut tess_on = tess.is_some();
    if ui.checkbox(&mut tess_on, "Тесселяция").changed() {
        *tess = tess_on.then(graphon_render::tess::TessSettings::default);
        dirty = true;
    }
    if let Some(tess) = tess {
        let mut factor = tess.factor as u32;
        if ui
            .add(
                egui::Slider::new(&mut factor, 1..=graphon_render::tess::MAX_TESS_FACTOR)
                    .text("подразделение"),
            )
            .changed()
        {
            tess.factor = factor as u8;
            dirty = true;
        }
        dirty |= drag_f32(ui, "Амплитуда высоты", &mut tess.height_scale, 0.005);
        dirty |= drag_f32(ui, "Смещение высоты", &mut tess.height_bias, 0.005);
        dirty |= drag_f32(ui, "Тайлинг высоты", &mut tess.uv_tiling, 0.05);
        let mut dynamic = tess.mode == graphon_render::tess::TessMode::Dynamic;
        if ui
            .checkbox(&mut dynamic, "Динамическая (пересчёт каждый кадр)")
            .changed()
        {
            tess.mode = if dynamic {
                graphon_render::tess::TessMode::Dynamic
            } else {
                graphon_render::tess::TessMode::Static
            };
            dirty = true;
        }
        // Стадия 2 цепной тесселяции: повторное подразделение выхода стадии 1
        // с второй октавой высоты. Активируется по близости камеры — тонкая
        // деталь только у ближних мешей.
        ui.separator();
        let mut s2_on = tess.stage2.is_some();
        if ui
            .checkbox(&mut s2_on, "Стадия 2 (цепная, ближняя деталь)")
            .changed()
        {
            tess.stage2 = s2_on.then(graphon_render::tess::TessStage2::default);
            dirty = true;
        }
        if let Some(s2) = &mut tess.stage2 {
            let mut factor = s2.factor as u32;
            if ui
                .add(
                    egui::Slider::new(&mut factor, 1..=graphon_render::tess::MAX_TESS_FACTOR)
                        .text("подразделение стадии 2"),
                )
                .changed()
            {
                s2.factor = factor as u8;
                dirty = true;
            }
            dirty |= drag_f32(ui, "Амплитуда стадии 2", &mut s2.height_scale, 0.001);
            dirty |= drag_f32(ui, "Смещение стадии 2", &mut s2.height_bias, 0.001);
            dirty |= drag_f32(ui, "Тайлинг стадии 2", &mut s2.uv_tiling, 0.1);
            if ui
                .add(
                    egui::Slider::new(&mut s2.screen_threshold, 0.05..=1.0)
                        .text("порог экранного радиуса"),
                )
                .changed()
            {
                dirty = true;
            }
        }
    }
    dirty
}

/// PBR-строки материала-ассета .gmat (43) без опций поверхности (тип/срез/
/// тесс — отдельно, см. gmat_surface_options_ui): те же поля, что у inline-
/// материала; правки едут в ассет (все пользователи обновляются).
pub(crate) fn gmat_pbr_rows_ui(
    ui: &mut egui::Ui,
    m: &mut crate::graphon_material::GraphonMaterial,
) -> bool {
    let mut dirty = false;
    let mut albedo_srgb = srgb_of(glam::Vec3::new(m.albedo[0], m.albedo[1], m.albedo[2]));
    ui.horizontal(|ui| {
        ui.label("Albedo");
        if ui.color_edit_button_srgb(&mut albedo_srgb).changed() {
            let lin = lin_of(albedo_srgb);
            m.albedo = [lin.x, lin.y, lin.z];
            dirty = true;
        }
    });
    dirty |= drag_f32_dec(ui, "Шероховатость", &mut m.roughness, 0.01);
    dirty |= drag_f32_dec(ui, "Металличность", &mut m.metalness, 0.01);
    dirty |= drag_f32_dec(ui, "Emissive", &mut m.emissive, 0.1);
    dirty |= drag_f32_dec(ui, "Пропускание", &mut m.transmission, 0.01);
    dirty |= drag_f32_dec(ui, "Сила просвета", &mut m.sss_gain, 0.01);
    dirty |= drag_f32_dec(ui, "IOR", &mut m.ior, 0.01);
    dirty |= ui.checkbox(&mut m.checker, "Шахматка").changed();
    dirty
}

/// Опции поверхности материала-ассета .gmat: тип, срез альфы, тесселяция.
/// true — что-то изменено.
pub(crate) fn glass_depth_row_ui(ui: &mut egui::Ui, transparent: bool, enabled: &mut bool) -> bool {
    transparent && ui.checkbox(enabled, "Участие в Glass Depth")
        .on_hover_text("Учитывать поверхность в проходе глубины прозрачных объектов. Не изменяет запись глубины цветового прохода.")
        .changed()
}

/// Stock opaque raster passes only. SG and MaterialPass own independent render states;
/// transparent stock materials still need both sides of their refracting surface.
pub(crate) fn pbr_cull_row_ui(
    ui: &mut egui::Ui,
    enabled: bool,
    cull: &mut graphon_render::shader_graph::SgCull,
) -> bool {
    if !enabled {
        return false;
    }
    use graphon_render::shader_graph::SgCull::{Back, Front, Off};
    let label = |c| match c {
        Off => "Выключено",
        Back => "Задние",
        Front => "Передние",
    };
    let before = *cull;
    ui.horizontal(|ui| {
        ui.label("Отсечение граней").on_hover_text(
            "Задние: для закрытых мешей. Выключено: обе стороны, в том числе у листвы и ткани.",
        );
        egui::ComboBox::from_id_salt("pbr_face_cull")
            .selected_text(label(*cull))
            .show_ui(ui, |ui| {
                for mode in [Off, Back, Front] {
                    ui.selectable_value(cull, mode, label(mode));
                }
            });
    });
    before != *cull
}

pub(crate) fn gmat_surface_options_ui(
    ui: &mut egui::Ui,
    m: &mut crate::graphon_material::GraphonMaterial,
) -> bool {
    let mut dirty = surface_type_row_ui(ui, &mut m.transparent);
    dirty |= glass_depth_row_ui(ui, m.transparent, &mut m.glass_depth);
    let has_shader = m
        .shader
        .as_ref()
        .is_some_and(|s| s.uid != 0 || !s.path.is_empty());
    dirty |= pbr_cull_row_ui(ui, !m.transparent && !has_shader, &mut m.cull);
    dirty |= alpha_clip_rows_ui(ui, &mut m.alpha_cutoff);
    dirty |= render_path_rows_ui(
        ui,
        &mut m.forward,
        &mut m.alpha_hashed,
        &mut m.fade_distance,
        m.alpha_cutoff > 0.0,
    );
    dirty |= tess_rows_ui(ui, &mut m.tess);
    dirty
}

/// PBR-строки материала-ассета .gmat (43) целиком (опции + PBR) — для
/// мультиселекта и мест без фолдаутного разделения.
pub(crate) fn gmat_rows_ui(
    ui: &mut egui::Ui,
    m: &mut crate::graphon_material::GraphonMaterial,
) -> bool {
    let mut dirty = gmat_surface_options_ui(ui, m);
    ui.separator();
    dirty |= gmat_pbr_rows_ui(ui, m);
    dirty
}

/// DragValue f32 с фиксированными двумя знаками — строки материала единого
/// вида (0.60, а не 0.6/0.60 по настроению виджета).
pub(crate) fn drag_f32_dec(ui: &mut egui::Ui, label: &str, value: &mut f32, speed: f64) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(value).speed(speed).min_decimals(2))
            .changed()
    })
    .inner
}

/// Строки слотов текстур материала-ассета (44d): правка пишет .gmat (тот
/// же цикл, что у PBR-строк — путь в ассете; слой доливается при
/// сохранении в load_material_asset). Миниатюра выбранной карты — у пикера.
/// true — что-то изменено.
pub(crate) fn gmat_texture_rows_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    _session: &mut EditorSession,
    m: &mut crate::graphon_material::GraphonMaterial,
) -> bool {
    use crate::content_browser::AssetKind;
    use crate::texture_picker::{field, Options};

    let mut dirty = false;
    let slots: [(&str, usize); 5] = [
        ("Карта альбедо:", 0),
        ("Карта нормалей:", 1),
        ("Карта металл-шерох.:", 2),
        ("Карта emissive:", 3),
        ("Карта высоты:", 4),
    ];
    for (label, slot) in slots {
        let current = match slot {
            0 => m.texture.as_ref(),
            1 => m.texture_normal.as_ref(),
            2 => m.texture_mr.as_ref(),
            3 => m.texture_emissive.as_ref(),
            _ => m.texture_height.as_ref(),
        };
        let pick = ui
            .horizontal(|ui| {
                ui.label(label);
                let current = current.map(|t| t.path.as_str());
                let (response, choice) = field(
                    ui,
                    egui::Id::new(("gmat_tex_slot", slot)),
                    current,
                    None,
                    Options::optional("нет", "(нет)"),
                    || {
                        texture_slot_items(world)
                            .into_iter()
                            .map(|name| name.strip_prefix("assets/").unwrap_or(&name).to_owned())
                            .collect()
                    },
                );
                let drop = asset_drop_target(
                    ui,
                    response.rect,
                    &[AssetKind::Texture],
                    |rel| !rel.is_empty(),
                    "Назначить текстуру",
                );
                match drop.map_or(choice, |drag| PickChange::Assign(drag.rel)) {
                    PickChange::None => None,
                    PickChange::Clear if current.is_some() => Some(None),
                    PickChange::Assign(path) if current != Some(path.as_str()) => Some(Some(path)),
                    _ => None,
                }
            })
            .inner;
        if let Some(change) = pick {
            let gesref = change.map(|rel| crate::scene::GesRef {
                uid: world.assets.uid_of(&rel).unwrap_or(0),
                path: rel,
            });
            match slot {
                0 => m.texture = gesref,
                1 => m.texture_normal = gesref,
                2 => m.texture_mr = gesref,
                3 => m.texture_emissive = gesref,
                _ => m.texture_height = gesref,
            }
            dirty = true;
        }
    }
    dirty
}

/// Цикл правки материала-ассета (43): снапшот с диска → сериализация →
/// запись → перезагрузка в мир → undo (сливается, как у .gsm).
pub(crate) fn save_material_asset(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    working: crate::graphon_material::GraphonMaterial,
) {
    let path = crate::gltf::resolve_asset_path(rel);
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let after = match working.to_gmat_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("{rel}: {e}");
            return;
        }
    };
    if after == before {
        return;
    }
    if let Err(e) = std::fs::write(&path, &after) {
        log::warn!("запись {rel}: {e}");
        return;
    }
    if let Err(e) = world.load_material_asset(rel) {
        log::warn!("{e}");
    }
    session.push_material_asset(rel.to_string(), before, after);
}

/// Секция «Кастомные параметры» (42a): таблицы surface/material/global —
/// имя, тип, дефолт; правки пишутся в мир одной undo-командой (сливаются).
/// Смена layout перестраивает варианты шейдеров (extract хэширует layout).
pub(crate) fn custom_params_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) {
    let before = world.custom_params.clone();
    let mut working = before.clone();
    let mut add_to: Option<usize> = None; // 0=surface, 1=material, 2=global
    let mut remove: Option<(usize, usize)> = None;
    for (set, (title, list)) in [
        ("Поверхности (Surface ID)", &mut working.surface),
        ("Материалы (Material ID)", &mut working.material),
        ("Глобальные (всем графам)", &mut working.global),
    ]
    .into_iter()
    .enumerate()
    {
        ui.small(title);
        let mut remove_local: Option<usize> = None;
        for (i, p) in list.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut p.name)
                        .desired_width(110.0)
                        .hint_text("имя"),
                );
                egui::ComboBox::from_id_salt((set, i))
                    .selected_text(p.kind.as_str())
                    .width(52.0)
                    .show_ui(ui, |ui| {
                        for k in [
                            crate::world::ParamKind::F32,
                            crate::world::ParamKind::I32,
                            crate::world::ParamKind::U32,
                        ] {
                            ui.selectable_value(&mut p.kind, k, k.as_str());
                        }
                    });
                ui.add(egui::DragValue::new(&mut p.default).speed(0.1));
                if ui
                    .small_button("✕")
                    .on_hover_text("Удалить параметр")
                    .clicked()
                {
                    remove_local = Some(i);
                }
            });
        }
        if let Some(i) = remove_local {
            remove = Some((set, i));
        }
        if ui.small_button("+ параметр").clicked() {
            add_to = Some(set);
        }
        ui.add_space(2.0);
    }
    if let Some(set) = add_to {
        let list = match set {
            0 => &mut working.surface,
            1 => &mut working.material,
            _ => &mut working.global,
        };
        let n = list.len();
        list.push(crate::world::CustomParam {
            name: format!("param_{}", n + 1),
            kind: crate::world::ParamKind::F32,
            default: 0.0,
        });
    }
    if let Some((set, i)) = remove {
        let list = match set {
            0 => &mut working.surface,
            1 => &mut working.material,
            _ => &mut working.global,
        };
        list.remove(i);
    }
    // Применение: отличие от мира — undo (ползунки/добавления сливаются).
    if working != before {
        let mut errs = working.validate();
        if errs.is_empty() {
            world.custom_params = working.clone();
            world.touch();
            session.push_custom_params(before, working);
        } else {
            errs.truncate(3);
            ui.small(egui::RichText::new(errs.join("; ")).color(egui::Color32::LIGHT_RED));
        }
    }
}

/// Комбобокс поверхности из каталога project.gproj («Поверхности»):
/// «(нет)» + имена. Значение вне каталога (чужая/старая сцена) остаётся
/// отдельным пунктом — ссылка не теряется молча. Ширина ограничена
/// (длинное имя — эллипсис середины + hover): пикеры живут и в узкой
/// сетке инспектора (egui-layout-guard, ловушка 2а).
pub(crate) fn surface_catalog_combo_ui(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut String,
    names: &[String],
    width: f32,
) -> bool {
    surface_catalog_names_ui(ui, id, value, names.iter().map(String::as_str), width)
}

pub(crate) fn surface_catalog_names_ui<'a>(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut String,
    names: impl Iterator<Item = &'a str>,
    width: f32,
) -> bool {
    let selected = if value.is_empty() {
        "(нет)".to_string()
    } else {
        crate::sg_blackboard::clip_middle(value, 14)
    };
    let mut picked = None;
    let combo = egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .width(width)
        .show_ui(ui, |ui| {
            if ui.selectable_label(value.is_empty(), "(нет)").clicked() {
                picked = Some("");
            }
            let mut found = value.is_empty();
            for name in names {
                let current = name == value.as_str();
                found |= current;
                if ui.selectable_label(current, name).clicked() {
                    picked = Some(name);
                }
            }
            if !found {
                let _ = ui.selectable_label(true, format!("{value} (нет в каталоге)"));
            }
        });
    if !value.is_empty() {
        combo.response.on_hover_text(value.as_str());
    }
    if let Some(new_value) = picked.filter(|name| *name != value.as_str()) {
        value.clear();
        value.push_str(new_value);
        true
    } else {
        false
    }
}

/// Секция «Звук шагов» (footsteps): поверхность объекта по умолчанию,
/// привязки submesh по имени/индексу, vertex paint и риг шагов. Всё —
/// авторские поля объекта; правки идут общим ObjectEdits/undo.
pub(crate) fn footsteps_section_ui(
    ui: &mut egui::Ui,
    world: &World,
    idx: usize,
    edits: &mut ObjectInspectorDraft,
) {
    section_ui(ui, "obj_footsteps", "Звук шагов", |ui| {
        edits.sync_sound(&world.instances[idx]);
        let catalog = &world.project.surfaces;
        let mesh = world.instances[idx].instance.mesh;
        let asset = world.meshes.asset(mesh);
        let bone_names = world
            .meshes
            .skin_of(mesh)
            .map_or(&[][..], |s| s.skeleton.names.as_slice());

        if catalog.is_empty() {
            ui.small("сначала добавьте поверхности: «Проект» → «Поверхности»");
        }
        ui.horizontal(|ui| {
            ui.label("Поверхность объекта");
            if surface_catalog_names_ui(
                ui,
                egui::Id::new("obj_sound_default"),
                &mut edits.sound_default,
                catalog.iter().map(|surface| surface.name.as_str()),
                120.0,
            ) {
                edits.dirty_sound_surfaces = true;
            }
        });
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut edits.sound_vertex_paint, "По vertex paint")
                .changed()
            {
                edits.dirty_sound_surfaces = true;
            }
            ui.small("каналы R/G/B/A → поверхности проекта");
        });
        if asset.surface_count() > 0 {
            egui::CollapsingHeader::new("Привязки поверхностей")
                .id_salt("obj_sound_bindings")
                .default_open(false)
                .show(ui, |ui| {
                    ui.small("пусто — поверхность объекта по умолчанию");
                    egui::Grid::new("obj_sound_bind_grid")
                        .num_columns(3)
                        .spacing([4.0, 4.0])
                        .show(ui, |ui| {
                            ui.small("submesh");
                            ui.small("по имени");
                            ui.small("по индексу");
                            ui.end_row();
                            for index in 0..asset.surface_count() {
                                let si = index as u32;
                                let fallback;
                                let name = match asset.surfaces.get(index) {
                                    Some(surface) => &surface.name,
                                    None => {
                                        fallback = format!("surface_{index}");
                                        &fallback
                                    }
                                };
                                ui.small(format!(
                                    "{si} · {}",
                                    crate::sg_blackboard::clip_middle(name, 10)
                                ))
                                .on_hover_text(name);
                                let mut by_name =
                                    edits.sound_by_name.get(name).cloned().unwrap_or_default();
                                if surface_catalog_names_ui(
                                    ui,
                                    egui::Id::new(("obj_sound_by_name", si)),
                                    &mut by_name,
                                    catalog.iter().map(|surface| surface.name.as_str()),
                                    76.0,
                                ) {
                                    if by_name.is_empty() {
                                        edits.sound_by_name.remove(name);
                                    } else {
                                        edits.sound_by_name.insert(name.clone(), by_name);
                                    }
                                    edits.dirty_sound_surfaces = true;
                                }
                                let mut by_index =
                                    edits.sound_by_index.get(&si).cloned().unwrap_or_default();
                                if surface_catalog_names_ui(
                                    ui,
                                    egui::Id::new(("obj_sound_by_index", si)),
                                    &mut by_index,
                                    catalog.iter().map(|surface| surface.name.as_str()),
                                    76.0,
                                ) {
                                    if by_index.is_empty() {
                                        edits.sound_by_index.remove(&si);
                                    } else {
                                        edits.sound_by_index.insert(si, by_index);
                                    }
                                    edits.dirty_sound_surfaces = true;
                                }
                                ui.end_row();
                            }
                        });
                });
        }
        ui.separator();
        let mut enabled = edits.footsteps.is_some();
        if ui.checkbox(&mut enabled, "Шаги (риг)").changed() {
            edits.footsteps = enabled.then(crate::scene::FootstepRig::default);
            edits.dirty_footsteps = true;
        }
        if let Some(rig) = edits.footsteps.as_mut() {
            let mut dirty_rig = false;
            ui.horizontal(|ui| {
                ui.label("Левая стопа");
                dirty_rig |= bone_pick_ui(
                    ui,
                    egui::Id::new("obj_foot_left"),
                    &mut rig.left_bone,
                    bone_names,
                );
            });
            ui.horizontal(|ui| {
                ui.label("Правая стопа");
                dirty_rig |= bone_pick_ui(
                    ui,
                    egui::Id::new("obj_foot_right"),
                    &mut rig.right_bone,
                    bone_names,
                );
            });
            ui.horizontal(|ui| {
                ui.label("Пороги, м/с");
                dirty_rig |= ui
                    .add(
                        egui::DragValue::new(&mut rig.min_step_speed)
                            .speed(0.01)
                            .prefix("мин ")
                            .range(0.0..=20.0),
                    )
                    .changed();
                dirty_rig |= ui
                    .add(
                        egui::DragValue::new(&mut rig.walk_max_speed)
                            .speed(0.05)
                            .prefix("ходьба ")
                            .range(0.0..=40.0),
                    )
                    .changed();
                dirty_rig |= ui
                    .add(
                        egui::DragValue::new(&mut rig.run_min_speed)
                            .speed(0.05)
                            .prefix("бег ")
                            .range(0.0..=40.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Длина шага, м");
                dirty_rig |= ui
                    .add(
                        egui::DragValue::new(&mut rig.stride_length)
                            .speed(0.01)
                            .range(0.05..=10.0),
                    )
                    .changed();
                ui.label("В воздухе, с");
                dirty_rig |= ui
                    .add(
                        egui::DragValue::new(&mut rig.min_land_air_time)
                            .speed(0.005)
                            .range(0.0..=5.0),
                    )
                    .changed();
            });
            if dirty_rig {
                edits.dirty_footsteps = true;
            }
            ui.small("риг работает в Play: шаг/бег/приземление по скорости");
        } else {
            ui.small("выключено — шагов у объекта нет");
        }
    });
}

/// Кость стопы: комбобокс из скелета меша, если скин есть (имена костей),
/// иначе ручной ввод (меш без скелета — авторская строка не теряется).
fn bone_pick_ui(ui: &mut egui::Ui, id: egui::Id, value: &mut String, names: &[String]) -> bool {
    if names.is_empty() {
        return ui
            .add(
                egui::TextEdit::singleline(value)
                    .id(id)
                    .desired_width(120.0)
                    .hint_text("кость стопы"),
            )
            .changed();
    }
    let selected = if value.is_empty() {
        "(нет)".to_string()
    } else {
        crate::sg_blackboard::clip_middle(value, 14)
    };
    let mut picked = value.clone();
    let combo = egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .width(120.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut picked, String::new(), "(нет)");
            for name in names {
                ui.selectable_value(&mut picked, name.clone(), name.as_str());
            }
            if !value.is_empty() && !names.iter().any(|n| n == value) {
                ui.selectable_value(&mut picked, value.clone(), value.as_str());
            }
        });
    if !value.is_empty() {
        combo.response.on_hover_text(value.as_str());
    }
    if picked != *value {
        *value = picked;
        true
    } else {
        false
    }
}

/// Секция «Поверхности» (41d): слоты меша из SURF, статус оверрайда,
/// выбор поверхности (секции «Материал» ниже правят её), «Снять».
fn surfaces_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    rows: &[super::surface_rows_cache::SurfaceLabels],
) {
    section_ui(ui, "obj_surfaces", "Поверхности", |ui| {
        let slot = &world.instances[idx];
        let mesh = world.meshes.asset(slot.instance.mesh);
        let owner = egui::Id::new((world.scene_serial, slot.id, slot.instance.mesh));
        super::virtual_rows::show(
            ui,
            "mesh surface list",
            owner,
            mesh.generation,
            rows.len(),
            |_| 1,
            egui::Id::new,
            |ui, si| {
                let row = &rows[si];
                let obj = &world.instances[idx].instance;
                let surface = obj.surface_mats.get(&(si as u32));
                let overridden = surface.is_some();
                let desc = match surface {
                    Some(sm) if sm.material.shader != 0 => world
                        .assets
                        .path_of(sm.material.shader)
                        .map(|p| std::borrow::Cow::Owned(format!("инстанс/граф {p}")))
                        .unwrap_or(std::borrow::Cow::Borrowed("граф")),
                    Some(_) => std::borrow::Cow::Borrowed("PBR-оверрайд"),
                    None => std::borrow::Cow::Borrowed("материал объекта"),
                };
                let desc = if obj.surface_params.contains_key(&(si as u32)) {
                    std::borrow::Cow::Owned(format!("{desc} · параметры"))
                } else {
                    desc
                };
                let selected = session.selected_surface == Some(si as u32);
                ui.horizontal(|ui| {
                    // Клик по строке — выбор поверхности (правки ниже идут ей);
                    // выбор не снимается — «Материал» правит только поверхность.
                    let label = if selected {
                        egui::RichText::new(&row.selected).strong()
                    } else {
                        egui::RichText::new(&row.plain)
                    };
                    if ui.selectable_label(selected, label).clicked() {
                        session.selected_surface = Some(si as u32);
                        // Вспышка полигонов поверхности во вьюпорте: 5 с,
                        // гаснет последние 2 с (кривая — в снапшот-инъекции).
                        let obj = &world.instances[idx];
                        let asset = world.meshes.asset(obj.instance.mesh);
                        if let Some(verts) = super::session::surface_flash_verts(asset, si as u32) {
                            session.surface_flash = Some(super::session::SurfaceFlash {
                                object: obj.id,
                                verts,
                                started: std::time::Instant::now(),
                            });
                        }
                    }
                    ui.small(desc.as_ref());
                    if overridden
                        && ui
                            .small_button("Снять")
                            .on_hover_text("Вернуть материал объекта")
                            .clicked()
                    {
                        session.assign_surface_shader(world, idx, si as u32, 0);
                    }
                });
            },
        );
        ui.small("DnD .gsm/.gsg на вьюпорт — назначить выбранной поверхности");
    });
}

#[cfg(test)]
mod texture_slot_guard {
    use super::super::object_material::{TEST_TEXTURE_ROOT, TEXTURE_SLOT_SCANS};
    use super::*;

    struct TextureRootGuard;

    impl Drop for TextureRootGuard {
        fn drop(&mut self) {
            TEST_TEXTURE_ROOT.with_borrow_mut(|path| *path = None);
        }
    }

    fn visible_text(full: &egui::FullOutput, value: &str) -> Option<egui::Pos2> {
        full.shapes.iter().find_map(|clipped| {
            let egui::epaint::Shape::Text(text) = &clipped.shape else {
                return None;
            };
            let pos = egui::Rect::from_min_size(text.pos, text.galley.size()).center();
            (text.galley.job.text == value && clipped.clip_rect.contains(pos)).then_some(pos)
        })
    }

    #[test]
    fn category_filter_covers_the_node_sections_without_drawing_other_categories() {
        use crate::details::InspectorCategory as Cat;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        session.gameplay_schemas = Some(Ok(Default::default()));
        let anchors = [
            (Cat::General, "Трансформ"),
            (Cat::General, "Теги"),
            (Cat::Geometry, "Навмеш (_walk)"),
            (Cat::Geometry, "LOD"),
            (Cat::Material, "Пробы отражений"),
            (Cat::Behavior, "Скрипт и поведения"),
            (Cat::Behavior, "Игровые компоненты"),
            (Cat::Audio, "Звук шагов"),
        ];
        let ctx = egui::Context::default();
        for category in [Cat::All, Cat::General, Cat::Geometry, Cat::Animation,
            Cat::Material, Cat::Behavior, Cat::Audio] {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(450., 8000.))),
                ..Default::default()
            };
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    inspect_object_category(ui, &mut world, 0, &mut session, category);
                });
            });
            full.textures_delta.clear();
            assert!(visible_text(&full, "Имя").is_some(), "{category:?} lost identity");
            for (owner, label) in anchors {
                assert_eq!(visible_text(&full, label).is_some(), category == Cat::All || category == owner,
                    "{label} in {category:?}");
            }
            if category == Cat::Animation {
                assert!(visible_text(&full, "Анимация доступна для меша со скелетом.").is_some());
            }
        }
        assert!(session.undo.is_empty());
    }

    #[test]
    fn hidden_material_category_still_normalizes_viewport_surface_target() {
        use crate::details::InspectorCategory as Cat;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let ctx = egui::Context::default();
        for category in [Cat::General, Cat::Audio] {
            for stale in [None, Some(255)] {
                session.selected_surface = stale;
                let mut full = ctx.run_ui(Default::default(), |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        inspect_object_category(ui, &mut world, 0, &mut session, category);
                    });
                });
                full.textures_delta.clear();
                assert_eq!(session.selected_surface, Some(0), "{category:?}");
            }
        }
        assert!(session.undo.is_empty());
    }

    #[test]
    fn geometry_category_edits_the_object_once_and_hidden_categories_do_not() {
        use crate::details::InspectorCategory as Cat;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let initial = world.instances[0].nav_source;
        let mut session = crate::editor::test_session();
        let ctx = egui::Context::default();
        let mut frame = |category, events| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260., 960.))),
                events,
                ..Default::default()
            };
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    inspect_object_category(ui, &mut world, 0, &mut session, category);
                });
            });
            full.textures_delta.clear();
            full
        };
        assert!(visible_text(&frame(Cat::Audio, vec![]), "Навмеш (_walk)").is_none());
        frame(Cat::Geometry, vec![]);
        let pos = visible_text(&frame(Cat::Geometry, vec![]), "Навмеш (_walk)")
            .expect("geometry's NavMesh control is visible at narrow width");
        for pressed in [true, false] {
            frame(Cat::Geometry, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            }]);
        }
        frame(Cat::General, vec![]);
        assert_ne!(world.instances[0].nav_source, initial);
        assert_eq!(session.undo.len(), 1);
        let cmd = session.undo.pop().unwrap();
        crate::editor::undo::apply_command(&mut world, &cmd, true).unwrap();
        assert_eq!(world.instances[0].nav_source, initial);
    }

    #[test]
    fn texture_pickers_keep_closed_rows_and_refresh_open_catalog() {
        let root =
            std::env::temp_dir().join(format!("ge_texture_picker_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let assets = root.join("assets/textures");
        std::fs::create_dir_all(&assets).unwrap();
        TEST_TEXTURE_ROOT.with_borrow_mut(|path| *path = Some(root.join("assets")));
        let _root_guard = TextureRootGuard;

        for extent in [egui::vec2(1280.0, 720.0), egui::vec2(2560.0, 1440.0)] {
            for gmat in [true, false] {
                let (old, new) = ("catalog-old.png", "catalog-new.png");
                let old_rel = format!("textures/{old}");
                let new_rel = format!("textures/{new}");
                std::fs::write(assets.join(old), b"catalogue fixture only").unwrap();
                let mut world = World::from_scene(&crate::scene::SceneData::demo());
                let mut session = crate::editor::test_session();
                let ctx = egui::Context::default();
                let mut m = crate::graphon_material::GraphonMaterial::new("chooser");
                // Mark the first combo with a unique, missing current reference.
                // Its label and hit area must survive a catalogue change.
                m.texture = Some(crate::scene::GesRef {
                    uid: 0,
                    path: "texture-current-missing.png".into(),
                });
                let mut layer = 0;
                let mut frame = |events: Vec<egui::Event>| {
                    let mut raw = egui::RawInput::default();
                    raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, extent));
                    raw.viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .native_pixels_per_point = Some(1.0);
                    raw.events = events;
                    let mut full = ctx.run_ui(raw, |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            if gmat {
                                let _ = gmat_texture_rows_ui(ui, &mut world, &mut session, &mut m);
                            } else {
                                let _ = inline_texture_slot_ui(
                                    ui,
                                    &mut world,
                                    &mut session,
                                    egui::Id::new("catalogue_picker_inline"),
                                    "Карта альбедо:",
                                    &mut layer,
                                    false,
                                );
                            }
                        });
                    });
                    full.textures_delta.clear();
                    full
                };

                TEXTURE_SLOT_SCANS.set(0);
                frame(vec![]);
                let closed = frame(vec![]);
                assert_eq!(
                    TEXTURE_SLOT_SCANS.get(),
                    0,
                    "Closed texture slots must not scan assets"
                );
                assert!(visible_text(&closed, "Карта альбедо:").is_some());
                if gmat {
                    assert!(visible_text(&closed, "Карта высоты:").is_some());
                }
                let label = if gmat {
                    crate::sg_blackboard::clip_middle("texture-current-missing.png", 20)
                } else {
                    "нет".to_string()
                };
                let pos = visible_text(&closed, &label)
                    .expect("current texture button is visible and not clipped");
                let click = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(vec![egui::Event::PointerMoved(pos), click(true)]);
                frame(vec![click(false)]);
                let open = frame(vec![]);
                assert!(
                    visible_text(&open, "Выбрать текстуру").is_some(),
                    "открывается отдельный пикер"
                );
                assert!(
                    visible_text(&open, "Выбрать").is_some(),
                    "кнопка подтверждения видна"
                );
                assert!(visible_text(&open, "Предпросмотр").is_some());
                assert_eq!(TEXTURE_SLOT_SCANS.get(), 1);
                assert!(
                    visible_text(&open, &old_rel).is_some(),
                    "каталог виден в окне"
                );

                std::fs::rename(assets.join(old), assets.join(new)).unwrap();
                let open = frame(vec![]);
                assert_eq!(
                    TEXTURE_SLOT_SCANS.get(),
                    1,
                    "открытый пикер не сканирует каждый кадр"
                );
                assert!(visible_text(&open, &new_rel).is_none());
                let pos = visible_text(&open, "↻ Обновить").unwrap();
                let press = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                frame(vec![egui::Event::PointerMoved(pos), press(true)]);
                frame(vec![press(false)]);
                let refreshed = frame(vec![]);
                assert_eq!(TEXTURE_SLOT_SCANS.get(), 2);
                assert!(visible_text(&refreshed, &new_rel).is_some());
                assert!(visible_text(&refreshed, &old_rel).is_none());

                if gmat {
                    // Сначала подсветка без записи, затем явное подтверждение.
                    let pos = visible_text(&refreshed, &new_rel).unwrap();
                    let press = |pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    };
                    frame(vec![egui::Event::PointerMoved(pos), press(true)]);
                    frame(vec![press(false)]);
                    let highlighted = frame(vec![]);
                    assert!(visible_text(&highlighted, &label).is_some());
                    let pos = visible_text(&highlighted, "Выбрать").unwrap();
                    let press = |pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    };
                    frame(vec![egui::Event::PointerMoved(pos), press(true)]);
                    frame(vec![press(false)]);
                    let closed = frame(vec![]);
                    assert!(visible_text(&closed, new).is_some());
                    assert!(visible_text(&closed, "Выбрать текстуру").is_none());
                } else {
                    frame(vec![egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]);
                    let closed = frame(vec![]);
                    assert!(visible_text(&closed, &label).is_some());
                    assert!(visible_text(&closed, "Выбрать текстуру").is_none());
                }
                std::fs::remove_file(assets.join(new)).unwrap();
            }
        }
        drop(_root_guard);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod tess_ui_guard {
    /// Страж видимости строк тесселяции материала (egui-layout-guard):
    /// слот «Высота:» и секция тесселяции (включена) рисуются целиком —
    /// опорные подписи снизу добавки («Тайлинг высоты»/«Динамическая»).
    #[test]
    fn gmat_tess_rows_visible_headless() {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        let mut m = crate::graphon_material::GraphonMaterial::new("guard");
        m.tess = Some(graphon_render::tess::TessSettings {
            stage2: Some(graphon_render::tess::TessStage2::default()),
            ..Default::default()
        });
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   m: &crate::graphon_material::GraphonMaterial|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 900.0),
            ));
            let mut working = m.clone();
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::gmat_texture_rows_ui(ui, world, session, &mut working);
                    super::gmat_rows_ui(ui, &mut working);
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
        let texts = run(&mut world, &mut session, &m);
        for needle in [
            "Карта высоты:",
            "Тесселяция",
            "подразделение",
            "Тайлинг высоты",
            "Динамическая (пересчёт каждый кадр)",
            "Стадия 2 (цепная, ближняя деталь)",
            "порог экранного радиуса",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра: {texts:?}"
            );
        }
    }
}

#[cfg(test)]
mod footsteps_ui_guard {
    use super::UNDO_SNAPSHOTS;
    use super::super::*;

    /// Страж секции «Звук шагов» (footsteps, egui-layout-guard): поверхность
    /// объекта, vertex paint, привязки submesh и включённый риг (кости,
    /// пороги, stride) рисуются панелью «Параметры» в ОБОИХ вариантах
    /// (док + плавающее окно). Опорные подписи — снизу секции.
    #[test]
    fn object_footsteps_section_visible_headless_both_variants() {
        let mut session = crate::editor::test_session();
        session.gameplay_schemas = Some(Ok(Default::default()));
        session.details.open = true;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.instances[0].sound_surfaces.default = "ground".into();
        world.instances[0].interactable = Some(crate::scene::Interactable::default());
        world.instances[0].footsteps = Some(crate::scene::FootstepRig {
            left_bone: "foot_l".into(),
            right_bone: "foot_r".into(),
            ..crate::scene::FootstepRig::default()
        });
        session.select_entity_slot(&world, EntitySlot::Object(0));
        let ctx = egui::Context::default();
        let run =
            |world: &mut World, session: &mut EditorSession, screen: egui::Vec2| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(1.0);
                let float = !session.details.docked;
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if float {
                            crate::details::float_ui(ui, world, session);
                        } else {
                            crate::details::docked_ui(ui, world, session);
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
        use crate::details::InspectorCategory as Cat;
        // Test the user-facing filters in both actual panel hosts; the All
        // inventory is tested separately without relying on fixed scroll offsets.
        let groups: &[(Cat, &[&str])] = &[
            (Cat::Geometry, &["Навмеш (_walk)"]),
            (Cat::Audio, &[
                "Звук шагов", "Поверхность объекта", "По vertex paint",
                "Привязки поверхностей", "Шаги (риг)", "Левая стопа", "Правая стопа",
                "Пороги, м/с", "Длина шага, м", "риг работает в Play",
            ]),
            (Cat::Behavior, &[
                "Компонент взаимодействия", "Подсказка игроку", "Одноразовое",
                "Игровые компоненты", "Добавить компонент",
            ]),
        ];
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 350.0, 2200.0],
        );
        for docked in [true, false] {
            session.details.docked = docked;
            for &(category, labels) in groups {
                session.details.category = category;
                let screen = egui::vec2(1280.0, 2500.0);
                let _ = run(&mut world, &mut session, screen);
                let texts = run(&mut world, &mut session, screen);
                for label in labels {
                    assert!(texts.iter().any(|t| t.contains(label)),
                        "docked={docked} {category:?}: «{label}» пропал: {texts:?}");
                }
            }
        }
    }

    #[test]
    fn idle_object_and_physics_frames_take_no_undo_snapshots() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        UNDO_SNAPSHOTS.with(|n| n.set(0));
        let ctx = egui::Context::default();
        let mut allocation = None;
        for physics in [false, true].into_iter().cycle().take(32) {
            let mut full = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if physics { inspect_object_physics(ui, &mut world, 0, &mut session); }
                    else { inspect_object(ui, &mut world, 0, &mut session); }
                });
            });
            full.textures_delta.clear();
            let ptr = session.details.object_draft.as_deref().expect("cached idle controls") as *const ObjectInspectorDraft;
            assert_eq!(*allocation.get_or_insert(ptr), ptr, "idle rebuild replaced draft allocation");
        }
        assert_eq!(UNDO_SNAPSHOTS.with(|n| n.get()), 0);
        assert!(session.undo.is_empty());
    }

    #[test]
    fn idle_draft_reuses_payload_buffers_and_observes_external_changes() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let obj = &mut world.instances[0];
        let serial = world.scene_serial;
        obj.script_params.insert("huge".into(), crate::behavior_graph::BgValue::Str("x".repeat(8192)));
        let mut draft = ObjectInspectorDraft::default();
        draft.begin(serial, obj);
        assert!(draft.script_params.is_empty(), "physics/closed section must not prepare script maps");
        draft.sync_script(obj);
        let ptr = |draft: &ObjectInspectorDraft| match &draft.script_params["huge"] {
            crate::behavior_graph::BgValue::Str(s) => s.as_ptr(),
            _ => unreachable!(),
        };
        let first = ptr(&draft);
        for _ in 0..32 {
            draft.begin(serial, obj);
            draft.sync_script(obj);
            assert_eq!(ptr(&draft), first, "steady visible section recopied an unchanged map");
        }
        // External changes can arrive without a changed selection or touch()/revision.
        obj.script_params.clear();
        obj.script_params.insert("new".into(), crate::behavior_graph::BgValue::Bool(true));
        draft.sync_script(obj);
        assert_eq!(draft.script_params, obj.script_params);
        draft.begin(serial.wrapping_add(1), obj);
        assert!(draft.script_params.is_empty(), "new scene retained old draft with same object ID");
    }

    #[test]
    fn rejected_name_and_stale_identity_do_not_capture_or_write() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        UNDO_SNAPSHOTS.with(|n| n.set(0));
        let original = world.instances[0].name.clone();
        let mut invalid = ObjectInspectorDraft::testing_draft(world.scene_serial, &world.instances[0]);
        invalid.name_edit = " ".into();
        invalid.dirty_name = true;
        invalid.apply(&mut world, 0, &mut session);
        let mut stale = ObjectInspectorDraft::testing_draft(world.scene_serial, &world.instances[0]);
        stale.name_edit = "stale".into();
        stale.dirty_name = true;
        world.scene_serial = world.scene_serial.wrapping_add(1);
        stale.apply(&mut world, 0, &mut session);
        assert!(session.undo.is_empty());
        assert_eq!(world.instances[0].name, original);
        assert_eq!(UNDO_SNAPSHOTS.with(|n| n.get()), 0);
    }

    #[test]
    fn unchanged_transform_reset_and_paste_are_not_edits() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        // Identity covers a reset click, a nontrivial transform covers a same-paste
        // where a roundtrip through Euler angles might otherwise modify the matrix.
        for transform in [Mat4::IDENTITY, trs(vec3(2.0, -3.0, 0.125), vec3(0.37, 1.17, 0.21), vec3(-2.0, 1.25, 0.75))] {
            world.set_world_transform(0, transform);
            let original = world.instances[0].instance.transform;
            let version = world.scene_version;
            UNDO_SNAPSHOTS.with(|n| n.set(0));
            let mut draft = ObjectInspectorDraft::testing_draft(world.scene_serial, &world.instances[0]);
            if transform == Mat4::IDENTITY {
                draft.pos = Vec3::ZERO;
                draft.rot_deg = Vec3::ZERO;
                draft.scale = Vec3::ONE;
            } else {
                let clip = crate::editor::TransformClipboard {
                    pos: draft.pos,
                    rot_deg: draft.rot_deg,
                    scale: Some(draft.scale),
                };
                clip.paste_into(&mut draft.pos, &mut draft.rot_deg, Some(&mut draft.scale));
            }
            draft.dirty_transform = true;
            draft.apply(&mut world, 0, &mut session);
            assert_eq!(UNDO_SNAPSHOTS.with(|n| n.get()), 0);
            assert!(session.undo.is_empty());
            assert_eq!(world.scene_version, version);
            assert_eq!(world.instances[0].instance.transform, original);
        }
        // A very small genuine position change is not lost to a tolerance.
        let mut draft = ObjectInspectorDraft::testing_draft(world.scene_serial, &world.instances[0]);
        let pos = draft.pos;
        draft.pos.x += 0.00001;
        draft.dirty_transform = true;
        draft.apply(&mut world, 0, &mut session);
        assert_eq!(UNDO_SNAPSHOTS.with(|n| n.get()), 2);
        assert_ne!(world.instances[0].instance.transform.w_axis.truncate(), pos);
        let cmd = session.undo.pop().unwrap();
        crate::editor::undo::apply_command(&mut world, &cmd, true).unwrap();
        assert_eq!(world.instances[0].instance.transform.w_axis.truncate(), pos);
    }

    #[test]
    fn reflection_probe_only_edits_capture_immediate_before_state() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let anchor = world.instances[0].instance.reflection_probe_anchor;
        let mut edits = ObjectInspectorDraft::testing_draft(world.scene_serial, &world.instances[0]);
        // An independent inspector action (e.g. visibility/prefab) occurred after drawing.
        world.instances[0].enabled = !world.instances[0].enabled;
        let enabled = world.instances[0].enabled;
        edits.refl_probe_anchor = anchor.wrapping_add(1);
        edits.dirty_refl_probes = true;
        UNDO_SNAPSHOTS.with(|n| n.set(0));
        edits.apply(&mut world, 0, &mut session);
        assert_eq!(world.instances[0].instance.reflection_probe_anchor, anchor.wrapping_add(1));
        assert_eq!(UNDO_SNAPSHOTS.with(|n| n.get()), 2);
        let cmd = session.undo.pop().expect("reflection probe edit");
        crate::editor::undo::apply_command(&mut world, &cmd, true).unwrap();
        assert_eq!(world.instances[0].instance.reflection_probe_anchor, anchor);
        assert_eq!(world.instances[0].enabled, enabled);
        crate::editor::undo::apply_command(&mut world, &cmd, false).unwrap();
        assert_eq!(world.instances[0].instance.reflection_probe_anchor, anchor.wrapping_add(1));
    }

    /// ObjectEdits/undo: правка звуковых привязок и рига едет в снимок
    /// объекта — undo возвращает прежние значения.
    #[test]
    fn footsteps_edits_are_undoable() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let idx = 0;
        let obj = world.instances[idx].clone();
        let mut edits = ObjectInspectorDraft::testing_draft(world.scene_serial, &obj);
        edits.sound_default = "rock".into();
        edits.sound_vertex_paint = true;
        edits.sound_by_index.insert(0, "rock".into());
        edits.dirty_sound_surfaces = true;
        edits.footsteps = Some(crate::scene::FootstepRig {
            left_bone: "l".into(),
            right_bone: "r".into(),
            ..crate::scene::FootstepRig::default()
        });
        edits.dirty_footsteps = true;
        edits.interactable = Some(crate::scene::Interactable::default());
        edits.dirty_interactable = true;
        edits.apply(&mut world, idx, &mut session);
        assert_eq!(world.instances[idx].sound_surfaces.default, "rock");
        assert!(world.instances[idx].sound_surfaces.vertex_paint);
        assert!(world.instances[idx].footsteps.is_some());
        assert!(world.instances[idx].interactable.is_some());
        let cmd = session.undo.pop().expect("undo-команда записана");
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo применён");
        assert!(world.instances[idx].sound_surfaces.default.is_empty());
        assert!(world.instances[idx].footsteps.is_none());
        assert!(world.instances[idx].interactable.is_none());
    }

    #[test]
    fn gameplay_schema_component_edit_is_undoable() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let schema_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/gameplay_components");
        let schemas = crate::scene::GameplaySchemaRegistry::load_dir(&schema_dir).unwrap();
        let idx = 0;
        let mut edits = ObjectInspectorDraft::testing_draft(world.scene_serial, &world.instances[idx]);
        let mut item = schemas.instantiate("InventoryItem").unwrap();
        item.insert(
            "display_name".into(),
            crate::scene::GameplayValue::String("Key".into()),
        );
        edits.gameplay.insert("InventoryItem".into(), item);
        edits.dirty_gameplay = true;
        edits.apply(&mut world, idx, &mut session);
        assert!(world.instances[idx].gameplay.contains_key("InventoryItem"));
        let cmd = session
            .undo
            .pop()
            .expect("generic component change must be undoable");
        crate::editor::undo::apply_command(&mut world, &cmd, true).unwrap();
        assert!(world.instances[idx].gameplay.is_empty());
        crate::editor::undo::apply_command(&mut world, &cmd, false).unwrap();
        assert_eq!(
            world.instances[idx].gameplay["InventoryItem"]["display_name"],
            crate::scene::GameplayValue::String("Key".into())
        );
    }

    #[test]
    fn nav_source_edit_is_undoable() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let idx = 0;
        let mut edits = ObjectInspectorDraft::testing_draft(world.scene_serial, &world.instances[idx]);
        edits.nav_source = true;
        edits.dirty_nav_source = true;
        edits.apply(&mut world, idx, &mut session);
        assert!(world.instances[idx].nav_source);
        let cmd = session.undo.pop().expect("undo-команда записана");
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo применён");
        assert!(!world.instances[idx].nav_source);
    }
}

#[cfg(test)]
mod material_ui_guard {
    /// Страж видимости секции «Материал» поверхности (egui-layout-guard):
    /// Unity-структура (строка «Шейдер:», фолдауты «Параметры поверхности»/
    /// «Встроенный PBR») рисуется панелью «Параметры» в ОБЕИХ вариантах
    /// (док + плавающее окно). Опорные подписи — снизу сгиба: «Карта
    /// emissive:» — последняя строка PBR-фолдаута, «Тесселяция» — дно
    /// опций поверхности.
    #[test]
    fn material_section_visible_headless_both_variants() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'guard-материал' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    mesh:
      source: { path: procedural:cube }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   screen: egui::Vec2|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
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
        let needles = [
            "Материал — поверхность",
            "Шейдер:",
            "Параметры поверхности",
            "Срез альфы",
            "Рендер-путь",
            "Тесселяция",
            "Встроенный PBR",
            "Карта альбедо:",
            "Карта emissive:",
            "Создать материал",
        ];
        // Док-панель.
        session.details.docked = true;
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 1400.0));
        for needle in needles {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        // Плавающее окно: первый кадр — sizing-пасс (ловушка №3), проверяем
        // со второго; окну — высокий rect, экран выше окна (ловушка №7).
        session.details.docked = false;
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        let _ = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        for needle in [
            "Параметры поверхности",
            "Тесселяция",
            "Карта emissive:",
            "Создать материал",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }
    }

    /// Страж «Hashed-альфа» на deferred-пути (egui-layout-guard): чекбокс
    /// рисуется при включённом срезе альфы на ОБОИХ рендер-путях (раньше
    /// виден был только при forward, deferred принудительно сбрасывал флаг).
    /// Фикстура — материал ноды: срез 0.5, рендер-путь deferred (дефолт).
    /// Оба варианта: док + плавающее окно.
    #[test]
    fn hashed_alpha_checkbox_visible_deferred_both_variants() {
        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'guard-hashed' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    mesh:
      source: { path: procedural:cube }
      material: { alpha_cutoff: 0.5 }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        // Фикстура — точно deferred + срез включён (иначе чекбокс по гейту
        // clip_on не рисуется и страж проверяет пустое).
        assert_eq!(world.instances[0].instance.material.alpha_cutoff, 0.5);
        assert!(
            !world.instances[0].instance.material.forward,
            "deferred-путь"
        );
        let mut session = crate::editor::test_session();
        session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   screen: egui::Vec2|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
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
        // Док-панель.
        session.details.docked = true;
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 1400.0));
        for needle in ["Срез альфы", "Рендер-путь", "Hashed-альфа"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал (deferred + срез): {texts:?}"
            );
        }
        // Плавающее окно: первый кадр — sizing-пасс (ловушка №3), проверяем
        // со второго; окну — высокий rect (ловушка №7).
        session.details.docked = false;
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        let _ = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        assert!(
            texts.iter().any(|t| t.contains("Hashed-альфа")),
            "плавающее окно: «Hashed-альфа» пропал (deferred + срез): {texts:?}"
        );
    }

    /// Страж .gmat-режима (Unity-инспектор): строка «Шейдер:» с пикером
    /// («(нет)» = встроенный PBR) и фолдаут «Карты и PBR материала» видны;
    /// inline-«Встроенный PBR» скрыт. Оба варианта: док + плавающее окно.
    #[test]
    fn material_asset_shader_picker_visible_both_variants() {
        let root = std::env::temp_dir().join(format!("ge_mat_picker_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/materials")).unwrap();
        let m = crate::graphon_material::GraphonMaterial::new("M");
        std::fs::write(
            root.join("assets/materials/M.gmat"),
            m.to_gmat_string().unwrap(),
        )
        .unwrap();

        // Замок общий с cwd-тестами браузера (CWD у процесса один).
        let _lock = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();

        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'guard-gmat' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    mesh:
      source: { path: procedural:cube }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        // Каталог звуковых поверхностей: строка «Звуковая поверхность»
        // комбо в «Параметрах поверхности» материала-ассета.
        world.project.surfaces = vec![crate::project::SurfaceDefinition {
            name: "concrete".into(),
            ..crate::project::SurfaceDefinition::default()
        }];
        let mut session = crate::editor::test_session();
        session.details.open = true;
        let uid = world
            .load_material_asset("materials/M.gmat")
            .expect("материал прогружен");
        session.assign_material(&mut world, 0, uid);
        session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));

        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   screen: egui::Vec2|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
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
        let needles = [
            "Шейдер:",
            "(нет)",
            "нет (встроенный PBR)",
            "Карты и PBR материала",
            "Звуковая поверхность",
        ];
        // Док-панель.
        session.details.docked = true;
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 1400.0));
        for needle in needles {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|t| t.contains("Встроенный PBR")),
            "док: inline-PBR у материала-ассета скрыт: {texts:?}"
        );
        // Плавающее окно — со второго кадра (sizing-пасс).
        session.details.docked = false;
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        let _ = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        for needle in ["Шейдер:", "Карты и PBR материала", "Звуковая поверхность"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }

        std::env::set_current_dir(prev).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Интеракция пикера (Unity Rebind): клик по комбо → выбор .gsg →
    /// .gmat на диске получил shader, мир зарезолвил граф. Пресс/релиз
    /// разными кадрами (ловушка egui-combo 9743f8d).
    #[test]
    fn material_asset_shader_pick_saves_to_disk() {
        let root = std::env::temp_dir().join(format!("ge_mat_pick_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/materials")).unwrap();
        std::fs::create_dir_all(root.join("assets/shader_graphs")).unwrap();
        let g = graphon_render::ShaderGraph::new_surface("rust");
        std::fs::write(
            root.join("assets/shader_graphs/rust.gsg"),
            g.to_gsg_string().unwrap(),
        )
        .unwrap();
        let m = crate::graphon_material::GraphonMaterial::new("M");
        std::fs::write(
            root.join("assets/materials/M.gmat"),
            m.to_gmat_string().unwrap(),
        )
        .unwrap();

        let _lock = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();

        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'pick-gmat' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    mesh:
      source: { path: procedural:cube }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        let uid = world
            .load_material_asset("materials/M.gmat")
            .expect("материал прогружен");
        session.assign_material(&mut world, 0, uid);
        session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));

        let ctx = egui::Context::default();
        // Кадр с вводом → (тексты, позиции текстов).
        let mut frame = |world: &mut crate::world::World,
                         session: &mut crate::editor::EditorSession,
                         events: Vec<egui::Event>|
         -> (Vec<String>, Vec<(String, egui::Pos2)>) {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1400.0),
            ));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::details::docked_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            let texts: Vec<(String, egui::Pos2)> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.job.text.clone(), t.pos)),
                    _ => None,
                })
                .collect();
            (texts.iter().map(|(t, _)| t.clone()).collect(), texts)
        };
        let find_near = |texts: &[(String, egui::Pos2)], row: &str, text: &str| {
            // Текст в строке «Шейдер:» — правее метки на той же строке.
            let anchor = texts
                .iter()
                .find(|(t, _)| t == row)
                .map(|(_, p)| *p)
                .unwrap_or_else(|| panic!("нет метки «{row}»"));
            texts
                .iter()
                .filter(|(t, p)| t == text && p.x > anchor.x && (p.y - anchor.y).abs() < 14.0)
                .map(|(_, p)| *p)
                .next()
                .unwrap_or_else(|| panic!("нет «{text}» правее «{row}»"))
        };
        let click = |pressed: bool, p: egui::Pos2| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        // Прогрев (sizing-пасс) + кадр с метками.
        frame(&mut world, &mut session, vec![]);
        let (texts, pos) = frame(&mut world, &mut session, vec![]);
        assert!(
            texts.iter().any(|t| t.contains("Шейдер:")),
            "строка «Шейдер:» не в кадре: {texts:?}"
        );
        // Открыть пикер: пресс/релиз по кнопке комбо («(нет)» в строке).
        let combo = find_near(&pos, "Шейдер:", "(нет)");
        frame(
            &mut world,
            &mut session,
            vec![egui::Event::PointerMoved(combo), click(true, combo)],
        );
        frame(&mut world, &mut session, vec![click(false, combo)]);
        // Выбрать .gsg в попапе: пункт рисуется ПОД комбо (отдельный слой),
        // ищем rel графа по всему кадру; пресс/релиз разными кадрами.
        let (texts, pos) = frame(&mut world, &mut session, vec![]);
        let item = *pos
            .iter()
            .find(|(t, _)| t == "shader_graphs/rust.gsg")
            .map(|(_, p)| p)
            .unwrap_or_else(|| panic!("пункт .gsg не открыт в попапе: {texts:?}"));
        frame(
            &mut world,
            &mut session,
            vec![egui::Event::PointerMoved(item), click(true, item)],
        );
        frame(&mut world, &mut session, vec![click(false, item)]);
        frame(&mut world, &mut session, vec![]);
        // Диск: шейдер записан; мир: резолвится на граф.
        let on_disk = std::fs::read_to_string(root.join("assets/materials/M.gmat")).unwrap();
        assert!(
            on_disk.contains("shader_graphs/rust.gsg"),
            ".gmat не получил шейдер: {on_disk}"
        );
        let resolved = world.resolve_material_asset(uid).expect("резолв");
        assert_eq!(
            resolved.shader,
            world.shader_uid_of("shader_graphs/rust.gsg").unwrap(),
            "граф зарезолвлен после смены"
        );

        std::env::set_current_dir(prev).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Фикстура «общие материалы»: temp-CWD + .gsg с exposed-параметром
    /// «ступень» (слайдер 0..10) + .gmat со ссылкой на граф. Возвращает
    /// (root, прежний CWD, замок CWD на весь тест, uid материала, uid графа,
    /// мир, сессия) — материал назначен обоим объектам сцены, выделен первый.
    #[allow(clippy::type_complexity)]
    fn shared_material_fixture(
        tag: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::sync::MutexGuard<'static, ()>,
        u64,
        u64,
        crate::world::World,
        crate::editor::EditorSession,
    ) {
        let root = std::env::temp_dir().join(format!("ge_mat_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/materials")).unwrap();
        std::fs::create_dir_all(root.join("assets/shader_graphs")).unwrap();
        let gsg = "version: 2\nkind: surface\nname: ступень\nparams:\n- name: ступень\n  default: 0\n  range: [0.0, 10.0]\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: param-scalar\n    name: ступень\n  - id: 2\n    pos: [10.0, 0.0]\n    kind: surface-output\nedges:\n  - { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }\n";
        std::fs::write(root.join("assets/shader_graphs/ступень.gsg"), gsg).unwrap();
        let mut m = crate::graphon_material::GraphonMaterial::new("M");
        m.shader = Some(crate::scene::GesRef {
            uid: 0,
            path: "shader_graphs/ступень.gsg".into(),
        });
        std::fs::write(
            root.join("assets/materials/M.gmat"),
            m.to_gmat_string().unwrap(),
        )
        .unwrap();

        let _lock = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();

        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'общий-материал' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    mesh:
      source: { path: procedural:cube }
  - id: 2
    name: Б
    mesh:
      source: { path: procedural:cube }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        let uid = world
            .load_material_asset("materials/M.gmat")
            .expect("материал прогружен");
        let gsg_uid = world
            .shader_uid_of("shader_graphs/ступень.gsg")
            .expect("граф прогружен");
        session.assign_material(&mut world, 0, uid);
        session.assign_material(&mut world, 1, uid);
        session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));
        (root, prev, _lock, uid, gsg_uid, world, session)
    }

    /// Чистый Unity (общие материалы): правка значения «Свойств шейдера»
    /// на одном объекте с назначенным .gmat пишется в sg_params АССЕТА —
    /// второй пользователь того же материала получает новое значение
    /// страницей рисуемой секции, файл .gmat обновлён на диске.
    #[test]
    fn gmat_param_edit_propagates_to_asset_and_users() {
        let (root, prev, _lock, uid, gsg_uid, mut world, mut session) =
            shared_material_fixture("prop");

        let ctx = egui::Context::default();
        let mut frame = |world: &mut crate::world::World,
                         session: &mut crate::editor::EditorSession,
                         events: Vec<egui::Event>|
         -> (Vec<String>, Vec<(String, egui::Pos2)>) {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1400.0),
            ));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::details::docked_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            let texts: Vec<(String, egui::Pos2)> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.job.text.clone(), t.pos)),
                    _ => None,
                })
                .collect();
            (texts.iter().map(|(t, _)| t.clone()).collect(), texts)
        };
        let click = |pressed: bool, p: egui::Pos2| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        // Прогрев + кадр с метками: строка параметра «ступень» сразу под
        // строкой «Шейдер:» (свойства слиты с пикером в секции «Материал»).
        frame(&mut world, &mut session, vec![]);
        let (texts, pos) = frame(&mut world, &mut session, vec![]);
        let label = pos
            .iter()
            .find(|(t, _)| t == "ступень")
            .map(|(_, p)| *p)
            .unwrap_or_else(|| panic!("строка параметра «ступень» не в кадре: {texts:?}"));
        // Ползунок правее метки на той же строке; значение внутри него.
        let handle = pos
            .iter()
            .find(|(t, p)| t == "0.00" && p.x > label.x && (p.y - label.y).abs() < 14.0)
            .map(|(_, p)| *p)
            .unwrap_or_else(|| panic!("ползунок не найден правее метки: {texts:?}"));
        // Драг вправо: пресс → ведение → релиз (разными кадрами).
        frame(
            &mut world,
            &mut session,
            vec![egui::Event::PointerMoved(handle), click(true, handle)],
        );
        for dx in [40.0, 80.0, 120.0, 160.0, 200.0] {
            frame(
                &mut world,
                &mut session,
                vec![egui::Event::PointerMoved(egui::pos2(
                    handle.x + dx,
                    handle.y,
                ))],
            );
        }
        frame(
            &mut world,
            &mut session,
            vec![click(false, egui::pos2(handle.x + 200.0, handle.y))],
        );
        frame(&mut world, &mut session, vec![]);

        // Ассет получил значение: мир, резолв (вход extract), диск.
        let value = world
            .materials
            .get(&uid)
            .and_then(|m| m.sg_params.get("ступень"))
            .cloned()
            .expect("параметр записан в ассет");
        match value {
            graphon_render::shader_graph::SgParamValue::Scalar(x) => {
                assert!(x > 5.0, "драг вправо должен заметно поднять значение: {x}")
            }
            other => panic!("ожидали Scalar, получено {other:?}"),
        }
        let resolved = world.resolve_material_asset(uid).expect("резолв ассета");
        assert_eq!(
            resolved.sg_params.get("ступень"),
            Some(&value),
            "резолв несёт новое значение"
        );
        let on_disk = std::fs::read_to_string(root.join("assets/materials/M.gmat")).unwrap();
        assert!(
            on_disk.contains("ступень"),
            ".gmat не обновлён на диске: {on_disk}"
        );

        // Распространение: секция ВТОРОГО объекта (без своих оверрайдов)
        // рисует страницу ассета с новым значением.
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        let entry = snap
            .surface_graphs
            .iter()
            .find(|g| g.uid == gsg_uid && g.params_page[0] > 5.0)
            .expect("страница графа со значением ассета");
        assert_eq!(
            snap.instances[1].material.sg_params_key, entry.params_key,
            "второй объект рисует страницу нового значения"
        );

        std::env::set_current_dir(prev).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Локальные оверрайды поверхности поверх .gmat (per-renderer, MPB):
    /// блок «Локальные оверрайды поверхности» виден построчно в ОБЕИХ
    /// вариантах панели (egui-layout-guard), «сброс» снимает ключ (ассет
    /// не тронут), «в ассет» переносит значение в .gmat (мир + диск) и
    /// снимает локальный ключ.
    #[test]
    fn local_surface_overrides_rows_reset_and_promote() {
        let (root, prev, _lock, uid, _gsg_uid, mut world, mut session) =
            shared_material_fixture("local");

        // Поверхностный оверрайд поверх ассета (старые сцены / patch).
        let with_override = |world: &mut crate::world::World| {
            let inst = &mut world.instances[0].instance;
            let (material, transparent) = (inst.material, inst.transparent);
            let sm = inst
                .surface_mats
                .entry(0)
                .or_insert(crate::world::SurfaceMat {
                    material,
                    sg_params: Default::default(),
                    material_asset: uid,
                    material_params: Default::default(),
                    transparent,
                });
            sm.sg_params.insert(
                "ступень".to_string(),
                graphon_render::shader_graph::SgParamValue::Scalar(3.0),
            );
        };
        with_override(&mut world);

        let ctx = egui::Context::default();
        let mut frame = |world: &mut crate::world::World,
                         session: &mut crate::editor::EditorSession,
                         screen: egui::Vec2,
                         events: Vec<egui::Event>|
         -> (Vec<String>, Vec<(String, egui::Pos2)>) {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            raw.events = events;
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
                    }
                });
            });
            full.textures_delta.clear();
            let texts: Vec<(String, egui::Pos2)> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.job.text.clone(), t.pos)),
                    _ => None,
                })
                .collect();
            (texts.iter().map(|(t, _)| t.clone()).collect(), texts)
        };
        let click = |pressed: bool, p: egui::Pos2| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let dock = egui::vec2(1600.0, 1400.0);

        // Видимость: док.
        frame(&mut world, &mut session, dock, vec![]);
        let (texts, pos) = frame(&mut world, &mut session, dock, vec![]);
        for needle in ["Локальные оверрайды поверхности (1)", "в ассет", "сброс"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        // Видимость: плавающее окно (первый кадр — sizing-пасс, ловушка №3;
        // высокий rect — ловушка №7).
        session.details.docked = false;
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        let float_screen = egui::vec2(1600.0, 5000.0);
        let _ = frame(&mut world, &mut session, float_screen, vec![]);
        let (texts, _) = frame(&mut world, &mut session, float_screen, vec![]);
        for needle in ["Локальные оверрайды поверхности (1)", "в ассет"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }
        session.details.docked = true;

        // «сброс»: ключ снят, ассет не изменился (кнопка одна — у ассета
        // явных значений пока нет).
        let (_, pos) = frame(&mut world, &mut session, dock, vec![]);
        let reset_p = pos
            .iter()
            .find(|(t, _)| t == "сброс")
            .map(|(_, p)| *p)
            .expect("кнопка «сброс» в кадре");
        frame(
            &mut world,
            &mut session,
            dock,
            vec![egui::Event::PointerMoved(reset_p), click(true, reset_p)],
        );
        frame(&mut world, &mut session, dock, vec![click(false, reset_p)]);
        frame(&mut world, &mut session, dock, vec![]);
        let sm = world.instances[0]
            .instance
            .surface_mats
            .get(&0)
            .expect("оверрайд поверхности жив");
        assert!(
            !sm.sg_params.contains_key("ступень"),
            "«сброс» не снял локальный ключ: {:?}",
            sm.sg_params
        );
        assert!(
            world
                .materials
                .get(&uid)
                .and_then(|m| m.sg_params.get("ступень"))
                .is_none(),
            "«сброс» не должен трогать ассет"
        );

        // «в ассет»: значение уехало в .gmat (мир + диск), ключ снят.
        with_override(&mut world);
        frame(&mut world, &mut session, dock, vec![]);
        let (_, pos) = frame(&mut world, &mut session, dock, vec![]);
        let promote_p = pos
            .iter()
            .find(|(t, _)| t == "в ассет")
            .map(|(_, p)| *p)
            .expect("кнопка «в ассет» в кадре");
        frame(
            &mut world,
            &mut session,
            dock,
            vec![egui::Event::PointerMoved(promote_p), click(true, promote_p)],
        );
        frame(
            &mut world,
            &mut session,
            dock,
            vec![click(false, promote_p)],
        );
        frame(&mut world, &mut session, dock, vec![]);
        let value = world
            .materials
            .get(&uid)
            .and_then(|m| m.sg_params.get("ступень"))
            .cloned()
            .expect("значение перенесено в ассет");
        assert_eq!(
            value,
            graphon_render::shader_graph::SgParamValue::Scalar(3.0),
            "в ассет уехало значение оверрайда"
        );
        let sm = world.instances[0]
            .instance
            .surface_mats
            .get(&0)
            .expect("оверрайд поверхности жив");
        assert!(
            !sm.sg_params.contains_key("ступень"),
            "«в ассет» не снял локальный ключ: {:?}",
            sm.sg_params
        );
        let on_disk = std::fs::read_to_string(root.join("assets/materials/M.gmat")).unwrap();
        assert!(
            on_disk.contains("ступень"),
            ".gmat не обновлён на диске: {on_disk}"
        );

        std::env::set_current_dir(prev).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Конвертация inline → ассет: кнопка «Создать материал» в инспекторе
    /// создаёт .gmat из значений поверхности (alpha_cutoff едет в ассет) и
    /// назначает её — поверхность больше не имеет per-object значений.
    #[test]
    fn inline_create_material_button_converts_surface() {
        let root = std::env::temp_dir().join(format!("ge_mat_conv_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/materials")).unwrap();

        let _lock = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();

        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'конверт' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    mesh:
      source: { path: procedural:cube }
      material: { alpha_cutoff: 0.5 }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));
        assert_eq!(world.instances[0].instance.material_asset, 0, "inline");

        let ctx = egui::Context::default();
        let mut frame = |world: &mut crate::world::World,
                         session: &mut crate::editor::EditorSession,
                         events: Vec<egui::Event>|
         -> (Vec<String>, Vec<(String, egui::Pos2)>) {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1400.0),
            ));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::details::docked_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            let texts: Vec<(String, egui::Pos2)> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.job.text.clone(), t.pos)),
                    _ => None,
                })
                .collect();
            (texts.iter().map(|(t, _)| t.clone()).collect(), texts)
        };
        let click = |pressed: bool, p: egui::Pos2| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        frame(&mut world, &mut session, vec![]);
        let (texts, pos) = frame(&mut world, &mut session, vec![]);
        let btn = pos
            .iter()
            .find(|(t, _)| t == "Создать материал")
            .map(|(_, p)| *p)
            .unwrap_or_else(|| panic!("кнопка «Создать материал» не в кадре: {texts:?}"));
        frame(
            &mut world,
            &mut session,
            vec![egui::Event::PointerMoved(btn), click(true, btn)],
        );
        frame(&mut world, &mut session, vec![click(false, btn)]);
        frame(&mut world, &mut session, vec![]);

        // Ассет создан из inline-значений и назначен поверхности.
        let on_disk =
            std::fs::read_to_string(root.join("assets/materials/А.gmat")).expect(".gmat создан");
        assert!(
            on_disk.contains("alpha_cutoff"),
            "inline-значение переехало в ассет: {on_disk}"
        );
        let sm = world.instances[0]
            .instance
            .surface_mats
            .get(&0)
            .expect("поверхность получила ассет");
        assert_ne!(sm.material_asset, 0, "материал назначен");
        let uid = sm.material_asset;
        let mat = world.materials.get(&uid).expect("ассет в мире");
        assert!(
            (mat.alpha_cutoff - 0.5).abs() < 1e-5,
            "срез альфы переехал в ассет: {}",
            mat.alpha_cutoff
        );
        assert!(sm.sg_params.is_empty(), "per-object значения очищены");

        std::env::set_current_dir(prev).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Страж слияния свойств шейдера с пикером (egui-layout-guard): при
    /// назначенном .gmat строки параметров идут СРАЗУ ПОД строкой «Шейдер:»
    /// (выше «Параметры поверхности») — как в окне материала. Проверяется
    /// позиционно в ОБЕИХ вариантах (док + плавающее окно). Заголовка
    /// «Свойства шейдера» больше нет — слито с секцией «Материал».
    #[test]
    fn gmat_shader_params_merged_under_shader_row_both_variants() {
        let (root, prev, _lock, _uid, _gsg_uid, mut world, mut session) =
            shared_material_fixture("guard");
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   screen: egui::Vec2|
         -> Vec<(String, egui::Pos2)> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
                    }
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.job.text.clone(), t.pos)),
                    _ => None,
                })
                .collect()
        };
        // Позиционный инвариант слияния: метка параметра «ступень»
        // (точное совпадение, не путь графа) ниже строки «Шейдер:» и
        // выше заголовка «Параметры поверхности».
        let check_merged = |texts: &[(String, egui::Pos2)], variant: &str| {
            let y = |needle: &str| {
                texts
                    .iter()
                    .find(|(t, _)| t == needle)
                    .map(|(_, p)| p.y)
                    .unwrap_or_else(|| panic!("{variant}: «{needle}» не в кадре: {texts:?}"))
            };
            let y_shader = y("Шейдер:");
            let y_param = y("ступень");
            let y_surface = y("Параметры поверхности");
            assert!(
                y_param > y_shader && y_param < y_surface,
                "{variant}: параметр не между «Шейдер:» ({y_shader}) и «Параметры \
                 поверхности» ({y_surface}): y_param={y_param}"
            );
        };
        // Док-панель.
        session.details.docked = true;
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 1400.0));
        check_merged(&texts, "док");
        // Плавающее окно: первый кадр — sizing-пасс (ловушка №3), проверяем
        // со второго.
        session.details.docked = false;
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        let _ = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        check_merged(&texts, "плавающее окно");

        std::env::set_current_dir(prev).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Маркер рассогласования класса графа и прозрачности поверхности:
    /// glass-граф на непрозрачном объекте рендер молча роняет
    /// (graph_applies) — инспектор обязан показать предупреждение; у
    /// совпавшего класса маркера нет. Оба варианта окна «Параметры».
    #[test]
    fn class_mismatch_shows_warning_marker_both_variants() {
        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'mismatch-guard' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    mesh:
      source: { path: procedural:cube }
  - id: 2
    name: Б
    mesh:
      source: { path: procedural:cube }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        // Прямая регистрация (без диска): glass-граф и surface-граф.
        let mut glass = graphon_render::ShaderGraph::new_surface("стекло");
        glass.kind = graphon_render::SgKind::Glass;
        let glass_uid: u64 = 0xF3B1_0000_0000_0001;
        world.shader_graphs.insert(glass_uid, glass);
        world
            .shader_graph_paths
            .insert(glass_uid, "shader_graphs/glass.gsg".into());
        let surf_uid: u64 = 0xF3B1_0000_0000_0002;
        world
            .shader_graphs
            .insert(surf_uid, graphon_render::ShaderGraph::new_surface("опак"));
        world
            .shader_graph_paths
            .insert(surf_uid, "shader_graphs/surf.gsg".into());
        let mut session = crate::editor::test_session();
        session.details.open = true;
        // Объект 0 — glass на непрозрачном (маркер), объект 1 — surface
        // (маркера нет). Назначение — UI-путь (сидированный оверрайд 41b).
        session.assign_surface_shader(&mut world, 0, 0, glass_uid);
        session.assign_surface_shader(&mut world, 1, 0, surf_uid);
        // A stale mesh flag must not change the explicitly opaque section.
        world.instances[1].instance.transparent = true;

        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   docked: bool|
         -> Vec<String> {
            session.details.docked = docked;
            let mut texts = Vec::new();
            // Два кадра: первый прогон нового плавающего окна —
            // sizing-пасс (шейпов нет, ловушка egui-layout-guard №3).
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    // Плавающее окно не ограничено доком — даём высоту
                    // под весь инспектор, чтобы хвост (материал) не ушёл
                    // за валик скролла.
                    if docked {
                        egui::vec2(1600.0, 1400.0)
                    } else {
                        egui::vec2(1600.0, 5000.0)
                    },
                ));
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(1.0);
                let float = !docked;
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if float {
                            crate::details::float_ui(ui, world, session);
                        } else {
                            crate::details::docked_ui(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                texts = full
                    .shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            texts
        };
        let needle = "Граф не применяется";
        // Плавающему окну размер задаётся из сохранённого rect (экран не
        // ограничивает) — как в gmat-страже: высота под весь инспектор.
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        for docked in [true, false] {
            session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));
            let texts = run(&mut world, &mut session, docked);
            let variant = if docked {
                "док"
            } else {
                "плавающее окно"
            };
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "{variant}: маркер рассогласования класса не показан: {texts:?}"
            );
            // Контроль: surface-граф на непрозрачном — маркера нет.
            session.select_entity_slot(&world, crate::editor::EntitySlot::Object(1));
            let texts = run(&mut world, &mut session, docked);
            assert!(
                !texts.iter().any(|t| t.contains(needle)),
                "{variant}: маркер есть у совпавшего класса: {texts:?}"
            );
        }
    }

    /// Страж inline-ветки слитых свойств шейдера (egui-layout-guard):
    /// поверхность с raw .gsg (без .gmat) рисует параметры сразу под
    /// строкой «Шейдер:» — в обоих вариантах окна «Параметры».
    #[test]
    fn inline_shader_params_merged_under_shader_row_both_variants() {
        let dir = std::env::temp_dir().join(format!("ge_inline_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gsg_path = dir.join("inline.gsg");
        std::fs::write(
            &gsg_path,
            "version: 2\nkind: surface\nname: ступень\nparams:\n- name: ступень\n  default: 0\n  range: [0.0, 10.0]\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: param-scalar\n    name: ступень\n  - id: 2\n    pos: [10.0, 0.0]\n    kind: surface-output\nedges:\n  - { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }\n",
        )
        .unwrap();
        let key = gsg_path.to_string_lossy().replace('\\', "/");

        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'inline-guard' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    mesh:
      source: { path: procedural:cube }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        let suid = world.load_shader_graph(&key).unwrap();
        let mut session = crate::editor::test_session();
        // UI-путь назначения графа поверхности (как пикер в инспекторе):
        // object-level assign не обновляет сидированный surface-оверрайд
        // (модель 41b — «PBR-оверрайд» в «Поверхностях»).
        session.assign_surface_shader(&mut world, 0, 0, suid);
        session.details.open = true;
        session.select_entity_slot(&world, crate::editor::EntitySlot::Object(0));

        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   screen: egui::Vec2|
         -> Vec<(String, egui::Pos2)> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.0);
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
                    }
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.job.text.clone(), t.pos)),
                    _ => None,
                })
                .collect()
        };
        let check = |texts: &[(String, egui::Pos2)], variant: &str| {
            let y = |needle: &str| {
                texts
                    .iter()
                    .find(|(t, _)| t == needle)
                    .map(|(_, p)| p.y)
                    .unwrap_or_else(|| panic!("{variant}: «{needle}» не в кадре: {texts:?}"))
            };
            let y_shader = y("Шейдер:");
            let y_param = y("ступень");
            let y_surface = y("Параметры поверхности");
            assert!(
                y_param > y_shader && y_param < y_surface,
                "{variant}: inline-параметр не между «Шейдер:» ({y_shader}) и «Параметры \
                 поверхности» ({y_surface}): y_param={y_param}"
            );
        };
        session.details.docked = true;
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 1400.0));
        check(&texts, "док");
        session.details.docked = false;
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        let _ = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        let texts = run(&mut world, &mut session, egui::vec2(1600.0, 5000.0));
        check(&texts, "плавающее окно");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
#[path = "virtual_surface_tests.rs"]
mod virtual_surface_tests;
