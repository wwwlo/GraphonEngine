//! A generated component owns a normal Behavior scheduler entry. Only the
//! authoring identity and the source of initial variables differ from direct .geb slots.
use super::*;
use crate::scene::{ComponentGraphSlot, GameplaySchemaRegistry};
use std::path::Path;
pub(super) type Inputs = BTreeMap<String, crate::behavior_graph::BgValue>;
type Assignment = (ComponentGraphSlot, Inputs);

impl World {
    /// The catalog belongs to the project, not the scene. Staged save restore
    /// must see the same verified assets *before* validating suspended runtimes.
    pub(super) fn adopt_component_catalog(&mut self, source: &World) {
        let Some(registry) = source.component_schemas.as_ref() else {
            return;
        };
        for name in registry.schemas.keys() {
            if let (Some(link), Some(graph)) =
                (registry.bound_behavior(name), registry.bound_graph(name))
            {
                self.behavior_graphs
                    .entry(link.uid)
                    .or_insert_with(|| graph.clone());
                self.behavior_graph_paths
                    .entry(link.uid)
                    .or_insert_with(|| graph_rel_key(&link.path));
            }
        }
        self.component_schemas = Some(registry.clone());
    }
    pub(super) fn ensure_component_schemas(&mut self) {
        if self.component_schemas.is_none() {
            if let Err(e) =
                self.load_component_catalog(Path::new(crate::content_browser::ROOT), false)
            {
                log::warn!("Компоненты: {e}");
            }
        }
    }

    pub(crate) fn reload_component_schemas_in(&mut self, root: &Path) -> Result<(), String> {
        self.load_component_catalog(root, true)
    }

    fn load_component_catalog(&mut self, root: &Path, reconcile: bool) -> Result<(), String> {
        let loaded = GameplaySchemaRegistry::load_dir_with_assets(
            &root.join("gameplay_components"),
            &self.assets,
        );
        let (next, error) = match loaded {
            Ok(next) => (next, None),
            Err(e) => (GameplaySchemaRegistry::default(), Some(e)),
        };
        let old = self.component_schemas.clone();
        let changed_owners = if self.playing && reconcile {
            let mut owners = Vec::new();
            for object in self.instances.iter().filter(|o| !o.gameplay.is_empty()) {
                let changed = object.gameplay.keys().any(|name| {
                    let old_ref = old.as_deref().and_then(|r| r.bound_behavior(name));
                    let new_ref = next.bound_behavior(name);
                    old_ref != new_ref
                        || (new_ref.is_some()
                            && (old.as_deref().and_then(|r| r.bound_graph(name))
                                != next.bound_graph(name)
                                || old
                                    .as_deref()
                                    .and_then(|r| Self::linked_inputs(r, object, name))
                                    != Self::linked_inputs(&next, object, name)))
                });
                if !changed {
                    continue;
                }
                if self.simulation_behavior_assignment_locked(object.id) {
                    return Err(format!(
                        "Компонент {}: граф приостановлен A-Life; повторите после Attach",
                        object.id
                    ));
                }
                owners.push(object.id);
            }
            owners
        } else {
            Vec::new()
        };
        let next = Arc::new(next);
        // Preflight every graph before changing either the schema cache or graph plans.
        let mut verified = BTreeMap::new();
        for name in next.schemas.keys() {
            if let (Some(reference), Some(graph)) =
                (next.bound_behavior(name), next.bound_graph(name))
            {
                if self.behavior_graphs.get(&reference.uid) != Some(graph)
                    && self.component_graph_asset_locked(reference.uid)
                {
                    return Err(format!("{}: граф занят A-Life", reference.path));
                }
                verified
                    .entry(reference.uid)
                    .or_insert((reference.path.clone(), graph));
            }
        }
        self.component_schemas = Some(next.clone());
        for (uid, (path, graph)) in verified {
            if self.behavior_graphs.get(&uid) != Some(graph)
                || self.behavior_graph_paths.get(&uid) != Some(&graph_rel_key(&path))
            {
                self.install_component_graph_asset(uid, graph.clone(), &path)?;
            }
        }
        for owner in changed_owners {
            self.sync_object_components(owner);
        }
        error.map_or(Ok(()), Err)
    }

    fn schema_identity_matches(
        registry: &GameplaySchemaRegistry,
        object: &WorldObject,
        name: &str,
    ) -> bool {
        registry
            .validate_attachment(name, object.component_metadata.linked_schema(name))
            .is_ok()
    }

