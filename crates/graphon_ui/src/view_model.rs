//! Typed, render-neutral UI state. Owners are scene entity ids (0 = global).
//! No widget or Behavior state is stored in this module.
use crate::observable::{
    UiCollectionChange, UiCollectionCommand, UiCollectionDelta, UiCollectionMessage,
    UiCollectionQueue, UiObservableCollection,
};
use crate::UiValue;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};

const JOURNAL_LIMIT: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiVmType {
    Bool,
    Int,
    Float,
    String,
    Color,
    Vec2,
    Vec3,
    Enum,
    EntityRef,
    Object,
    List,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UiVmValue {
    Bool(bool),
    Int(i64),
    Float(f32),
    String(String),
    Color([f32; 4]),
    Vec3([f32; 3]),
    Vec2([f32; 2]),
    List(Vec<UiVmValue>),
    Object(BTreeMap<String, UiVmValue>),
}

impl UiVmValue {
    pub fn ty(&self) -> UiVmType {
        match self {
            Self::Bool(_) => UiVmType::Bool,
            Self::Int(_) => UiVmType::Int,
            Self::Float(_) => UiVmType::Float,
            Self::String(_) => UiVmType::String,
            Self::Color(_) => UiVmType::Color,
            Self::Vec2(_) => UiVmType::Vec2,
            Self::Vec3(_) => UiVmType::Vec3,
            Self::List(_) => UiVmType::List,
            Self::Object(_) => UiVmType::Object,
        }
    }

    pub fn matches_type(&self, ty: UiVmType) -> bool {
        matches!(
            (ty, self),
            (UiVmType::Bool, Self::Bool(_))
                | (UiVmType::Int, Self::Int(_))
                | (UiVmType::Float, Self::Float(_))
                | (UiVmType::String | UiVmType::Enum, Self::String(_))
                | (UiVmType::EntityRef, Self::Int(0..))
                | (UiVmType::Color, Self::Color(_))
                | (UiVmType::Vec2, Self::Vec2(_))
                | (UiVmType::Vec3, Self::Vec3(_))
                | (UiVmType::List, Self::List(_))
                | (UiVmType::Object, Self::Object(_))
        )
    }

    /// Values must be finite even when they arrive from a Behavior graph or YAML.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Float(value) => value.is_finite(),
            Self::Color(values) => values.iter().all(|value| value.is_finite()),
            Self::Vec2(values) => values.iter().all(|value| value.is_finite()),
            Self::Vec3(values) => values.iter().all(|value| value.is_finite()),
            Self::List(values) => values.iter().all(Self::is_valid),
            Self::Object(values) => values.values().all(Self::is_valid),
            _ => true,
        }
    }

    pub fn default_for(ty: UiVmType) -> Self {
        match ty {
            UiVmType::Bool => Self::Bool(false),
            UiVmType::Int | UiVmType::EntityRef => Self::Int(0),
            UiVmType::Float => Self::Float(0.0),
            UiVmType::String | UiVmType::Enum => Self::String(String::new()),
            UiVmType::Color => Self::Color([0.0; 4]),
            UiVmType::Vec2 => Self::Vec2([0.0; 2]),
            UiVmType::Vec3 => Self::Vec3([0.0; 3]),
            UiVmType::List => Self::List(Vec::new()),
            UiVmType::Object => Self::Object(BTreeMap::new()),
        }
    }

    /// Convert to a legacy widget property without changing its representation.
    pub fn to_ui(&self, target: &UiValue) -> Result<UiValue, String> {
        match (self, target) {
            (Self::Bool(v), UiValue::Bool(_)) => Ok(UiValue::Bool(*v)),
            (Self::Float(v), UiValue::F32(_)) => Ok(UiValue::F32(*v)),
            (Self::Int(v), UiValue::F32(_)) if (-16_777_216..=16_777_216).contains(v) => {
                Ok(UiValue::F32(*v as f32))
            }
            (Self::String(v), UiValue::Str(_)) => Ok(UiValue::Str(v.clone())),
            (Self::Float(v), UiValue::Str(_)) if v.is_finite() => Ok(UiValue::Str(v.to_string())),
            (Self::Int(v), UiValue::Str(_)) => Ok(UiValue::Str(v.to_string())),
            (Self::Bool(v), UiValue::Str(_)) => Ok(UiValue::Str(v.to_string())),
            (Self::Color(v), UiValue::Color(_)) => Ok(UiValue::Color(*v)),
            (Self::Vec3(v), UiValue::Color(_)) => Ok(UiValue::Color([v[0], v[1], v[2], 1.0])),
            _ => Err(format!(
                "ViewModel {:?} incompatible with UI {:?}",
                self.ty(),
                target
            )),
        }
    }

    /// Convert widget input to the declared source type, not to an arbitrary string.
    pub fn from_ui(value: UiValue, source_type: UiVmType) -> Result<Self, String> {
        let v = match (value, source_type) {
            (UiValue::Bool(v), UiVmType::Bool) => Self::Bool(v),
            (UiValue::F32(v), UiVmType::Float) if v.is_finite() => Self::Float(v),
            (UiValue::F32(v), UiVmType::Int)
                if v.is_finite()
                    && v.fract() == 0.0
                    && v >= i64::MIN as f32
                    && v < i64::MAX as f32 =>
            {
                Self::Int(v as i64)
            }
            (UiValue::Str(v), UiVmType::String | UiVmType::Enum) => Self::String(v),
            (UiValue::Str(v), UiVmType::Float) => {
                let parsed = v
                    .parse::<f32>()
                    .map_err(|_| format!("invalid float '{v}'"))?;
                if !parsed.is_finite() {
                    return Err("non-finite float".into());
                }
                Self::Float(parsed)
            }
            (UiValue::Str(v), UiVmType::Int) => Self::Int(
                v.parse::<i64>()
                    .map_err(|_| format!("invalid integer '{v}'"))?,
            ),
            (UiValue::Str(v), UiVmType::Bool) => Self::Bool(
                v.parse::<bool>()
                    .map_err(|_| format!("invalid boolean '{v}'"))?,
            ),
            (UiValue::Color(v), UiVmType::Color) => Self::Color(v),
            (UiValue::Color(v), UiVmType::Vec3) => Self::Vec3([v[0], v[1], v[2]]),
            (other, ty) => {
                return Err(format!("UI {:?} incompatible with ViewModel {ty:?}", other))
            }
        };
        Ok(v)
    }
}

