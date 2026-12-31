//! Single authoring path for Behavior, Audio and the combined Components view.
//! Data lives in the typed scene/World registry or an actual child AudioEmitter.
use super::*;
use crate::{
    behavior_graph::BgValue,
    details::InspectorCategory as Cat,
    scene::{
        ComponentKey, ComponentKind as Kind, ComponentRegistry, ComponentRow,
        GameplaySchemaRegistry as Schemas,
    },
};

fn audio(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::AudioSource | Kind::SurfaceBinding | Kind::FootstepEmitter
    )
}
fn in_filter(kind: &Kind, category: Cat) -> bool {
    match category {
        Cat::Audio => audio(kind),
        Cat::Behavior => !audio(kind),
        _ => true,
    }
}
fn label<'a>(kind: &'a Kind, schemas: Option<&'a Schemas>) -> &'a str {
    match kind {
        Kind::Interactable => "Взаимодействие",
        Kind::BehaviorGraph => "Behavior Graph",
        Kind::AudioSource => "Источник звука",
        Kind::SurfaceBinding => "Привязка поверхности",
        Kind::FootstepEmitter => "Шаги (риг)",
        Kind::GameplaySchema(name) => schemas
            .and_then(|r| r.schemas.get(name))
            .map(|s| s.label.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(name),
    }
}
fn schemas(s: &EditorSession) -> Option<&Schemas> {
    s.gameplay_schemas.as_ref().and_then(|r| r.as_ref().ok())
}

pub(super) fn add_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    category: Cat,
) {
    add_to_slots(ui, world, session, &[EntitySlot::Object(idx)], category);
}
pub(super) fn multi_add_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    slots: &[EntitySlot],
) {
    add_to_slots(ui, world, session, slots, Cat::Components);
}

fn add_to_slots(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    slots: &[EntitySlot],
    category: Cat,
) {
    let Some(EntitySlot::Object(first)) = slots.first() else {
        return;
    };
    let owner = world.instances[*first].id;
    let id = ui.id().with((
        "component_palette",
        world.scene_serial,
        owner,
        category.key(),
    ));
    let locked=slots.iter().any(|slot|!matches!(slot,EntitySlot::Object(i) if world.instances.get(*i).is_some_and(|obj|!session.locked.contains(&obj.id))));
    let button = ui
        .add_enabled(!locked, egui::Button::new("Добавить компонент"))
        .on_hover_text(
            "Выберите компонент или перетащите сюда граф поведения / звук из браузера ассетов.",
        );
    let open_id = id.with("open");
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
    if button.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(open_id, open));
    }
    let mut choice = None;
    if open && !locked {
        let qid = id.with("search");
        let mut query = ui
            .data_mut(|d| d.remove_temp::<String>(qid))
            .unwrap_or_default();
        let response = ui.add(
            egui::TextEdit::singleline(&mut query)
                .hint_text("Поиск компонента…")
                .desired_width(ui.available_width()),
        );
        if button.clicked() {
            response.request_focus();
        }
        let q = query.trim().to_lowercase();
        ui.data_mut(|d| d.insert_temp(qid, query));
        let fallback = Schemas::default();
        let registry = schemas(session).unwrap_or(&fallback);
        egui::ScrollArea::vertical().id_salt(id.with("results")).max_height(165.).show(ui,|ui|{
            let mut found=false;
            for desc in ComponentRegistry::catalog(registry) {
                let name=label(&desc.kind,Some(registry));
                if !in_filter(&desc.kind,category) || !(q.is_empty() || name.to_lowercase().contains(&q) || desc.label.to_lowercase().contains(&q) || format!("{:?}",desc.kind).to_lowercase().contains(&q)) {continue;}
                found=true;
                let available=desc.multiple || slots.iter().any(|slot|matches!(slot,EntitySlot::Object(i) if !world.instances[*i].component_rows().iter().any(|r| r.kind==desc.kind)));
                if ui.add_enabled(available,egui::Button::selectable(false,name)).clicked(){
                    choice=Some(desc.kind);
                }
            }
            if !found{ui.weak("Нет совпадений");}
        });
        if ui.small_button("Обновить схемы .gcs").clicked() {
            session.gameplay_schemas = None;
            ui.ctx().request_repaint();
        }
        if let Some(Err(error)) = &session.gameplay_schemas {
            ui.colored_label(egui::Color32::YELLOW, error);
        }
        if choice.is_some() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ui.data_mut(|d| d.insert_temp(open_id, false));
        }
    }
    let pending = id.with("choose_graph");
    if choice == Some(Kind::BehaviorGraph) {
        ui.data_mut(|d| d.insert_temp(pending, true));
        choice = None;
    }
    let mut graph = None;
    let mut clip = None;
    if !locked && ui.data(|d| d.get_temp::<bool>(pending).unwrap_or(false)) {
        ui.label("Выберите граф поведения (.geb)");
        match asset_pick_ui(
            ui,
            pending,
            &[crate::content_browser::AssetKind::BehaviorGraph],
            None,
        ) {
            PickChange::Assign(path) => {
                graph = Some(path);
                ui.data_mut(|d| d.insert_temp(pending, false));
            }
            PickChange::Clear => {
                ui.data_mut(|d| d.insert_temp(pending, false));
            }
            PickChange::None => {}
        }
        if ui.small_button("Отмена").clicked() {
            ui.data_mut(|d| d.insert_temp(pending, false));
        }
    }
    use crate::content_browser::AssetKind;
    let accepted: &[AssetKind] = match category {
        Cat::Audio => &[AssetKind::Sound],
        Cat::Behavior => &[AssetKind::BehaviorGraph],
        _ => &[AssetKind::Sound, AssetKind::BehaviorGraph],
    };
    if !locked {
        if let Some(drop) = asset_drop_target(
            ui,
            button.rect,
            accepted,
            |p| !p.is_empty(),
            "Добавить компонент",
        ) {
            match drop.kind {
                AssetKind::Sound => {
                    choice = Some(Kind::AudioSource);
                    clip = Some(drop.key)
                }
                AssetKind::BehaviorGraph => graph = Some(drop.rel),
                _ => {}
            }
        }
    }
    let result = if let Some(path) = graph {
        attach_graph_file(world, session, slots, &path)
    } else if let Some(kind) = choice {
        add_batch(world, session, slots, &kind, None, clip.as_deref())
    } else {
        return;
    };
    if let Err(message) = result {
        session.add_toast(crate::toast::Kind::Error, message);
    }
}