    fn linked_inputs(
        registry: &GameplaySchemaRegistry,
        object: &WorldObject,
        name: &str,
    ) -> Option<Inputs> {
        let local = object.active_gameplay(name)?;
        if !Self::schema_identity_matches(registry, object, name) {
            return None;
        }
        registry.bound_behavior(name)?;
        let effective = registry
            .effective_fields(name, local, object.component_metadata.profile(name))
            .and_then(|fields| registry.runtime_fields(name, &fields));
        match effective {
            Ok(values) => Some(values),
            Err(e) => {
                log::warn!("{} / {name}: {e}", object.id);
                None
            }
        }
    }
    pub(super) fn linked_assignments(&self, object: &WorldObject) -> Vec<Assignment> {
        let Some(registry) = self.component_schemas.as_deref() else {
            return vec![];
        };
        object
            .gameplay
            .keys()
            .filter_map(|name| {
                let reference = registry.bound_behavior(name)?;
                let inputs = Self::linked_inputs(registry, object, name)?;
                Some((
                    ComponentGraphSlot {
                        id: crate::scene::object_components::schema_id(name),
                        uid: reference.uid,
                    },
                    inputs,
                ))
            })
            .collect()
    }
    pub(crate) fn linked_component_assignment_changed(
        &self,
        a: &WorldObject,
        b: &WorldObject,
    ) -> bool {
        self.linked_assignments(a) != self.linked_assignments(b)
    }
    pub(super) fn authored_runtime_slots(&self, o: &WorldObject) -> Vec<ComponentGraphSlot> {
        let mut slots = o.active_graph_slots();
        slots.extend(self.linked_assignments(o).into_iter().map(|(slot, _)| slot));
        slots
    }
    pub(super) fn has_linked_graph(&self, object: &WorldObject, uid: u64) -> bool {
        self.component_schemas.as_deref().is_some_and(|registry| {
            object
                .gameplay
                .keys()
                .any(|name| registry.bound_behavior(name).is_some_and(|r| r.uid == uid))
        })
    }
    pub(super) fn start_object_component_graphs(&mut self) {
        if self.instances.iter().any(|o| !o.gameplay.is_empty()) {
            self.ensure_component_schemas();
        }
        self.component_inputs.clear();
        // Catalog installation may have resolved a previously missing direct graph.
        // Play entry is the single point where no live editor runtime is retained.
        self.play_bg.clear();
        for i in 0..self.instances.len() {
            let o = &self.instances[i];
            if o.behavior_graph.is_empty() && o.gameplay.is_empty() {
                continue;
            }
            let owner = o.id;
            let direct = o.active_graph_slots();
            let linked = self.linked_assignments(o);
            let direct_params = (!direct.is_empty()).then(|| o.script_params.clone());
            if let Some(params) = direct_params {
                for slot in direct {
                    self.start_component_graph(owner, slot.uid, slot.id, &params);
                }
            }
            for (slot, inputs) in linked {
                if self.start_component_graph(owner, slot.uid, slot.id, &inputs) {
                    self.component_inputs
                        .entry(owner)
                        .or_default()
                        .insert(slot.id, inputs);
                }
            }
        }
    }
    /// Reapply only authoring inputs that actually changed. A neighboring edit must
    /// not rewind script state, delay queues, or exported variables mutated by the graph.
    pub(super) fn update_component_inputs(&mut self, owner: u64, linked: &[Assignment]) {
        let old = self.component_inputs.remove(&owner).unwrap_or_default();
        if linked.is_empty() {
            return;
        }
        let mut next = BTreeMap::new();
        for (slot, inputs) in linked {
            let previous = old.get(&slot.id);
            if previous != Some(inputs) {
                if let Some(entry) = self.play_bg.iter_mut().find(|p| {
                    p.entity == owner && p.component_id == slot.id && p.graph_uid == slot.uid
                }) {
                    for (name, value) in inputs {
                        if previous.and_then(|m| m.get(name)) == Some(value) {
                            continue;
                        }
                        if let Some(i) = entry.plan.graph.var_slot(name) {
                            if let Some(v) =
                                entry.rt.vars.get_mut(i).filter(|v| v.ty() == value.ty())
                            {
                                *v = value.clone();
                            }
                        }
                    }
                }
            }
            next.insert(slot.id, inputs.clone());
        }
        self.component_inputs.insert(owner, next);
    }
}