/// Typed save representation; unlike the authoring YAML, lists and vectors
/// are explicitly tagged so a list of three numbers never becomes Vec3.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum UiVmSavedValue {
    Bool(bool),
    Int(i64),
    Float(f32),
    String(String),
    Color([f32; 4]),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    List(Vec<UiVmSavedValue>),
    Object(BTreeMap<String, UiVmSavedValue>),
}

impl From<&UiVmValue> for UiVmSavedValue {
    fn from(value: &UiVmValue) -> Self {
        match value {
            UiVmValue::Bool(value) => Self::Bool(*value),
            UiVmValue::Int(value) => Self::Int(*value),
            UiVmValue::Float(value) => Self::Float(*value),
            UiVmValue::String(value) => Self::String(value.clone()),
            UiVmValue::Color(value) => Self::Color(*value),
            UiVmValue::Vec2(value) => Self::Vec2(*value),
            UiVmValue::Vec3(value) => Self::Vec3(*value),
            UiVmValue::List(items) => Self::List(items.iter().map(Self::from).collect()),
            UiVmValue::Object(fields) => Self::Object(
                fields
                    .iter()
                    .map(|(name, value)| (name.clone(), Self::from(value)))
                    .collect(),
            ),
        }
    }
}

impl From<UiVmSavedValue> for UiVmValue {
    fn from(value: UiVmSavedValue) -> Self {
        match value {
            UiVmSavedValue::Bool(value) => Self::Bool(value),
            UiVmSavedValue::Int(value) => Self::Int(value),
            UiVmSavedValue::Float(value) => Self::Float(value),
            UiVmSavedValue::String(value) => Self::String(value),
            UiVmSavedValue::Color(value) => Self::Color(value),
            UiVmSavedValue::Vec2(value) => Self::Vec2(value),
            UiVmSavedValue::Vec3(value) => Self::Vec3(value),
            UiVmSavedValue::List(items) => Self::List(items.into_iter().map(Self::from).collect()),
            UiVmSavedValue::Object(fields) => Self::Object(
                fields
                    .into_iter()
                    .map(|(name, value)| (name, Self::from(value)))
                    .collect(),
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiVmPropertySnapshot {
    pub value: UiVmSavedValue,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub item_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_id: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiVmOwnerSnapshot {
    pub owner: u64,
    #[serde(default)]
    pub dynamic: bool,
    pub properties: BTreeMap<String, UiVmPropertySnapshot>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiVmProperty {
    #[serde(rename = "type")]
    pub ty: UiVmType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<UiVmValue>,
}

fn schema_version() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiViewModelSchema {
    #[serde(default = "schema_version")]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub properties: BTreeMap<String, UiVmProperty>,
}

impl UiViewModelSchema {
    pub fn empty(name: impl Into<String>) -> Self {
        Self {
            version: 1,
            name: name.into(),
            properties: BTreeMap::new(),
        }
    }

    pub fn from_yaml(yaml: &str) -> Result<Self, String> {
        let schema: Self = serde_yaml_ng::from_str(yaml).map_err(|e| e.to_string())?;
        schema.validate()?;
        Ok(schema)
    }

    pub fn to_yaml(&self) -> Result<String, String> {
        self.validate()?;
        serde_yaml_ng::to_string(self).map_err(|e| e.to_string())
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.name.trim().is_empty() {
            return Err("ViewModel: unsupported version or empty name".into());
        }
        for (name, property) in &self.properties {
            if name.trim().is_empty() || name.contains('.') {
                return Err(format!("ViewModel: invalid property name '{name}'"));
            }
            if let Some(default) = &property.default {
                if !default.matches_type(property.ty) || !default.is_valid() {
                    return Err(format!(
                        "ViewModel '{name}': expected {:?}, got {:?}",
                        property.ty,
                        default.ty()
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UiVmPropertyId(pub usize);

#[derive(Clone, Debug, PartialEq)]
pub struct UiVmChange {
    pub property: UiVmPropertyId,
    pub version: u64,
}

#[derive(Clone, Debug)]
struct Slot {
    name: String,
    ty: UiVmType,
    value: UiVmValue,
    version: u64,
}

/// A finite change journal plus per-property revisions. Subscribers retain only ids.
#[derive(Clone)]
pub struct UiViewModelInstance {
    schema: UiViewModelSchema,
    slots: Vec<Slot>,
    names: HashMap<String, UiVmPropertyId>,
    version: u64,
    journal: VecDeque<UiVmChange>,
    collections: HashMap<UiVmPropertyId, UiObservableCollection>,
    dynamic: bool,
}

impl UiViewModelInstance {
    pub fn new(schema: UiViewModelSchema) -> Result<Self, String> {
        schema.validate()?;
        let mut instance = Self {
            schema,
            slots: Vec::new(),
            names: HashMap::new(),
            version: 0,
            journal: VecDeque::new(),
            collections: HashMap::new(),
            dynamic: false,
        };
        for (name, prop) in &instance.schema.properties {
            let id = UiVmPropertyId(instance.slots.len());
            let default = prop
                .default
                .clone()
                .unwrap_or_else(|| UiVmValue::default_for(prop.ty));
            if let UiVmValue::List(items) = &default {
                instance
                    .collections
                    .insert(id, UiObservableCollection::from_values(items.clone())?);
            }
            instance.names.insert(name.clone(), id);
            instance.slots.push(Slot {
                name: name.clone(),
                ty: prop.ty,
                value: default,
                version: 0,
            });
        }
        Ok(instance)
    }

    fn dynamic(owner: u64) -> Self {
        let mut instance = Self::new(UiViewModelSchema::empty(format!("legacy_canvas_{owner}")))
            .expect("generated ViewModel schema");
        instance.dynamic = true;
        instance
    }

    fn snapshot(&self, owner: u64) -> UiVmOwnerSnapshot {
        let properties = self
            .slots
            .iter()
            .map(|slot| {
                let collection = self
                    .names
                    .get(&slot.name)
                    .and_then(|id| self.collections.get(id));
                let property = UiVmPropertySnapshot {
                    value: UiVmSavedValue::from(&slot.value),
                    item_ids: collection
                        .map(|items| items.items().iter().map(|item| item.id.0).collect())
                        .unwrap_or_default(),
                    key_field: collection.and_then(|items| items.key_field().map(str::to_owned)),
                    next_id: collection.map(UiObservableCollection::next_id_hint),
                };
                (slot.name.clone(), property)
            })
            .collect();
        UiVmOwnerSnapshot {
            owner,
            dynamic: self.dynamic,
            properties,
        }
    }

    fn restore_snapshot(&mut self, saved: &UiVmOwnerSnapshot) -> Result<(), String> {
        for (name, property) in &saved.properties {
            let value = UiVmValue::from(property.value.clone());
            if self.id(name).is_none() {
                if !self.dynamic {
                    return Err(format!(
                        "ViewModel #{}: unknown property '{name}'",
                        saved.owner
                    ));
                }
                self.ensure_and_set(name, UiVmValue::default_for(value.ty()))?;
            }
            let id = self.id(name).expect("property exists after registration");
            if !value.matches_type(self.slots[id.0].ty) || !value.is_valid() {
                return Err(format!(
                    "ViewModel #{}: incompatible value for '{name}'",
                    saved.owner
                ));
            }
            if let UiVmValue::List(values) = &value {
                if values.len() != property.item_ids.len() {
                    return Err(format!(
                        "ViewModel #{}: invalid item ids for '{name}'",
                        saved.owner
                    ));
                }
                let items = property
                    .item_ids
                    .iter()
                    .zip(values)
                    .map(|(id, value)| crate::UiCollectionItem {
                        id: crate::UiItemId(*id),
                        value: value.clone(),
                    })
                    .collect();
                let mut collection = UiObservableCollection::new(items)?;
                if let Some(field) = property.key_field.as_deref() {
                    if field.is_empty() {
                        return Err("ViewModel: empty saved collection key field".into());
                    }
                    collection.set_key_field(field)?;
                    if collection
                        .items()
                        .iter()
                        .map(|item| item.id.0)
                        .ne(property.item_ids.iter().copied())
                    {
                        return Err(format!(
                            "ViewModel #{}: key mismatch for '{name}'",
                            saved.owner
                        ));
                    }
                }
                if let Some(next_id) = property.next_id {
                    collection.restore_next_id(next_id)?;
                }
                self.collections.insert(id, collection);
            } else if !property.item_ids.is_empty()
                || property.key_field.is_some()
                || property.next_id.is_some()
            {
                return Err(format!(
                    "ViewModel #{}: collection metadata on '{name}'",
                    saved.owner
                ));
            }
            self.slots[id.0].value = value;
            self.mark_changed(id);
        }
        Ok(())
    }

    pub fn schema(&self) -> &UiViewModelSchema {
        &self.schema
    }

    pub fn id(&self, name: &str) -> Option<UiVmPropertyId> {
        self.names.get(name).copied()
    }

    pub fn get(&self, name: &str) -> Option<&UiVmValue> {
        self.id(name)
            .and_then(|id| self.slots.get(id.0))
            .map(|s| &s.value)
    }

    pub fn property_version(&self, name: &str) -> Option<u64> {
        self.id(name)
            .and_then(|id| self.slots.get(id.0))
            .map(|s| s.version)
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn set(&mut self, name: &str, value: UiVmValue) -> Result<bool, String> {
        let Some(id) = self.id(name) else {
            return Err(format!(
                "ViewModel '{}': unknown property '{name}'",
                self.schema.name
            ));
        };
        let slot = &mut self.slots[id.0];
        if !value.matches_type(slot.ty) || !value.is_valid() {
            return Err(format!(
                "ViewModel '{name}': expected {:?}, got {:?}",
                slot.ty,
                value.ty()
            ));
        }
        if slot.value == value {
            return Ok(false);
        }
        if let UiVmValue::List(items) = &value {
            let collection = self
                .collections
                .get_mut(&id)
                .ok_or("list property has no observable collection")?;
            collection.reset_values(items.clone())?;
        }
        self.version = self.version.wrapping_add(1).max(1);
        slot.value = value;
        slot.version = self.version;
        self.journal.push_back(UiVmChange {
            property: id,
            version: self.version,
        });
        if self.journal.len() > JOURNAL_LIMIT {
            self.journal.pop_front();
        }
        Ok(true)
    }

    pub fn ensure_and_set(&mut self, name: &str, value: UiVmValue) -> Result<bool, String> {
        if self.id(name).is_some() {
            return self.set(name, value);
        }
        if !self.dynamic || name.trim().is_empty() || name.contains('.') || !value.is_valid() {
            return Err(format!(
                "ViewModel '{}': undeclared property '{name}'",
                self.schema.name
            ));
        }
        let id = UiVmPropertyId(self.slots.len());
        let ty = value.ty();
        self.schema
            .properties
            .insert(name.to_string(), UiVmProperty { ty, default: None });
        self.names.insert(name.to_string(), id);
        self.slots.push(Slot {
            name: name.to_string(),
            ty,
            value: UiVmValue::default_for(ty),
            version: 0,
        });
        if ty == UiVmType::List {
            self.collections
                .insert(id, UiObservableCollection::new(Vec::new())?);
        }
        self.set(name, value)
    }

    pub fn collection(&self, name: &str) -> Option<&UiObservableCollection> {
        self.collections.get(&self.id(name)?)
    }

    pub fn set_collection_key_field(&mut self, name: &str, field: &str) -> Result<(), String> {
        let id = self.id(name).ok_or("unknown collection property")?;
        let collection = self
            .collections
            .get_mut(&id)
            .ok_or("property is not a collection")?;
        if collection.set_key_field(field)? {
            self.mark_changed(id);
        }
        Ok(())
    }

    pub fn mutate_collection(
        &mut self,
        name: &str,
        command: UiCollectionCommand,
    ) -> Result<Option<UiCollectionDelta>, String> {
        let id = self.id(name).ok_or("unknown collection property")?;
        let collection = self
            .collections
            .get_mut(&id)
            .ok_or("property is not a collection")?;
        let delta = collection.apply(command)?;
        if let Some(delta) = &delta {
            let UiVmValue::List(values) = &mut self.slots[id.0].value else {
                return Err("collection property and list value diverged".into());
            };
            match delta.change.clone() {
                UiCollectionChange::Insert { index, id: item_id } => {
                    values.insert(index, collection.get(item_id).unwrap().value.clone());
                }
                UiCollectionChange::Remove { index, .. } => {
                    values.remove(index);
                }
                UiCollectionChange::Move { from, to, .. } => {
                    let value = values.remove(from);
                    values.insert(to, value);
                }
                UiCollectionChange::Update { index, id: item_id } => {
                    values[index] = collection.get(item_id).unwrap().value.clone();
                }
                UiCollectionChange::Reset => {
                    *values = collection
                        .items()
                        .iter()
                        .map(|item| item.value.clone())
                        .collect();
                }
            }
            self.mark_changed(id);
        }
        Ok(delta)
    }

    /// The transaction is atomic: failed validation does not modify the source
    /// list, versions, or observable item identities.
    pub fn mutate_collection_transaction(
        &mut self,
        name: &str,
        commands: &[UiCollectionCommand],
    ) -> Result<Vec<UiCollectionDelta>, String> {
        let id = self.id(name).ok_or("unknown collection property")?;
        let collection = self
            .collections
            .get_mut(&id)
            .ok_or("property is not a collection")?;
        let deltas = collection.transaction(commands)?;
        if !deltas.is_empty() {
            self.slots[id.0].value = UiVmValue::List(
                collection
                    .items()
                    .iter()
                    .map(|item| item.value.clone())
                    .collect(),
            );
            self.mark_changed(id);
        }
        Ok(deltas)
    }

    fn mark_changed(&mut self, id: UiVmPropertyId) {
        self.version = self.version.wrapping_add(1).max(1);
        self.slots[id.0].version = self.version;
        self.journal.push_back(UiVmChange {
            property: id,
            version: self.version,
        });
        if self.journal.len() > JOURNAL_LIMIT {
            self.journal.pop_front();
        }
    }

    /// None means the requested history has fallen outside the bounded journal.
    pub fn changes_since(&self, version: u64) -> Option<Vec<UiVmChange>> {
        if version > self.version
            || self
                .journal
                .front()
                .is_some_and(|change| version < change.version.saturating_sub(1))
        {
            return None;
        }
        Some(
            self.journal
                .iter()
                .filter(|c| c.version > version)
                .cloned()
                .collect(),
        )
    }

    pub fn property_name(&self, id: UiVmPropertyId) -> Option<&str> {
        self.slots.get(id.0).map(|s| s.name.as_str())
    }
}

#[derive(Default)]
pub struct UiViewModelRegistry {
    instances: HashMap<u64, UiViewModelInstance>,
    collection_queue: UiCollectionQueue,
    /// Monotonic per-owner epoch. Kept after clear() so a reused entity id
    /// cannot revive subscriptions created for the previous ViewModel.
    generations: HashMap<u64, u64>,
}

impl UiViewModelRegistry {
    fn bump_generation(&mut self, owner: u64) -> u64 {
        let generation = self
            .generations
            .get(&owner)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1)
            .max(1);
        self.generations.insert(owner, generation);
        generation
    }

    pub(crate) fn generation(&self, owner: u64) -> Option<u64> {
        if self.instances.contains_key(&owner) {
            self.generations.get(&owner).copied()
        } else {
            None
        }
    }

    pub fn register(&mut self, owner: u64, schema: UiViewModelSchema) -> Result<(), String> {
        let instance = UiViewModelInstance::new(schema)?;
        if self.instances.contains_key(&owner) {
            return Err(format!("ViewModel for entity {owner} already registered"));
        }
        self.instances.insert(owner, instance);
        self.bump_generation(owner);
        Ok(())
    }

    pub fn instance(&self, owner: u64) -> Option<&UiViewModelInstance> {
        self.instances.get(&owner)
    }

    /// Capture gameplay-facing ViewModel data separately from the rendered UI document.
    pub fn snapshots(&self) -> Vec<UiVmOwnerSnapshot> {
        let mut snapshots: Vec<_> = self
            .instances
            .iter()
            .map(|(&owner, instance)| instance.snapshot(owner))
            .collect();
        snapshots.sort_by_key(|snapshot| snapshot.owner);
        snapshots
    }

    /// Validate every owner in isolation before committing any restored state.
    /// A failed restoration cannot leave half-restored inventory collections.
    pub fn restore_snapshots(&mut self, snapshots: &[UiVmOwnerSnapshot]) -> Result<(), String> {
        let mut staged = HashMap::new();
        for saved in snapshots {
            if staged.contains_key(&saved.owner) {
                return Err(format!("duplicate saved ViewModel owner {}", saved.owner));
            }
            let mut instance = match self.instances.get(&saved.owner) {
                Some(instance) if instance.dynamic == saved.dynamic => instance.clone(),
                Some(_) => return Err(format!("ViewModel #{} changed schema kind", saved.owner)),
                None if saved.dynamic => UiViewModelInstance::dynamic(saved.owner),
                None => {
                    return Err(format!(
                        "ViewModel #{} has no registered schema",
                        saved.owner
                    ))
                }
            };
            instance.restore_snapshot(saved)?;
            staged.insert(saved.owner, instance);
        }
        for (owner, instance) in staged {
            if self.instances.insert(owner, instance).is_none() {
                self.bump_generation(owner);
            }
        }
        Ok(())
    }

    pub fn instance_mut(&mut self, owner: u64) -> Option<&mut UiViewModelInstance> {
        self.instances.get_mut(&owner)
    }

    pub fn set(&mut self, owner: u64, name: &str, value: UiVmValue) -> Result<bool, String> {
        self.instances
            .get_mut(&owner)
            .ok_or_else(|| format!("no ViewModel for entity {owner}"))?
            .set(name, value)
    }

    /// Compatibility bridge for legacy CanvasBinding sources without a .guivm schema.
    pub fn ingest(&mut self, owner: u64, name: &str, value: UiVmValue) -> Result<bool, String> {
        if !self.instances.contains_key(&owner) {
            self.instances
                .insert(owner, UiViewModelInstance::dynamic(owner));
            self.bump_generation(owner);
        }
        self.instances
            .get_mut(&owner)
            .expect("ViewModel inserted above")
            .ensure_and_set(name, value)
    }

    pub fn queue_collection(&mut self, message: UiCollectionMessage) {
        self.collection_queue.push(message);
    }

    /// Execute queued ECS/Behavior mutations at the UI synchronization boundary.
    /// Each message represents one atomic transaction.
    pub fn flush_collection_commands(&mut self) -> Vec<Result<usize, String>> {
        let commands: Vec<_> = self.collection_queue.drain().collect();
        commands
            .into_iter()
            .map(|message| {
                let model = self
                    .instances
                    .get_mut(&message.owner)
                    .ok_or_else(|| format!("no ViewModel for entity {}", message.owner))?;
                model
                    .mutate_collection_transaction(&message.property, &message.commands)
                    .map(|changes| changes.len())
            })
            .collect()
    }

    pub fn clear(&mut self, owner: u64) {
        self.instances.remove(&owner);
        self.collection_queue.clear_owner(owner);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiDataContext {
    pub owner: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct UiVmSubscription {
    pub owner: u64,
    pub property: UiVmPropertyId,
    generation: u64,
    version: u64,
}

impl UiVmSubscription {
    pub fn new(owner: u64, name: &str, models: &UiViewModelRegistry) -> Option<Self> {
        let instance = models.instance(owner)?;
        let property = instance.id(name)?;
        Some(Self {
            owner,
            property,
            generation: models.generation(owner)?,
            version: instance.version(),
        })
    }

    /// No retained callbacks or references: dropping the handle unsubscribes.
    pub fn poll(&mut self, models: &UiViewModelRegistry) -> Option<UiVmValue> {
        if models.generation(self.owner)? != self.generation {
            return None;
        }
        let instance = models.instance(self.owner)?;
        let slot = instance.slots.get(self.property.0)?;
        if slot.version <= self.version {
            return None;
        }
        self.version = slot.version;
        Some(slot.value.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trip_preserves_collection_id_and_typed_nested_list() {
        use crate::{UiCollectionCommand, UiCollectionItem, UiItemId};

        let schema = UiViewModelSchema::from_yaml(
            "name: Inventory\nproperties:\n  items: {type: list, default: []}\n  selected: {type: entity_ref, default: 0}\n",
        )
        .unwrap();
        let mut source = UiViewModelRegistry::default();
        source.register(91, schema.clone()).unwrap();
        let inventory = source.instance_mut(91).unwrap();
        inventory
            .mutate_collection(
                "items",
                UiCollectionCommand::Insert {
                    index: 0,
                    item: UiCollectionItem {
                        id: UiItemId(500),
                        value: UiVmValue::List(vec![
                            UiVmValue::Int(1),
                            UiVmValue::Int(2),
                            UiVmValue::Int(3),
                        ]),
                    },
                },
            )
            .unwrap();
        inventory.set("selected", UiVmValue::Int(500)).unwrap();
        let yaml = serde_yaml_ng::to_string(&source.snapshots()).unwrap();
        let saved: Vec<UiVmOwnerSnapshot> = serde_yaml_ng::from_str(&yaml).unwrap();

        let mut restored = UiViewModelRegistry::default();
        restored.register(91, schema).unwrap();
        restored.restore_snapshots(&saved).unwrap();
        let inventory = restored.instance(91).unwrap();
        assert_eq!(inventory.get("selected"), Some(&UiVmValue::Int(500)));
        assert_eq!(
            inventory.get("items"),
            Some(&UiVmValue::List(vec![UiVmValue::List(vec![
                UiVmValue::Int(1),
                UiVmValue::Int(2),
                UiVmValue::Int(3),
            ])]))
        );
        assert_eq!(
            inventory.collection("items").unwrap().items()[0].id,
            UiItemId(500)
        );
        assert_eq!(inventory.collection("items").unwrap().next_id_hint(), 501);

        let mut malformed = saved.clone();
        malformed[0].properties.get_mut("items").unwrap().item_ids[0] = 0;
        assert!(restored.restore_snapshots(&malformed).is_err());
        assert_eq!(
            restored
                .instance(91)
                .unwrap()
                .collection("items")
                .unwrap()
                .items()[0]
                .id,
            UiItemId(500),
            "invalid snapshot must not modify existing models"
        );
    }

    #[test]
    fn view_model_key_field_preserves_selection_identity_on_sort() {
        let schema = UiViewModelSchema::from_yaml(
            "name: Inventory\nproperties:\n  items: {type: list, default: []}\n",
        )
        .unwrap();
        let mut model = UiViewModelInstance::new(schema).unwrap();
        model.set_collection_key_field("items", "id").unwrap();
        let item = |id: i64| {
            UiVmValue::Object(BTreeMap::from([
                ("id".to_string(), UiVmValue::Int(id)),
                ("label".to_string(), UiVmValue::String(format!("Item {id}"))),
            ]))
        };
        model
            .set("items", UiVmValue::List(vec![item(13), item(51)]))
            .unwrap();
        assert_eq!(model.collection("items").unwrap().items()[0].id.0, 13);
        model
            .set("items", UiVmValue::List(vec![item(51), item(13)]))
            .unwrap();
        assert_eq!(model.collection("items").unwrap().items()[0].id.0, 51);
        assert!(model
            .collection("items")
            .unwrap()
            .get(crate::UiItemId(13))
            .is_some());
    }

    #[test]
    fn list_mutations_update_one_item_and_preserve_ids() {
        use crate::{UiCollectionCommand as Command, UiCollectionItem, UiItemId};
        let schema = UiViewModelSchema::from_yaml(
            "name: Inventory\nproperties:\n  items: {type: list, default: []}\n",
        )
        .unwrap();
        let mut model = UiViewModelInstance::new(schema).unwrap();
        let item = |id, name: &str| UiCollectionItem {
            id: UiItemId(id),
            value: UiVmValue::String(name.into()),
        };
        model
            .mutate_collection(
                "items",
                Command::Insert {
                    index: 0,
                    item: item(100, "Sword"),
                },
            )
            .unwrap();
        model
            .mutate_collection(
                "items",
                Command::Insert {
                    index: 1,
                    item: item(101, "Potion"),
                },
            )
            .unwrap();
        let since = model.collection("items").unwrap().revision();
        model
            .mutate_collection(
                "items",
                Command::Update {
                    id: UiItemId(101),
                    value: UiVmValue::String("Mega Potion".into()),
                },
            )
            .unwrap();
        assert_eq!(
            model.get("items"),
            Some(&UiVmValue::List(vec![
                UiVmValue::String("Sword".into()),
                UiVmValue::String("Mega Potion".into()),
            ]))
        );
        let changes = model
            .collection("items")
            .unwrap()
            .changes_since(since)
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert!(matches!(
            &changes[0].change,
            crate::UiCollectionChange::Update {
                id: UiItemId(101),
                ..
            }
        ));
    }

    #[test]
    fn registry_drain_preserves_atomic_message_boundaries() {
        use crate::{
            UiCollectionCommand as Command, UiCollectionItem, UiCollectionMessage, UiItemId,
        };
        let mut models = UiViewModelRegistry::default();
        models
            .register(
                42,
                UiViewModelSchema::from_yaml(
                    "name: Player\nproperties:\n  items: {type: list, default: []}\n",
                )
                .unwrap(),
            )
            .unwrap();
        models.queue_collection(UiCollectionMessage {
            owner: 42,
            property: "items".into(),
            commands: vec![
                Command::Insert {
                    index: 0,
                    item: UiCollectionItem {
                        id: UiItemId(10),
                        value: UiVmValue::Int(1),
                    },
                },
                Command::Remove { id: UiItemId(999) },
            ],
        });
        assert!(models.flush_collection_commands()[0].is_err());
        assert_eq!(
            models
                .instance(42)
                .unwrap()
                .collection("items")
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn yaml_schema_round_trip_and_strict_types() {
        let schema = UiViewModelSchema::from_yaml(
            "version: 1\nname: PlayerHUD\nproperties:\n  hp: {type: float, default: 100.0}\n  title: {type: string, default: Player}\n  lives: {type: int, default: 3}\n"
        ).unwrap();
        let back = UiViewModelSchema::from_yaml(&schema.to_yaml().unwrap()).unwrap();
        assert_eq!(schema, back);
        let mut model = UiViewModelInstance::new(schema).unwrap();
        assert_eq!(model.get("hp"), Some(&UiVmValue::Float(100.0)));
        assert!(model.set("hp", UiVmValue::String("bad".into())).is_err());
        assert_eq!(model.version(), 0);
        assert!(model.set("hp", UiVmValue::Float(90.0)).unwrap());
        assert!(!model.set("hp", UiVmValue::Float(90.0)).unwrap());
        assert_eq!(model.changes_since(0).unwrap().len(), 1);
    }

    #[test]
    fn subscriptions_are_non_owning_and_versioned() {
        let mut registry = UiViewModelRegistry::default();
        registry.ingest(42, "hp", UiVmValue::Float(100.0)).unwrap();
        let mut subscription = UiVmSubscription::new(42, "hp", &registry).unwrap();
        assert_eq!(subscription.poll(&registry), None);
        registry.ingest(42, "hp", UiVmValue::Float(95.0)).unwrap();
        assert_eq!(subscription.poll(&registry), Some(UiVmValue::Float(95.0)));
        assert_eq!(subscription.poll(&registry), None);
        registry.clear(42);
        assert_eq!(subscription.poll(&registry), None);

        // Reusing the same entity id must create a different subscription
        // epoch. Even after the new model advances past the old version,
        // the stale handle must never observe the replacement instance.
        registry.ingest(42, "hp", UiVmValue::Float(10.0)).unwrap();
        registry.ingest(42, "hp", UiVmValue::Float(9.0)).unwrap();
        assert_eq!(subscription.poll(&registry), None);
        let mut replacement = UiVmSubscription::new(42, "hp", &registry).unwrap();
        registry.ingest(42, "hp", UiVmValue::Float(8.0)).unwrap();
        assert_eq!(replacement.poll(&registry), Some(UiVmValue::Float(8.0)));
    }

    #[test]
    fn destroying_owner_discards_deferred_collection_batches() {
        use crate::{UiCollectionCommand, UiCollectionItem, UiCollectionMessage, UiItemId};

        let schema = || {
            UiViewModelSchema::from_yaml(
                "name: Inventory\nproperties:\n  items: {type: list, default: []}\n",
            )
            .unwrap()
        };
        let mut registry = UiViewModelRegistry::default();
        registry.register(77, schema()).unwrap();
        registry.queue_collection(UiCollectionMessage {
            owner: 77,
            property: "items".into(),
            commands: vec![UiCollectionCommand::Insert {
                index: 0,
                item: UiCollectionItem {
                    id: UiItemId(1),
                    value: UiVmValue::String("stale".into()),
                },
            }],
        });

        registry.clear(77);
        registry.register(77, schema()).unwrap();
        assert!(registry.flush_collection_commands().is_empty());
        assert_eq!(
            registry
                .instance(77)
                .unwrap()
                .collection("items")
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn bounded_view_model_journal_requires_resync_after_eviction() {
        let schema = UiViewModelSchema::from_yaml(
            "name: Actor\nproperties:\n  hp: {type: int, default: 0}\n",
        )
        .unwrap();
        let mut model = UiViewModelInstance::new(schema).unwrap();
        for value in 1..=JOURNAL_LIMIT + 2 {
            model.set("hp", UiVmValue::Int(value as i64)).unwrap();
        }
        assert!(model.changes_since(0).is_none());
        assert!(model.changes_since(model.version() + 1).is_none());
        assert_eq!(model.changes_since(model.version() - 2).unwrap().len(), 2);
    }

    #[test]
    fn schema_validation_rejects_bad_versions_types_and_non_finite_defaults() {
        assert!(
            UiViewModelSchema::from_yaml("version: 2\nname: Unsupported\nproperties: {}\n")
                .is_err()
        );
        assert!(UiViewModelSchema::from_yaml(
            "name: Invalid\nproperties:\n  hp: {type: int, default: nope}\n"
        )
        .is_err());

        let mut schema = UiViewModelSchema::empty("InvalidFloat");
        schema.properties.insert(
            "speed".into(),
            UiVmProperty {
                ty: UiVmType::Float,
                default: Some(UiVmValue::Float(f32::NAN)),
            },
        );
        assert!(schema.validate().is_err());
    }

    #[test]
    fn invalid_non_finite_model_data_is_rejected() {
        let mut registry = UiViewModelRegistry::default();
        assert!(registry
            .ingest(1, "speed", UiVmValue::Float(f32::NAN))
            .is_err());
        assert_eq!(registry.instance(1).unwrap().get("speed"), None);
        let schema =
            UiViewModelSchema::from_yaml("name: Character\nproperties:\n  speed: {type: float}\n")
                .unwrap();
        let mut model = UiViewModelInstance::new(schema).unwrap();
        assert!(model.set("speed", UiVmValue::Float(f32::INFINITY)).is_err());
    }

    #[test]
    fn legacy_ingest_wont_add_unknown_fields_to_declared_schema() {
        let mut registry = UiViewModelRegistry::default();
        registry
            .register(
                10,
                UiViewModelSchema::from_yaml("name: Actor\nproperties:\n  hp: {type: float}\n")
                    .unwrap(),
            )
            .unwrap();
        assert!(registry
            .ingest(10, "unknown", UiVmValue::Bool(true))
            .is_err());
        assert!(registry.ingest(10, "hp", UiVmValue::Float(9.0)).unwrap());
    }

    #[test]
    fn ui_conversion_is_checked_in_both_directions() {
        assert_eq!(
            UiVmValue::Float(2.5).to_ui(&UiValue::F32(0.0)).unwrap(),
            UiValue::F32(2.5)
        );
        assert_eq!(
            UiVmValue::from_ui(UiValue::Color([0.1, 0.2, 0.3, 1.0]), UiVmType::Vec3).unwrap(),
            UiVmValue::Vec3([0.1, 0.2, 0.3])
        );
        assert!(UiVmValue::from_ui(UiValue::Str("invalid".into()), UiVmType::Float).is_err());
        assert_eq!(
            UiVmValue::from_ui(UiValue::Str("42".into()), UiVmType::Int).unwrap(),
            UiVmValue::Int(42)
        );
        assert_eq!(
            UiVmValue::Float(1.25)
                .to_ui(&UiValue::Str(String::new()))
                .unwrap(),
            UiValue::Str("1.25".into())
        );
    }
}