/// Structural actions are not continuous drags. Isolate the undo commands so
/// several clicks on one object cannot merge together or into the previous edit.
fn discrete<T>(session: &mut EditorSession, f: impl FnOnce(&mut EditorSession) -> T) -> T {
    let previous = std::mem::take(&mut session.undo);
    let result = f(session);
    let cmds = std::mem::replace(&mut session.undo, previous);
    if !cmds.is_empty() {
        session.push(Command::Batch { cmds });
    }
    result
}

fn graph_assignment_available(world: &World, owner: u64) -> Result<(), String> {
    if world.simulation_behavior_assignment_locked(owner) {
        Err(
            "Нельзя менять граф поведения: представление A-Life приостановлено или переключается"
                .into(),
        )
    } else {
        Ok(())
    }
}

fn attach_graph_file(
    world: &mut World,
    session: &mut EditorSession,
    slots: &[EntitySlot],
    path: &str,
) -> Result<(), String> {
    // Reimport / UID sidecar creation is an authoring effect too: do not touch the asset on a rejected drop.
    checked_owners(world, session, slots, &Kind::BehaviorGraph)?;
    let uid = world.load_behavior_graph(path)?;
    add_batch(world, session, slots, &Kind::BehaviorGraph, Some(uid), None)
}

fn checked_owners(
    world: &World,
    session: &EditorSession,
    slots: &[EntitySlot],
    kind: &Kind,
) -> Result<Vec<usize>, String> {
    let mut owners = Vec::new();
    for &slot in slots {
        let EntitySlot::Object(i) = slot else {
            return Err("Можно добавлять только на объекты".into());
        };
        let object = world.instances.get(i).ok_or("Объект удалён")?;
        if kind == &Kind::BehaviorGraph {
            graph_assignment_available(world, object.id)?;
        }
        if session.locked.contains(&object.id) {
            return Err("Объект заблокирован".into());
        }
        if session
            .scene_of_entity(object.id)
            .is_some_and(|h| h != session.active_scene())
        {
            return Err("Сначала сделайте сцену объекта активной".into());
        }
        if !owners.contains(&i) {
            owners.push(i);
        }
        if object.id == 0 {
            return Err("Недействительный ID объекта".into());
        }
    }
    Ok(owners)
}