impl World {
    pub(super) fn uses_linked_property(&self, owner: u64, name: &str) -> bool {
        self.component_schemas
            .as_deref()
            .is_some_and(|r| r.is_linked(name))
            || self.vehicle_object_index(owner).is_some_and(|i| {
                self.instances[i]
                    .component_metadata
                    .linked_schema(name)
                    .is_some()
            })
    }
    /// Public GameplayProperty nodes operate on component data. SetVar, unlike an
    /// explicit property write, mutates private execution state of one instance.
    pub(super) fn linked_property_get(
        &self,
        owner: u64,
        name: &str,
        property: &str,
    ) -> Option<crate::behavior_graph::BgValue> {
        let object = &self.instances[self.vehicle_object_index(owner)?];
        object.active_gameplay(name)?;
        let registry = self.component_schemas.as_deref()?;
        if !Self::schema_identity_matches(registry, object, name) {
            return None;
        }
        let uid = registry.bound_behavior(name)?.uid;
        let slot = crate::scene::object_components::schema_id(name);
        if let Some(value) = self
            .component_property_writes
            .get(&(owner, slot, uid))
            .and_then(|v| v.get(property))
        {
            return Some(value.clone());
        }
        if self.playing {
            return self
                .component_inputs
                .get(&owner)?
                .get(&slot)?
                .get(property)
                .cloned();
        }
        Self::linked_inputs(registry, object, name)?.remove(property)
    }
    pub(super) fn linked_property_set(
        &mut self,
        owner: u64,
        name: &str,
        property: &str,
        value: crate::behavior_graph::BgValue,
    ) -> Result<(), String> {
        use crate::{behavior_graph::BgValue, scene::GameplayValue};
        if self.simulation_behavior_assignment_locked(owner) {
            return Err("Поле компонента заблокировано переходом A-Life".into());
        }
        let idx = self.vehicle_object_index(owner).ok_or("Объект не найден")?;
        let slot = crate::scene::object_components::schema_id(name);
        let registry = self
            .component_schemas
            .as_deref()
            .ok_or("Нет схем компонентов")?;
        if !Self::schema_identity_matches(registry, &self.instances[idx], name) {
            return Err("Исходная схема компонента недоступна".into());
        }
        let uid = registry
            .bound_behavior(name)
            .ok_or("Граф компонента недоступен")?
            .uid;
        let field = registry
            .schemas
            .get(name)
            .and_then(|schema| schema.properties.get(property))
            .ok_or_else(|| format!("Поле {name}.{property} не экспортировано"))?;
        let payload = match &value {
            BgValue::F32(f) => GameplayValue::Float(*f),
            BgValue::Bool(b) => GameplayValue::Bool(*b),
            BgValue::Str(s) => GameplayValue::String(s.clone()),
            BgValue::Vec3(v) => GameplayValue::Vec3(*v),
            BgValue::Entity(id) => GameplayValue::Entity(*id),
        };
        field.validate(&payload)?;
        if !self
            .component_inputs
            .get(&owner)
            .is_some_and(|m| m.contains_key(&slot))
        {
            return Err("Нет активного экземпляра компонента".into());
        }
        // Like data-only .gcs, an explicit write updates the Play object's copy.
        // Never materialize defaults or write to the source scene/schema/profile.
        self.instances[idx]
            .active_gameplay_mut(name)
            .ok_or("Компонент отключён")?
            .insert(property.to_owned(), payload);
        self.component_property_writes
            .entry((owner, slot, uid))
            .or_default()
            .insert(property.to_owned(), value);
        Ok(())
    }
    pub(super) fn flush_component_property_writes(&mut self) {
        if self.component_property_writes.is_empty() {
            return;
        }
        for ((owner, slot, uid), writes) in self.component_property_writes.drain() {
            let Some(entry) = self
                .play_bg
                .iter_mut()
                .find(|p| p.entity == owner && p.component_id == slot && p.graph_uid == uid)
            else {
                continue;
            };
            for (name, value) in writes {
                if let Some(var) = entry
                    .plan
                    .graph
                    .var_slot(&name)
                    .and_then(|i| entry.rt.vars.get_mut(i))
                {
                    if var.ty() == value.ty() {
                        *var = value.clone();
                        if let Some(seed) = self
                            .component_inputs
                            .get_mut(&owner)
                            .and_then(|slots| slots.get_mut(&slot))
                        {
                            seed.insert(name, value);
                        }
                    }
                }
            }
        }
    }
}
