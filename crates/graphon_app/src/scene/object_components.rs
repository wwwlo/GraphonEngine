//! Typed authoring view over the existing mesh-object data. Component identities
//! are scoped to the owning scene entity; asset UIDs never identify an instance.
use super::{GameplayFields, GameplaySchemaRegistry};
use crate::world::WorldObject;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ComponentKind {
    Interactable,
    BehaviorGraph,
    AudioSource,
    SurfaceBinding,
    FootstepEmitter,
    GameplaySchema(String),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ComponentKey {
    pub owner_id: u64,
    pub local_id: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentRow {
    pub key: ComponentKey,
    pub kind: ComponentKind,
    pub enabled: bool,
    pub graph_uid: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct ComponentDescriptor {
    pub kind: ComponentKind,
    pub label: String,
    pub multiple: bool,
}
pub struct ComponentRegistry;
impl ComponentRegistry {
    pub fn catalog(schemas: &GameplaySchemaRegistry) -> Vec<ComponentDescriptor> {
        use ComponentKind::*;
        let mut entries: Vec<_> = [
            (Interactable, "Взаимодействие", false),
            (BehaviorGraph, "Граф поведения", true),
            (AudioSource, "Источник звука", true),
            (SurfaceBinding, "Поверхность", false),
            (FootstepEmitter, "Источник шагов", false),
        ]
        .into_iter()
        .map(|(kind, label, multiple)| ComponentDescriptor {
            kind,
            label: label.to_owned(),
            multiple,
        })
        .collect();
        entries.extend(
            schemas
                .schemas
                .iter()
                .map(|(name, schema)| ComponentDescriptor {
                    kind: GameplaySchema(name.clone()),
                    multiple: false,
                    label: if schema.label.is_empty() {
                        name.clone()
                    } else {
                        schema.label.clone()
                    },
                }),
        );
        entries
    }
}

// Use distinct identity domains; legacy and new graph slots can never alias.
const DOMAIN_MASK: u64 = 0x0fff_ffff_ffff_ffff;
const LEGACY_GRAPH: u64 = 1 << 60;
const NEW_GRAPH: u64 = 2 << 60;
const SCHEMA: u64 = 3 << 60;

pub(crate) fn component_name_id(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}
pub(crate) fn schema_id(name: &str) -> u64 {
    SCHEMA | (component_name_id(name) & DOMAIN_MASK)
}
pub(crate) fn is_schema_slot(id:u64)->bool { id & !DOMAIN_MASK == SCHEMA }
pub(crate) fn matches_saved_component(live:u64,saved:u64)->bool {
    live==saved || (saved==0 && !is_schema_slot(live))
}
fn singular_id(kind: &ComponentKind) -> Option<u64> {
    match kind {
        ComponentKind::Interactable => Some(1),
        ComponentKind::SurfaceBinding => Some(2),
        ComponentKind::FootstepEmitter => Some(3),
        ComponentKind::GameplaySchema(s) => Some(schema_id(s)),
        _ => None,
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentGraphSlot {
    pub uid: u64,
    pub id: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct StoredMetadata {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    graph_slots: Vec<ComponentGraphSlot>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    profiles: BTreeMap<String, super::GesRef>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    linked_schemas: BTreeMap<String, super::GesRef>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    disabled: BTreeSet<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    surface_binding: bool,
    #[serde(skip_serializing_if = "zero")]
    next_id: u64,
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    unknown: BTreeMap<String, serde_yaml_ng::Value>,
}
fn zero(n: &u64) -> bool {
    *n == 0
}
/// One nullable pointer on a mesh without component edits. Pure enumeration
/// never materializes metadata and thus never marks a legacy scene dirty.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ComponentMetadata(Option<Box<StoredMetadata>>);
impl ComponentMetadata {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    /// Shared project profile; effective fields are never stored on a scene object.
    pub fn profile(&self, name: &str) -> Option<&super::GesRef> {
        self.0.as_ref()?.profiles.get(name)
    }
    pub fn profile_refs(&self) -> impl Iterator<Item = (&str, &super::GesRef)> {
        self.0
            .iter()
            .flat_map(|m| m.profiles.iter().map(|(k, v)| (k.as_str(), v)))
    }
    pub fn set_profile(&mut self, name: &str, profile: Option<super::GesRef>) -> bool {
        if self.profile(name) == profile.as_ref() {
            return false;
        }
        if let Some(profile) = profile {
            self.edit().profiles.insert(name.to_owned(), profile);
        } else if let Some(m) = self.0.as_mut() {
            m.profiles.remove(name);
            self.prune();
        }
        true
    }
    /// Authoritative identity for a graph-backed component, independent of any profile.
    pub fn linked_schema(&self, name: &str) -> Option<&super::GesRef> {
        self.0.as_ref()?.linked_schemas.get(name)
    }
    pub fn linked_schema_refs(&self) -> impl Iterator<Item = (&str, &super::GesRef)> {
        self.0
            .iter()
            .flat_map(|m| m.linked_schemas.iter().map(|(k, v)| (k.as_str(), v)))
    }
    pub fn set_linked_schema(&mut self, name: &str, linked_schema: Option<super::GesRef>) -> bool {
        if self.linked_schema(name) == linked_schema.as_ref() {
            return false;
        }
        if let Some(linked_schema) = linked_schema {
            self.edit()
                .linked_schemas
                .insert(name.to_owned(), linked_schema);
        } else if let Some(m) = self.0.as_mut() {
            m.linked_schemas.remove(name);
            self.prune();
        }
        true
    }
    fn edit(&mut self) -> &mut StoredMetadata {
        self.0.get_or_insert_with(Default::default)
    }
    fn prune(&mut self) {
        if self.0.as_deref().is_some_and(|m| {
            m.graph_slots.is_empty()
                && m.disabled.is_empty()
                && m.profiles.is_empty()
                && m.linked_schemas.is_empty()
                && !m.surface_binding
                && m.next_id == 0
                && m.unknown.is_empty()
        }) {
            self.0 = None;
        }
    }
    fn is_enabled(&self, id: u64) -> bool {
        !self.0.as_ref().is_some_and(|m| m.disabled.contains(&id))
    }
    fn explicit_surface(&self) -> bool {
        self.0.as_ref().is_some_and(|m| m.surface_binding)
    }
    fn set_enabled(&mut self, id: u64, enabled: bool) {
        if enabled {
            if let Some(m) = self.0.as_mut() {
                m.disabled.remove(&id);
            }
            self.prune();
        } else {
            self.edit().disabled.insert(id);
        }
    }
    /// Reconcile old direct graph edits by asset identity and occurrence, not by
    /// indexing an unrelated asset after a missing, moved or deleted assignment.
    pub fn graph_slots(&self, uids: &[u64]) -> Vec<ComponentGraphSlot> {
        if uids.is_empty() {
            return Vec::new();
        }
        let stored = self
            .0
            .as_deref()
            .map_or(&[][..], |m| m.graph_slots.as_slice());
        if stored.len() == uids.len() && stored.iter().zip(uids).all(|(s, u)| s.uid == *u) {
            let mut ids = BTreeSet::new();
            if stored
                .iter()
                .all(|s| matches!(s.id >> 60, 1 | 2) && ids.insert(s.id))
            {
                return stored.to_vec();
            }
        }
        let mut by_uid: BTreeMap<u64, std::collections::VecDeque<u64>> = BTreeMap::new();
        let mut used = BTreeSet::new();
        for s in stored {
            if matches!(s.id >> 60, 1 | 2) && used.insert(s.id) {
                by_uid.entry(s.uid).or_default().push_back(s.id);
            }
        }
        let mut occurrences = BTreeMap::<u64, u64>::new();
        uids.iter()
            .map(|&uid| {
                let nth = occurrences.entry(uid).or_default();
                let ordinal = *nth;
                *nth += 1;
                let id = by_uid
                    .get_mut(&uid)
                    .and_then(|q| q.pop_front())
                    .unwrap_or_else(|| {
                        let x = uid.wrapping_mul(0x9e3779b97f4a7c15)
                            ^ ordinal.wrapping_mul(0x517cc1b727220a95);
                        let mut id = LEGACY_GRAPH | ((x ^ (x >> 32)) & DOMAIN_MASK);
                        while !used.insert(id) {
                            id = LEGACY_GRAPH | ((id + 1) & DOMAIN_MASK)
                        }
                        id
                    });
                ComponentGraphSlot { uid, id }
            })
            .collect()
    }
    fn append_slot(&mut self, uids: &[u64], uid: u64) -> u64 {
        let slots = self.graph_slots(uids);
        let m = self.edit();
        m.graph_slots = slots;
        loop {
            // The same old owner can be edited independently in source and variant.
            // A per-owner counter would allocate identical identities on both branches.
            let id = NEW_GRAPH | (crate::scene::new_scene_id() & DOMAIN_MASK);
            if !m.graph_slots.iter().any(|slot| slot.id == id) {
                m.graph_slots.push(ComponentGraphSlot { uid, id });
                return id;
            }
        }
    }
}

impl WorldObject {
    pub(crate) fn rebind_component_graph(&mut self, previous: u64, next: u64) {
        if !self.behavior_graph.contains(&previous) {
            return;
        }
        let mut slots = self.component_metadata.graph_slots(&self.behavior_graph);
        for slot in &mut slots {
            if slot.uid == previous {
                slot.uid = next;
            }
        }
        for uid in &mut self.behavior_graph {
            if *uid == previous {
                *uid = next;
            }
        }
        self.component_metadata.edit().graph_slots = slots;
    }
    pub fn component_rows(&self) -> Vec<ComponentRow> {
        use ComponentKind::*;
        let mut rows = Vec::new();
        let mut push = |kind, local_id, enabled, graph_uid| {
            rows.push(ComponentRow {
                key: ComponentKey {
                    owner_id: self.id,
                    local_id,
                },
                kind,
                enabled,
                graph_uid,
            })
        };
        if let Some(c) = &self.interactable {
            push(Interactable, 1, c.enabled, None);
        }
        for s in self.component_metadata.graph_slots(&self.behavior_graph) {
            push(
                BehaviorGraph,
                s.id,
                self.component_metadata.is_enabled(s.id),
                Some(s.uid),
            );
        }
        if self.component_metadata.explicit_surface() || !self.sound_surfaces.is_empty() {
            push(
                SurfaceBinding,
                2,
                self.component_metadata.is_enabled(2),
                None,
            );
        }
        if self.footsteps.is_some() {
            push(
                FootstepEmitter,
                3,
                self.component_metadata.is_enabled(3),
                None,
            );
        }
        for name in self.gameplay.keys() {
            let id = schema_id(name);
            push(
                GameplaySchema(name.clone()),
                id,
                self.component_metadata.is_enabled(id),
                None,
            );
        }
        rows
    }
    /// Enable gate for an existing payload. Callers test attachment independently.
    pub fn component_kind_enabled(&self, kind: &ComponentKind) -> bool {
        if matches!(kind, ComponentKind::Interactable) {
            return self.interactable.as_ref().is_some_and(|c| c.enabled);
        }
        singular_id(kind).is_some_and(|id| self.component_metadata.is_enabled(id))
    }
    pub fn active_gameplay(&self, name: &str) -> Option<&GameplayFields> {
        if self
            .component_metadata
            .0
            .as_ref()
            .is_some_and(|m| !m.disabled.is_empty() && m.disabled.contains(&schema_id(name)))
        {
            return None;
        }
        self.gameplay.get(name)
    }
    pub fn active_gameplay_mut(&mut self, name: &str) -> Option<&mut GameplayFields> {
        if self
            .component_metadata
            .0
            .as_ref()
            .is_some_and(|m| !m.disabled.is_empty() && m.disabled.contains(&schema_id(name)))
        {
            return None;
        }
        self.gameplay.get_mut(name)
    }
    pub fn active_graph_slots(&self) -> Vec<ComponentGraphSlot> {
        let mut slots = self.component_metadata.graph_slots(&self.behavior_graph);
        slots.retain(|s| self.component_metadata.is_enabled(s.id));
        slots
    }
    pub fn add_component(
        &mut self,
        kind: ComponentKind,
        graph_uid: Option<u64>,
        schemas: &GameplaySchemaRegistry,
    ) -> Result<ComponentKey, String> {
        use ComponentKind::*;
        let local_id = match &kind {
            AudioSource => return Err("Источник звука создаётся дочерним AudioEmitter".into()),
            BehaviorGraph => {
                let uid = graph_uid.filter(|&u| u != 0).ok_or("Выберите .geb")?;
                let id = self
                    .component_metadata
                    .append_slot(&self.behavior_graph, uid);
                self.behavior_graph.push(uid);
                id
            }
            _ => {
                let id = singular_id(&kind).ok_or("Неизвестный тип компонента")?;
                if self.component_rows().iter().any(|r| r.key.local_id == id) {
                    return Err("Компонент уже добавлен".into());
                }
                match &kind {
                    Interactable => self.interactable = Some(Default::default()),
                    FootstepEmitter => self.footsteps = Some(Default::default()),
                    SurfaceBinding => self.component_metadata.edit().surface_binding = true,
                    GameplaySchema(name) => {
                        let fields = schemas.instantiate(name).ok_or("Схема .gcs не найдена")?;
                        if schemas.is_linked(name) {
                            let link = schemas.schema_ref(name);
                            schemas.validate_attachment(name, link)?;
                            self.component_metadata
                                .set_linked_schema(name, link.cloned());
                        }
                        self.gameplay.insert(name.clone(), fields);
                    }
                    _ => unreachable!(),
                }
                id
            }
        };
        Ok(ComponentKey {
            owner_id: self.id,
            local_id,
        })
    }
    pub fn set_component_enabled(&mut self, key: ComponentKey, enabled: bool) -> bool {
        if key.owner_id != self.id {
            return false;
        }
        let Some(row) = self.component_rows().into_iter().find(|r| r.key == key) else {
            return false;
        };
        if row.enabled == enabled {
            return false;
        }
        if row.kind == ComponentKind::Interactable {
            self.interactable.as_mut().unwrap().enabled = enabled;
        } else {
            self.component_metadata.set_enabled(key.local_id, enabled);
        }
        true
    }
    pub fn remove_component(&mut self, key: ComponentKey) -> bool {
        if key.owner_id != self.id {
            return false;
        }
        let Some(row) = self.component_rows().into_iter().find(|r| r.key == key) else {
            return false;
        };
        match row.kind {
            ComponentKind::Interactable => self.interactable = None,
            ComponentKind::FootstepEmitter => self.footsteps = None,
            ComponentKind::SurfaceBinding => {
                self.sound_surfaces = Default::default();
                if let Some(m) = self.component_metadata.0.as_mut() {
                    m.surface_binding = false;
                }
            }
            ComponentKind::GameplaySchema(s) => {
                self.gameplay.remove(&s);
                self.component_metadata.set_profile(&s, None);
                self.component_metadata.set_linked_schema(&s, None);
            }
            ComponentKind::BehaviorGraph => {
                let mut slots = self.component_metadata.graph_slots(&self.behavior_graph);
                let Some(i) = slots.iter().position(|s| s.id == key.local_id) else {
                    return false;
                };
                slots.remove(i);
                self.behavior_graph.remove(i);
                self.component_metadata.edit().graph_slots = slots;
            }
            ComponentKind::AudioSource => return false,
        }
        self.component_metadata.set_enabled(key.local_id, true);
        true
    }
}

pub(crate) mod prefab_fields;
#[cfg(test)]
mod tests;