fn add_batch(
    world: &mut World,
    session: &mut EditorSession,
    slots: &[EntitySlot],
    kind: &Kind,
    uid: Option<u64>,
    clip: Option<&str>,
) -> Result<(), String> {
    let owners = checked_owners(world, session, slots, kind)?;
    if kind == &Kind::AudioSource {
        let ids = owners
            .into_iter()
            .map(|i| world.instances[i].id)
            .collect::<Vec<_>>();
        let mut spawned = Vec::new();
        // Adding to a linked prefab can fail even after normal owner validation.
        // Roll back successful children in reverse before recording any batch.
        let old_redo = std::mem::take(&mut session.redo);
        let was_dirty = session.is_dirty();
        let result = discrete(session, |session| {
            for id in ids {
                match super::audio_source::add_source(world, session, id, clip) {
                    Ok(child) => spawned.push(child),
                    Err(message) => {
                        let cmds = std::mem::take(&mut session.undo);
                        if !cmds.is_empty() {
                            crate::editor::undo::apply_command(
                                world,
                                &Command::Batch { cmds },
                                true,
                            )
                            .map_err(|e| format!("{message}; откат: {e}"))?;
                        }
                        return Err(message);
                    }
                }
            }
            Ok(())
        });
        if result.is_err() {
            session.redo = old_redo;
            if let Some(i) = session.scene_index(session.active_scene()) {
                for id in spawned {
                    session.scenes[i].entity_ids.remove(&id);
                }
                session.scenes[i].dirty = was_dirty;
            }
        }
        return result;
    }
    // Stage all changes before writing any live object (atomic validation for multi-select).
    let empty = Schemas::default();
    let registry = schemas(session).unwrap_or(&empty);
    let mut changed = Vec::new();
    for i in owners {
        let obj = &world.instances[i];
        if kind != &Kind::BehaviorGraph && obj.component_rows().iter().any(|r| &r.kind == kind) {
            continue;
        }
        let mut after = obj.clone();
        after.add_component(kind.clone(), uid, registry)?;
        changed.push((i, after));
    }
    discrete(session, |session| {
        for (i, after) in changed {
            let owner = after.id;
            let before = std::mem::replace(&mut world.instances[i], after);
            let after = world.instances[i].clone();
            session.push_entity_edit(
                world,
                EntitySlot::Object(i),
                EntityValue::Object(before),
                EntityValue::Object(after),
            );
            world.sync_object_components(owner);
            world.touch();
        }
    });
    Ok(())
}

#[derive(Clone, PartialEq)]
enum Values {
    Interaction(crate::scene::Interactable),
    Surface(crate::scene::SurfaceBindings),
    Footsteps(crate::scene::FootstepRig),
    Gameplay(String, crate::scene::GameplayFields),
    Graph(u64, BTreeMap<String, BgValue>),
}
#[derive(Clone)]
struct Copied {
    scene: u64,
    owner: u64,
    values: Values,
}

