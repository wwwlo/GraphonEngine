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

use super::gameplay::generated::Edit as GeneratedEdit;
use crate::scene::{GameplayFields, GesRef};

fn registry<'a>(world: &'a World, session: &'a EditorSession) -> Option<&'a Schemas> {
    world
        .component_schemas
        .as_deref()
        .or_else(|| schemas(session))
}

fn requires_assignment_guard(kind: &Kind, schemas: Option<&Schemas>) -> bool {
    // When the declaration is missing, never assume a suspended component was data-only.
    matches!(kind, Kind::GameplaySchema(name) if !schemas.and_then(|r|r.schemas.get(name)).is_some_and(|s|s.behavior.is_none()))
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
        let registry = registry(world, session).unwrap_or(&fallback);
        egui::ScrollArea::vertical().id_salt(id.with("results")).max_height(165.).show(ui,|ui|{
            let mut found=false;
            for desc in ComponentRegistry::catalog(registry) {
                let name=label(&desc.kind,Some(registry));
                if !in_filter(&desc.kind,category) || !(q.is_empty() || name.to_lowercase().contains(&q) || desc.label.to_lowercase().contains(&q) || format!("{:?}",desc.kind).to_lowercase().contains(&q)) {continue;}
                found=true;
                let assignment_locked=(desc.kind==Kind::BehaviorGraph || requires_assignment_guard(&desc.kind,Some(registry))) && slots.iter().any(|slot|matches!(slot,EntitySlot::Object(i) if world.simulation_behavior_assignment_locked(world.instances[*i].id)));
                let available=!assignment_locked && (desc.multiple || slots.iter().any(|slot|matches!(slot,EntitySlot::Object(i) if !world.instances[*i].component_rows().iter().any(|r| r.kind==desc.kind))));
                if ui.add_enabled(available,egui::Button::selectable(false,name)).clicked(){
                    choice=Some(desc.kind);
                }
            }
            if !found{ui.weak("Нет совпадений");}
        });
        if ui.small_button("Обновить схемы .gcs").clicked() {
            if let Err(error) = world
                .reload_component_schemas_in(std::path::Path::new(crate::asset_ids::ASSETS_ROOT))
            {
                session.add_toast(crate::toast::Kind::Error, error);
            }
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
        if kind == &Kind::BehaviorGraph || requires_assignment_guard(kind, registry(world, session))
        {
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
    let registry = registry(world, session).unwrap_or(&empty);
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
    Gameplay(String, GameplayFields, Option<GesRef>, Option<GesRef>),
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
        Kind::GameplaySchema(name) => obj.gameplay.get(name).map(|v| {
            Values::Gameplay(
                name.clone(),
                v.clone(),
                obj.component_metadata.profile(name).cloned(),
                obj.component_metadata.linked_schema(name).cloned(),
            )
        }),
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
            let registry = registry?;
            let mut fields = registry.instantiate(name)?;
            if registry.is_linked(name) {
                let schema = registry.schemas.get(name)?;
                // Unknown/hidden payload remains intact; reset only the declared overrides.
                fields = obj.gameplay.get(name)?.clone();
                for (key, prop) in &schema.properties {
                    fields.remove(key);
                    for alias in &prop.formerly {
                        fields.remove(alias);
                    }
                }
            }
            Some(Values::Gameplay(
                name.clone(),
                fields,
                obj.component_metadata.profile(name).cloned(),
                obj.component_metadata.linked_schema(name).cloned(),
            ))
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
    Generated(GeneratedEdit),
}
fn contains_entity(v: &Values) -> bool {
    match v {
        Values::Graph(_, vs) => vs
            .values()
            .any(|v| matches!(v,BgValue::Entity(id) if *id!=0)),
        Values::Gameplay(_, vs, _, _) => {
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
        (Kind::GameplaySchema(n), Values::Gameplay(src, val, profile, schema)) if n == &src => {
            if obj.component_metadata.linked_schema(n).map(|r| r.uid)
                != schema.as_ref().map(|r| r.uid)
            {
                return Err("UID схем компонентов не совпадает".into());
            }
            obj.component_metadata.set_profile(n, profile);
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
/// Preserve hidden/newer profile fields; an edited renamed field replaces only its own aliases.
fn merge_profile_values(
    schema: &crate::scene::GameplaySchema,
    base: &GameplayFields,
    overrides: GameplayFields,
) -> GameplayFields {
    let mut result = base.clone();
    for (key, value) in overrides {
        if let Some(field) = schema.properties.get(&key) {
            for alias in &field.formerly {
                result.remove(alias);
            }
            result.insert(key, value);
        }
    }
    result
}
fn attachment_error(obj: &WorldObject, kind: &Kind, registry: Option<&Schemas>) -> Option<String> {
    let Kind::GameplaySchema(name) = kind else {
        return None;
    };
    let identity = obj.component_metadata.linked_schema(name);
    match registry {
        Some(r) => r.validate_attachment(name, identity).err(),
        None if identity.is_some() => Some("Схема .gcs недоступна".into()),
        _ => None,
    }
}

fn saved_attachment(obj: &WorldObject, kind: &Kind) -> bool {
    matches!(kind,Kind::GameplaySchema(name) if obj.component_metadata.linked_schema(name).is_some())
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
    if saved_attachment(obj, &row.kind)
        || requires_assignment_guard(&row.kind, registry(world, session))
        || (row.kind == Kind::BehaviorGraph
            && matches!(&action, Action::Enable(_) | Action::Remove))
    {
        graph_assignment_available(world, obj.id)?;
    }
    if session
        .scene_of_entity(obj.id)
        .is_some_and(|scene| scene != session.active_scene())
    {
        return Err("Сначала сделайте сцену активной".into());
    }
    if matches!(
        &action,
        Action::Generated(_) | Action::Reset | Action::Paste(_)
    ) {
        if let Some(reason) = attachment_error(obj, &row.kind, registry(world, session)) {
            return Err(reason);
        }
    }
    let mut next = obj.clone();
    match action {
        Action::Generated(edit) => {
            let Kind::GameplaySchema(ref name) = row.kind else {
                return Err("Не игровой компонент".into());
            };
            let schemas = registry(world, session).ok_or("Схемы недоступны")?;
            if !schemas.is_linked(name) {
                return Err("Нет связанного графа".into());
            }
            if let Some(reason) = schemas.diagnostic(name) {
                return Err(reason.to_owned());
            }
            match edit {
                GeneratedEdit::OpenGraph(path) => {
                    session.behavior_editing = Some(path);
                    session.behavior_editor_open = true;
                    return Ok(());
                }
                GeneratedEdit::Field { key, value } => {
                    let field = schemas
                        .schemas
                        .get(name)
                        .and_then(|schema| schema.properties.get(&key))
                        .ok_or("Свойство больше не экспортируется")?;
                    let fields = next.gameplay.get_mut(name).ok_or("Компонент удалён")?;
                    if let Some(v) = value.as_ref() {
                        field.validate(v)?;
                    }
                    for alias in &field.formerly {
                        fields.remove(alias);
                    }
                    match value {
                        Some(v) => {
                            fields.insert(key, v);
                        }
                        None => {
                            fields.remove(&key);
                        }
                    }
                }
                GeneratedEdit::Profile(profile) => {
                    if let Some(r) = profile.as_ref() {
                        schemas.profile_values(name, r)?;
                    }
                    next.component_metadata.set_profile(name, profile);
                }
                GeneratedEdit::PublishProfile => {
                    if world.playing {
                        return Err("Профиль можно изменять только вне Play".into());
                    }
                    let profile = obj
                        .component_metadata
                        .profile(name)
                        .ok_or("Профиль не назначен")?;
                    let raw = schemas.profile_values(name, profile)?;
                    let published = schemas.resolved_overrides(
                        name,
                        obj.gameplay.get(name).ok_or("Компонент удалён")?,
                    )?;
                    if published.is_empty() {
                        return Err("Нет экспортированных локальных значений".into());
                    }
                    let schema = schemas.schemas.get(name).ok_or("Схема недоступна")?;
                    let values = merge_profile_values(schema, raw, published);
                    if &values != raw {
                        let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
                        schemas.save_profile(
                            &root.join("gameplay_components"),
                            profile,
                            name,
                            &values,
                        )?;
                        world.reload_component_schemas_in(root)?;
                    }
                    return Ok(());
                }
                GeneratedEdit::Create(stem) => {
                    let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
                    let profile = schemas.create_profile(
                        &root.join("gameplay_components"),
                        &stem,
                        name,
                        &GameplayFields::new(),
                    )?;
                    world.reload_component_schemas_in(root)?;
                    next.component_metadata.set_profile(name, Some(profile));
                }
            }
            if values(world, &world.instances[idx], &row) == values(world, &next, &row) {
                return Ok(());
            }
        }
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
                Action::Reset => {
                    defaults(obj, &row, registry(world, session)).ok_or("Схема недоступна")?
                }
                Action::Paste(c) => {
                    if contains_entity(&c.values)
                        && (world.scene_serial != c.scene || row.key.owner_id != c.owner)
                    {
                        return Err("Поля содержат ссылки на сущности другого владельца".into());
                    }
                    let mut values = c.values;
                    if let Values::Gameplay(name, fields, profile, schema) = &mut values {
                        if let Some(reg) = registry(world, session).filter(|r| r.is_linked(name)) {
                            reg.validate_attachment(name, schema.as_ref())?;
                            reg.effective_fields(name, fields, profile.as_ref())?;
                            // Pasting live settings must not drop payload belonging to a newer
                            // editor, or replace dormant fields when they happen to share a key.
                            if let Some(schema) = reg.schemas.get(name) {
                                for (key, value) in obj.gameplay.get(name).into_iter().flatten() {
                                    if !schema.properties.contains_key(key)
                                        && !schema
                                            .properties
                                            .values()
                                            .any(|f| f.formerly.contains(key))
                                    {
                                        fields.insert(key.clone(), value.clone());
                                    }
                                }
                            }
                        }
                    }
                    values
                }
                _ => unreachable!(),
            };
            let names = row
                .graph_uid
                .map(|uid| graph_field_names(world, obj, uid))
                .unwrap_or_default();
            if let Values::Gameplay(name, fields, profile, schema_ref) = &v {
                if let Some(reg) = registry(world, session) {
                    reg.validate_attachment(name, schema_ref.as_ref())?;
                    if reg.is_linked(name) {
                        if let Some(r) = profile.as_ref() {
                            reg.profile_values(name, r)?;
                        }
                    } else if let Some(schema) = reg.schemas.get(name) {
                        schema.validate(fields)?;
                    }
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
                if readonly
                    || ((saved_attachment(&world.instances[idx], &row.kind)
                        || requires_assignment_guard(&row.kind, registry(world, session)))
                        && world.simulation_behavior_assignment_locked(owner))
                {
                    ui.disable();
                }
                let attachment_error =
                    attachment_error(&world.instances[idx], &row.kind, registry(world, session));
                let name = label(
                    &row.kind,
                    if attachment_error.is_some() {
                        None
                    } else {
                        registry(world, session)
                    },
                );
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
                            let can_paste = attachment_error.is_none()
                                && ui.data(|d| {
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
                            if ui
                                .add_enabled(
                                    attachment_error.is_none(),
                                    egui::Button::new("Сбросить значения"),
                                )
                                .clicked()
                            {
                                command = Some((row.key, Action::Reset));
                                ui.close();
                            }
                            if ui.button("Удалить компонент").clicked() {
                                command = Some((row.key, Action::Remove));
                                ui.close();
                            }
                        });
                    });
                    if let Some(reason) = attachment_error.as_ref() {
                        ui.colored_label(egui::Color32::YELLOW, reason);
                        if let Kind::GameplaySchema(name) = &row.kind {
                            let object = &world.instances[idx];
                            if let Some(link) = object.component_metadata.linked_schema(name) {
                                ui.weak(format!("UID исходной схемы: {}", link.uid))
                                    .on_hover_text(&link.path);
                            }
                            ui.weak("Сохранённые значения не изменены.");
                        }
                        return;
                    }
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
                        Kind::GameplaySchema(name) => {
                            let registry = registry(world, session);
                            if let Some((r, schema)) = registry.and_then(|r| {
                                r.schemas
                                    .get(name)
                                    .filter(|s| s.behavior.is_some())
                                    .map(|s| (r, s))
                            }) {
                                if let Some(edit) =
                                    super::gameplay::generated::show(ui, world, idx, r, schema)
                                {
                                    command = Some((row.key, Action::Generated(edit)));
                                }
                            } else {
                                super::gameplay::gameplay_fields_ui(
                                    ui, world, idx, name, draft, registry,
                                );
                            }
                        }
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
        let g = crate::behavior_graph::BehaviorGraph::new("Linked");
        let schema = crate::scene::GameplaySchema::from_behavior_graph(
            "Linked",
            GesRef {
                uid,
                path: "linked.geb".into(),
            },
            &g,
        )
        .unwrap();
        let mut registry = Schemas::default();
        registry.schemas.insert(schema.name.clone(), schema);
        w.component_schemas = Some(std::sync::Arc::new(registry));
        w.instances[1]
            .gameplay
            .insert("Linked".into(), GameplayFields::new());
        let kind = Kind::GameplaySchema("Linked".into());
        let linked_key = w.instances[1]
            .component_rows()
            .into_iter()
            .find(|r| r.kind == kind)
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
            assert!(add_batch(
                &mut w,
                &mut s,
                &[EntitySlot::Object(0), EntitySlot::Object(1)],
                &kind,
                None,
                None
            )
            .unwrap_err()
            .contains("A-Life"));
            assert!(!w.instances[0].gameplay.contains_key("Linked"));
            for action in [
                Action::Reset,
                Action::Remove,
                Action::Enable(false),
                Action::Generated(GeneratedEdit::Profile(None)),
                Action::Generated(GeneratedEdit::Create("should-not-be-written".into())),
            ] {
                assert!(apply(&mut w, &mut s, 1, linked_key, action)
                    .unwrap_err()
                    .contains("A-Life"));
            }
            assert!(w.instances[1].gameplay.contains_key("Linked"));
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