fn graph_field_names(world: &World, obj: &WorldObject, uid: u64) -> Vec<String> {
    world
        .behavior_graphs
        .get(&uid)
        .map(|graph| {
            graph
                .vars
                .iter()
                .filter(|v| {
                    !obj.behavior_graph
                        .iter()
                        .take_while(|id| **id != uid)
                        .any(|id| {
                            world
                                .behavior_graphs
                                .get(id)
                                .is_some_and(|g| g.vars.iter().any(|p| p.name == v.name))
                        })
                })
                .map(|v| v.name.clone())
                .collect()
        })
        .unwrap_or_default()
}
fn values(world: &World, obj: &WorldObject, row: &ComponentRow) -> Option<Values> {
    match &row.kind {
        Kind::Interactable => obj.interactable.clone().map(Values::Interaction),
        Kind::SurfaceBinding => Some(Values::Surface(obj.sound_surfaces.clone())),
        Kind::FootstepEmitter => obj.footsteps.clone().map(Values::Footsteps),
        Kind::GameplaySchema(name) => obj
            .gameplay
            .get(name)
            .map(|v| Values::Gameplay(name.clone(), v.clone())),
        Kind::BehaviorGraph => {
            let uid = row.graph_uid?;
            Some(Values::Graph(
                uid,
                graph_field_names(world, obj, uid)
                    .into_iter()
                    .filter_map(|name| Some((name.clone(), obj.script_params.get(&name)?.clone())))
                    .collect(),
            ))
        }
        Kind::AudioSource => None,
    }
}
fn defaults(obj: &WorldObject, row: &ComponentRow, registry: Option<&Schemas>) -> Option<Values> {
    match &row.kind {
        Kind::Interactable => Some(Values::Interaction(crate::scene::Interactable {
            enabled: obj.interactable.as_ref()?.enabled,
            ..Default::default()
        })),
        Kind::SurfaceBinding => Some(Values::Surface(Default::default())),
        Kind::FootstepEmitter => Some(Values::Footsteps(Default::default())),
        Kind::GameplaySchema(name) => {
            Some(Values::Gameplay(name.clone(), registry?.instantiate(name)?))
        }
        Kind::BehaviorGraph => Some(Values::Graph(row.graph_uid?, Default::default())),
        Kind::AudioSource => None,
    }
}
enum Action {
    Enable(bool),
    Remove,
    Reset,
    Paste(Copied),
}
fn contains_entity(v: &Values) -> bool {
    match v {
        Values::Graph(_, vs) => vs
            .values()
            .any(|v| matches!(v,BgValue::Entity(id) if *id!=0)),
        Values::Gameplay(_, vs) => {
            let mut found = false;
            for v in vs.values() {
                v.visit_references(&mut |v| {
                    found |= matches!(v,crate::scene::GameplayValue::Entity(id) if *id!=0)
                });
            }
            found
        }
        _ => false,
    }
}
fn write_values(
    obj: &mut WorldObject,
    row: &ComponentRow,
    v: Values,
    names: &[String],
) -> Result<(), String> {
    match (&row.kind, v) {
        (Kind::Interactable, Values::Interaction(mut val)) => {
            val.enabled = row.enabled;
            obj.interactable = Some(val);
        }
        (Kind::SurfaceBinding, Values::Surface(val)) => obj.sound_surfaces = val,
        (Kind::FootstepEmitter, Values::Footsteps(val)) => obj.footsteps = Some(val),
        (Kind::GameplaySchema(n), Values::Gameplay(src, val)) if n == &src => {
            obj.gameplay.insert(n.clone(), val);
        }
        (Kind::BehaviorGraph, Values::Graph(uid, vs)) if Some(uid) == row.graph_uid => {
            for n in names {
                if let Some(v) = vs.get(n) {
                    obj.script_params.insert(n.clone(), v.clone());
                } else {
                    obj.script_params.remove(n);
                }
            }
        }
        _ => return Err("Тип или схема компонента не совпадает".into()),
    }
    Ok(())
}
fn apply(
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    key: ComponentKey,
    action: Action,
) -> Result<(), String> {
    let obj = world.instances.get(idx).ok_or("Объект удалён")?;
    if session.locked.contains(&obj.id) {
        return Err("Объект заблокирован".into());
    }
    let row = obj
        .component_rows()
        .into_iter()
        .find(|r| r.key == key)
        .ok_or("Компонент уже удалён")?;
    if row.kind == Kind::BehaviorGraph && matches!(&action, Action::Enable(_) | Action::Remove) {
        graph_assignment_available(world, obj.id)?;
    }
    let mut next = obj.clone();
    match action {
        Action::Enable(b) => {
            if !next.set_component_enabled(key, b) {
                return Ok(());
            }
        }
        Action::Remove => {
            if !next.remove_component(key) {
                return Ok(());
            }
        }
        action => {
            let v = match action {
                Action::Reset => defaults(obj, &row, schemas(session)).ok_or("Схема недоступна")?,
                Action::Paste(c) => {
                    if contains_entity(&c.values)
                        && (world.scene_serial != c.scene || row.key.owner_id != c.owner)
                    {
                        return Err("Поля содержат ссылки на сущности другого владельца".into());
                    }
                    c.values
                }
                _ => unreachable!(),
            };
            let names = row
                .graph_uid
                .map(|uid| graph_field_names(world, obj, uid))
                .unwrap_or_default();
            if let Values::Gameplay(name, fields) = &v {
                if let Some(schema) = schemas(session).and_then(|s| s.schemas.get(name)) {
                    schema.validate(fields)?;
                }
            }
            write_values(&mut next, &row, v, &names)?;
            if values(world, obj, &row) == values(world, &next, &row) {
                return Ok(());
            }
        }
    }
    let owner = next.id;
    let before = std::mem::replace(&mut world.instances[idx], next);
    let after = world.instances[idx].clone();
    discrete(session, |s| {
        s.push_entity_edit(
            world,
            EntitySlot::Object(idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        )
    });
    world.sync_object_components(owner);
    world.touch();
    Ok(())
}

/// Cache only membership: fields and asset diagnostics are always read from the live World.
/// Undo, structural edits, reparent and scene reload invalidate this authoring revision.
#[derive(Default)]
pub(super) struct RowCache {
    stamp: Option<(u64, u64, u64, usize)>,
    rows: std::sync::Arc<[ComponentRow]>,
    sources: std::sync::Arc<[u64]>,
}
impl RowCache {
    fn resolve(
        &mut self,
        world: &World,
        index: usize,
    ) -> (std::sync::Arc<[ComponentRow]>, std::sync::Arc<[u64]>) {
        let obj = &world.instances[index];
        let stamp = (
            world.scene_serial,
            world.scene_version,
            obj.id,
            world.emitters.len(),
        );
        if self.stamp != Some(stamp) {
            self.rows = obj.component_rows().into();
            self.sources = world
                .emitters
                .iter()
                .filter(|e| e.parent == Some(obj.id))
                .map(|e| e.id)
                .collect();
            self.stamp = Some(stamp);
        }
        (self.rows.clone(), self.sources.clone())
    }
}
pub(super) fn cards_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    category: Cat,
    draft: &mut ObjectInspectorDraft,
) {
    let _time = crate::component_cpu::scope(crate::component_cpu::Section::Inspector);
    let owner = world.instances[idx].id;
    let readonly = session.locked.contains(&owner)
        || session
            .scene_of_entity(owner)
            .is_some_and(|h| h != session.active_scene());
    let (rows, children) = draft.component_cache.resolve(world, idx);
    let mut command = None;
    let clipboard = egui::Id::new("graphon_component_field_clipboard");
    let mut emitted = false;
    for row in rows.iter().filter(|r| in_filter(&r.kind, category)) {
        emitted = true;
        ui.push_id(
            ("object_component", owner, &row.kind, row.key.local_id),
            |ui| {
                if readonly {
                    ui.disable();
                }
                let name = label(&row.kind, schemas(session));
                let metric = match &row.kind {
                    Kind::GameplaySchema(_) => "obj_gameplay",
                    Kind::BehaviorGraph => "obj_script",
                    Kind::Interactable => "obj_interactable",
                    _ => "obj_footsteps",
                };
                let _timing = crate::inspector_cpu::section_ui(metric);
                let header = egui::CollapsingHeader::new(egui::RichText::new(name).strong())
                    .id_salt("card")
                    .default_open(true);
                header.show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut enabled = row.enabled;
                        if ui.checkbox(&mut enabled, "Включён").changed() {
                            command = Some((row.key, Action::Enable(enabled)));
                        }
                        ui.menu_button("⋯", |ui| {
                            if ui.button("Копировать значения").clicked() {
                                if let Some(v) = values(world, &world.instances[idx], row) {
                                    ui.data_mut(|d| {
                                        d.insert_temp(
                                            clipboard,
                                            std::sync::Arc::new(Copied {
                                                scene: world.scene_serial,
                                                owner,
                                                values: v,
                                            }),
                                        )
                                    });
                                }
                                ui.close();
                            }
                            let can_paste = ui.data(|d| {
                                d.get_temp::<std::sync::Arc<Copied>>(clipboard).is_some()
                            });
                            if ui
                                .add_enabled(can_paste, egui::Button::new("Вставить значения"))
                                .clicked()
                            {
                                if let Some(v) =
                                    ui.data(|d| d.get_temp::<std::sync::Arc<Copied>>(clipboard))
                                {
                                    command = Some((row.key, Action::Paste((*v).clone())));
                                }
                                ui.close();
                            }
                            if ui.button("Сбросить значения").clicked() {
                                command = Some((row.key, Action::Reset));
                                ui.close();
                            }
                            if ui.button("Удалить компонент").clicked() {
                                command = Some((row.key, Action::Remove));
                                ui.close();
                            }
                        });
                    });
                    match &row.kind {
                        Kind::Interactable => {
                            super::object::interactable_fields(ui, world, idx, draft)
                        }
                        Kind::SurfaceBinding => {
                            super::object::surface_fields(ui, world, idx, draft)
                        }
                        Kind::FootstepEmitter => {
                            super::object::footstep_fields(ui, world, idx, draft)
                        }
                        Kind::GameplaySchema(name) => super::gameplay::gameplay_fields_ui(
                            ui,
                            world,
                            idx,
                            name,
                            draft,
                            schemas(session),
                        ),
                        Kind::BehaviorGraph => {
                            if let Some(uid) = row.graph_uid {
                                super::object_material::graph_component_fields(
                                    ui, world, session, idx, uid, draft,
                                );
                            }
                        }
                        Kind::AudioSource => {}
                    }
                });
            },
        );
    }
    if category == Cat::Audio {
        for &child in children.iter() {
            emitted = true;
            ui.push_id(("audio_child", owner, child), |ui| {
                super::audio_source::source_card(ui, world, session, owner, child)
            });
        }
    }
    if !emitted {
        ui.weak(if category == Cat::Audio {
            "Звуковые компоненты не добавлены"
        } else {
            "Компоненты поведения не добавлены"
        });
    }
    if let Some((key, action)) = command {
        if let Err(error) = apply(world, session, idx, key, action) {
            session.add_toast(crate::toast::Kind::Error, error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (World, EditorSession) {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        for object in &mut world.instances {
            object.interactable = None;
            object.footsteps = None;
        }
        let mut session = crate::editor::test_session();
        session.gameplay_schemas = Some(Ok(Default::default()));
        (world, session)
    }
    #[test]
    fn alife_pending_and_suspended_graph_actions_are_rejected_before_multiselect_writes() {
        use graphon_simulation::{SimulationEntityKind, SimulationProfile};
        let (mut w, mut s) = setup();
        let uid = 94001021;
        w.behavior_graphs.insert(
            uid,
            crate::behavior_graph::BehaviorGraph::new("component-alife"),
        );
        w.instances[1].behavior_graph = vec![uid];
        let node = w.instances[1].id;
        let key = w.instances[1]
            .component_rows()
            .into_iter()
            .find(|r| r.kind == Kind::BehaviorGraph)
            .unwrap()
            .key;
        w.start_play();
        let entity = w
            .simulation_register_entity(
                node,
                SimulationEntityKind::Dynamic,
                SimulationProfile::default(),
            )
            .unwrap();
        w.simulation_request_behavior(entity, false, 10).unwrap();
        for pending in [true, false] {
            if !pending {
                w.update(0.0);
            }
            assert!(w.simulation_behavior_assignment_locked(node));
            let err = add_batch(
                &mut w,
                &mut s,
                &[EntitySlot::Object(0), EntitySlot::Object(1)],
                &Kind::BehaviorGraph,
                Some(uid),
                None,
            )
            .unwrap_err();
            assert!(err.contains("A-Life"));
            let error = attach_graph_file(
                &mut w,
                &mut s,
                &[EntitySlot::Object(0), EntitySlot::Object(1)],
                "must-not-be-read.geb",
            )
            .unwrap_err();
            assert!(
                error.contains("A-Life"),
                "should reject the drop before disk access: {error}"
            );
            assert!(apply(&mut w, &mut s, 1, key, Action::Enable(false)).is_err());
            assert!(apply(&mut w, &mut s, 1, key, Action::Remove).is_err());
            assert!(w.instances[0].behavior_graph.is_empty());
            assert_eq!(w.instances[1].behavior_graph, vec![uid]);
            assert!(s.undo.is_empty());
        }
        w.stop_play();
    }

    #[test]
    fn component_multiselect_actions_are_atomic_and_undo_separately() {
        let (mut world, mut s) = setup();
        let indices = [EntitySlot::Object(0), EntitySlot::Object(1)];
        let owners = [world.instances[0].id, world.instances[1].id];
        s.locked.insert(owners[1]);
        assert!(add_batch(
            &mut world,
            &mut s,
            &indices,
            &Kind::Interactable,
            None,
            None
        )
        .is_err());
        assert_eq!(s.undo.len(), 0);
        assert!(world.instances[..2]
            .iter()
            .all(|obj| obj.interactable.is_none()));
        s.locked.clear();
        add_batch(
            &mut world,
            &mut s,
            &indices,
            &Kind::Interactable,
            None,
            None,
        )
        .unwrap();
        assert_eq!(s.undo.len(), 1);
        assert!(world.instances[..2]
            .iter()
            .all(|obj| obj.interactable.is_some()));
        add_batch(
            &mut world,
            &mut s,
            &indices,
            &Kind::FootstepEmitter,
            None,
            None,
        )
        .unwrap();
        assert_eq!(s.undo.len(), 2);
        s.undo(&mut world);
        assert!(world.instances[..2]
            .iter()
            .all(|obj| obj.interactable.is_some() && obj.footsteps.is_none()));
        s.undo(&mut world);
        assert!(world.instances[..2]
            .iter()
            .all(|obj| obj.interactable.is_none()));
        s.redo(&mut world);
        assert!(world.instances[..2]
            .iter()
            .all(|obj| obj.interactable.is_some()));
    }
    #[test]
    fn component_clipboard_keeps_target_identity_and_enabled_state() {
        let (mut world, mut s) = setup();
        add_batch(
            &mut world,
            &mut s,
            &[EntitySlot::Object(0), EntitySlot::Object(1)],
            &Kind::Interactable,
            None,
            None,
        )
        .unwrap();
        let kind_row = |o: &WorldObject| {
            o.component_rows()
                .into_iter()
                .find(|r| r.kind == Kind::Interactable)
                .unwrap()
        };
        world.instances[0].interactable.as_mut().unwrap().prompt = "Use door".into();
        let source = kind_row(&world.instances[0]);
        let target = kind_row(&world.instances[1]);
        let before = world.instances[1].interactable.clone();
        let copied = Copied {
            scene: world.scene_serial,
            owner: source.key.owner_id,
            values: values(&world, &world.instances[0], &source).unwrap(),
        };
        apply(&mut world, &mut s, 1, target.key, Action::Enable(false)).unwrap();
        apply(&mut world, &mut s, 1, target.key, Action::Paste(copied)).unwrap();
        assert_eq!(kind_row(&world.instances[1]).key, target.key);
        let c = world.instances[1].interactable.as_ref().unwrap();
        assert_eq!(c.prompt, "Use door");
        assert!(!c.enabled);
        apply(&mut world, &mut s, 1, target.key, Action::Remove).unwrap();
        assert!(world.instances[1].interactable.is_none());
        s.undo(&mut world);
        assert_eq!(
            world.instances[1].interactable.as_ref().unwrap().prompt,
            "Use door"
        );
        apply(&mut world, &mut s, 1, target.key, Action::Reset).unwrap();
        assert_eq!(
            world.instances[1].interactable.as_ref().unwrap().prompt,
            before.unwrap().prompt
        );
    }
    #[test]
    fn component_cache_reuses_idle_rows_but_reloads_after_undo() {
        let (mut world, mut s) = setup();
        let mut cache = RowCache::default();
        add_batch(
            &mut world,
            &mut s,
            &[EntitySlot::Object(0)],
            &Kind::Interactable,
            None,
            None,
        )
        .unwrap();
        let (a, b) = cache.resolve(&world, 0);
        let (c, d) = cache.resolve(&world, 0);
        assert!(std::sync::Arc::ptr_eq(&a, &c) && std::sync::Arc::ptr_eq(&b, &d));
        assert!(a.iter().any(|r| r.kind == Kind::Interactable));
        s.undo(&mut world);
        assert!(!cache
            .resolve(&world, 0)
            .0
            .iter()
            .any(|r| r.kind == Kind::Interactable));
    }
}
