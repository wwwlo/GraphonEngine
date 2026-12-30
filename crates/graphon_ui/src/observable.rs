//! Incremental, key-addressed ViewModel collections.
//! Mutations are validated before publication; consumers observe item deltas,
//! not a replacement of every retained widget.
use crate::UiVmValue;
use std::collections::{HashSet, VecDeque};

const MAX_DELTAS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UiItemId(pub u64);

fn item_key_from_field(value: &UiVmValue, field: &str) -> Result<UiItemId, String> {
    let mut node = value;
    for segment in field.split('.') {
        node = match node {
            UiVmValue::Object(fields) => fields
                .get(segment)
                .ok_or_else(|| format!("collection key_field '{field}' not found"))?,
            _ => {
                return Err(format!(
                    "collection key_field '{field}' requires object values"
                ))
            }
        };
    }
    let id = match node {
        UiVmValue::Int(id) if *id > 0 => *id as u64,
        UiVmValue::String(value) if !value.is_empty() => {
            if let Ok(id) = value.parse::<u64>() {
                id
            } else {
                // Deterministic FNV-1a, independent of Rust's randomized HashMap seed.
                let mut hash = 0xcbf29ce484222325_u64;
                for byte in value.as_bytes() {
                    hash ^= *byte as u64;
                    hash = hash.wrapping_mul(0x100000001b3);
                }
                hash
            }
        }
        _ => {
            return Err(format!(
                "collection key_field '{field}' must be an int or string"
            ))
        }
    };
    if id == 0 {
        return Err("collection item keys cannot be zero".into());
    }
    Ok(UiItemId(id))
}

#[derive(Clone, Debug, PartialEq)]
pub struct UiCollectionItem {
    pub id: UiItemId,
    pub value: UiVmValue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiCollectionCommand {
    Insert {
        index: usize,
        item: UiCollectionItem,
    },
    Remove {
        id: UiItemId,
    },
    Move {
        id: UiItemId,
        index: usize,
    },
    Update {
        id: UiItemId,
        value: UiVmValue,
    },
    UpdateField {
        id: UiItemId,
        field: String,
        value: UiVmValue,
    },
    Reset {
        items: Vec<UiCollectionItem>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiCollectionChange {
    Insert {
        index: usize,
        id: UiItemId,
    },
    Remove {
        index: usize,
        id: UiItemId,
    },
    Move {
        from: usize,
        to: usize,
        id: UiItemId,
    },
    Update {
        index: usize,
        id: UiItemId,
    },
    Reset,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UiCollectionDelta {
    pub revision: u64,
    pub change: UiCollectionChange,
}

#[derive(Clone, Debug)]
pub struct UiObservableCollection {
    items: Vec<UiCollectionItem>,
    revision: u64,
    journal: VecDeque<UiCollectionDelta>,
    next_id: u64,
    key_field: Option<String>,
}

impl UiObservableCollection {
    pub fn new(items: Vec<UiCollectionItem>) -> Result<Self, String> {
        Self::validate_items(&items)?;
        let next_id = items
            .iter()
            .map(|item| item.id.0)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("collection item id exhausted")?;
        Ok(Self {
            items,
            revision: 0,
            journal: VecDeque::new(),
            next_id,
            key_field: None,
        })
    }

    /// Configure an explicit stable key used when a plain List value is
    /// replaced. Explicit Insert/Update commands still carry authoritative ids.
    pub fn set_key_field(&mut self, field: &str) -> Result<bool, String> {
        if field.trim().is_empty() {
            self.key_field = None;
            return Ok(false);
        }
        if self.key_field.as_deref() == Some(field) {
            return Ok(false);
        }
        let items: Vec<_> = self
            .items
            .iter()
            .map(|item| {
                Ok(UiCollectionItem {
                    id: item_key_from_field(&item.value, field)?,
                    value: item.value.clone(),
                })
            })
            .collect::<Result<_, String>>()?;
        Self::validate_items(&items)?;
        let changed = self.apply(UiCollectionCommand::Reset { items })?.is_some();
        self.key_field = Some(field.to_owned());
        Ok(changed)
    }

    /// Replace plain List data while preserving stable keys declared by
    /// key_field; without one allocate fresh ids for a source replacement.
    pub fn reset_values(
        &mut self,
        values: Vec<UiVmValue>,
    ) -> Result<Option<UiCollectionDelta>, String> {
        let start = self.next_id;
        let mut items = Vec::with_capacity(values.len());
        for (index, value) in values.into_iter().enumerate() {
            let id = if let Some(field) = &self.key_field {
                item_key_from_field(&value, field)?
            } else {
                UiItemId(
                    start
                        .checked_add(index as u64)
                        .ok_or("collection item id exhausted")?,
                )
            };
            items.push(UiCollectionItem { id, value });
        }
        self.apply(UiCollectionCommand::Reset { items })
    }

    pub fn from_values(values: Vec<UiVmValue>) -> Result<Self, String> {
        let items = values
            .into_iter()
            .enumerate()
            .map(|(index, value)| UiCollectionItem {
                id: UiItemId(index as u64 + 1),
                value,
            })
            .collect();
        Self::new(items)
    }

    pub fn items(&self) -> &[UiCollectionItem] {
        &self.items
    }

    /// Stable item identities and monotonic allocation survive save/load.
    pub fn key_field(&self) -> Option<&str> {
        self.key_field.as_deref()
    }

    pub fn next_id_hint(&self) -> u64 {
        self.next_id
    }

    pub fn restore_next_id(&mut self, next_id: u64) -> Result<(), String> {
        if next_id < self.next_id || next_id == 0 {
            return Err("saved collection next_id is below the allocated range".into());
        }
        self.next_id = next_id;
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn get(&self, id: UiItemId) -> Option<&UiCollectionItem> {
        self.items.iter().find(|item| item.id == id)
    }

    pub fn index_of(&self, id: UiItemId) -> Option<usize> {
        self.items.iter().position(|item| item.id == id)
    }

    pub fn next_id(&mut self) -> Result<UiItemId, String> {
        let id = UiItemId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("collection item id exhausted")?;
        Ok(id)
    }

    pub fn changes_since(&self, revision: u64) -> Option<Vec<UiCollectionDelta>> {
        if revision > self.revision
            || self
                .journal
                .front()
                .is_some_and(|delta| revision < delta.revision.saturating_sub(1))
        {
            return None;
        }
        Some(
            self.journal
                .iter()
                .filter(|delta| delta.revision > revision)
                .cloned()
                .collect(),
        )
    }

    fn validate_items(items: &[UiCollectionItem]) -> Result<(), String> {
        let mut keys = HashSet::with_capacity(items.len());
        for item in items {
            if item.id.0 == 0 || !keys.insert(item.id) {
                return Err(format!("invalid or repeated ItemId {}", item.id.0));
            }
            if !item.value.is_valid() {
                return Err(format!("non-finite collection item {}", item.id.0));
            }
        }
        Ok(())
    }

    fn emit(&mut self, change: UiCollectionChange) -> UiCollectionDelta {
        self.revision = self.revision.wrapping_add(1).max(1);
        let delta = UiCollectionDelta {
            revision: self.revision,
            change,
        };
        self.journal.push_back(delta.clone());
        if self.journal.len() > MAX_DELTAS {
            self.journal.pop_front();
        }
        delta
    }

    pub fn apply(
        &mut self,
        command: UiCollectionCommand,
    ) -> Result<Option<UiCollectionDelta>, String> {
        let change = match command {
            UiCollectionCommand::Insert { index, item } => {
                if index > self.len()
                    || item.id.0 == 0
                    || self.get(item.id).is_some()
                    || !item.value.is_valid()
                {
                    return Err("collection insert: invalid index, duplicate id or value".into());
                }
                self.next_id = self.next_id.max(item.id.0.saturating_add(1));
                let id = item.id;
                self.items.insert(index, item);
                UiCollectionChange::Insert { index, id }
            }
            UiCollectionCommand::Remove { id } => {
                let index = self.index_of(id).ok_or("collection remove: missing id")?;
                self.items.remove(index);
                UiCollectionChange::Remove { index, id }
            }
            UiCollectionCommand::Move { id, index } => {
                let from = self.index_of(id).ok_or("collection move: missing id")?;
                if index >= self.len() {
                    return Err("collection move: index out of bounds".into());
                }
                if from == index {
                    return Ok(None);
                }
                let item = self.items.remove(from);
                self.items.insert(index, item);
                UiCollectionChange::Move {
                    from,
                    to: index,
                    id,
                }
            }
            UiCollectionCommand::Update { id, value } => {
                let index = self.index_of(id).ok_or("collection update: missing id")?;
                if !value.is_valid() {
                    return Err("collection update: invalid value".into());
                }
                if self.items[index].value == value {
                    return Ok(None);
                }
                self.items[index].value = value;
                UiCollectionChange::Update { index, id }
            }
            UiCollectionCommand::UpdateField { id, field, value } => {
                let index = self.index_of(id).ok_or("collection field: missing id")?;
                if field.is_empty() || !value.is_valid() {
                    return Err("collection field: invalid field or value".into());
                }
                let mut target = &mut self.items[index].value;
                let parts: Vec<_> = field.split('.').collect();
                for part in &parts[..parts.len() - 1] {
                    target = match target {
                        UiVmValue::Object(map) => map
                            .get_mut(*part)
                            .ok_or("collection field: missing parent")?,
                        _ => return Err("collection field: parent is not an object".into()),
                    };
                }
                match target {
                    UiVmValue::Object(map) => {
                        let old = map
                            .get_mut(parts[parts.len() - 1])
                            .ok_or("collection field: unknown field")?;
                        if old.ty() != value.ty() {
                            return Err("collection field: type mismatch".into());
                        }
                        if *old == value {
                            return Ok(None);
                        }
                        *old = value;
                    }
                    _ => return Err("collection field: item is not an object".into()),
                }
                UiCollectionChange::Update { index, id }
            }
            UiCollectionCommand::Reset { items } => {
                Self::validate_items(&items)?;
                if self.items == items {
                    return Ok(None);
                }
                self.next_id = self.next_id.max(
                    items
                        .iter()
                        .map(|item| item.id.0)
                        .max()
                        .unwrap_or(0)
                        .saturating_add(1),
                );
                self.items = items;
                UiCollectionChange::Reset
            }
        };
        Ok(Some(self.emit(change)))
    }

    /// All-or-nothing transaction. Normal single-item edits use apply()
    /// and never copy the collection.
    pub fn transaction(
        &mut self,
        commands: &[UiCollectionCommand],
    ) -> Result<Vec<UiCollectionDelta>, String> {
        let mut staged = self.clone();
        let mut deltas = Vec::new();
        for command in commands {
            if let Some(delta) = staged.apply(command.clone())? {
                deltas.push(delta);
            }
        }
        *self = staged;
        Ok(deltas)
    }
}

/// A queued mutation is independent of World, ECS and Behavior scheduling.
#[derive(Clone, Debug)]
pub struct UiCollectionMessage {
    pub owner: u64,
    pub property: String,
    pub commands: Vec<UiCollectionCommand>,
}

#[derive(Default)]
pub struct UiCollectionQueue {
    pending: VecDeque<UiCollectionMessage>,
}

impl UiCollectionQueue {
    pub fn push(&mut self, message: UiCollectionMessage) {
        self.pending.push_back(message);
    }

    pub fn drain(&mut self) -> impl Iterator<Item = UiCollectionMessage> + '_ {
        self.pending.drain(..)
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Drop deferred mutations owned by a canvas/ViewModel that is being
    /// destroyed. Without this, an entity id reused before the next flush
    /// could receive commands that belonged to the previous instance.
    pub fn clear_owner(&mut self, owner: u64) {
        self.pending.retain(|message| message.owner != owner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn item(id: u64, count: i64) -> UiCollectionItem {
        UiCollectionItem {
            id: UiItemId(id),
            value: UiVmValue::Object(BTreeMap::from([
                ("name".into(), UiVmValue::String(format!("Item {id}"))),
                ("count".into(), UiVmValue::Int(count)),
            ])),
        }
    }

    #[test]
    fn key_field_survives_bulk_reorder_and_rejects_duplicate_values() {
        let mut collection = UiObservableCollection::new(Vec::new()).unwrap();
        collection.set_key_field("id").unwrap();
        let data = |id: i64| {
            UiVmValue::Object(BTreeMap::from([
                ("id".to_string(), UiVmValue::Int(id)),
                ("name".to_string(), UiVmValue::String(format!("Item {id}"))),
            ]))
        };
        collection.reset_values(vec![data(44), data(18)]).unwrap();
        assert_eq!(
            collection
                .items()
                .iter()
                .map(|item| item.id.0)
                .collect::<Vec<_>>(),
            vec![44, 18]
        );
        collection.reset_values(vec![data(18), data(44)]).unwrap();
        assert_eq!(
            collection
                .items()
                .iter()
                .map(|item| item.id.0)
                .collect::<Vec<_>>(),
            vec![18, 44]
        );
        let version = collection.revision();
        assert!(collection.reset_values(vec![data(18), data(18)]).is_err());
        assert_eq!(collection.revision(), version);
        assert_eq!(collection.items()[1].id.0, 44);
    }

    #[test]
    fn stable_ids_and_incremental_deltas() {
        let mut c = UiObservableCollection::new(vec![item(1, 1), item(2, 2)]).unwrap();
        let initial = c.revision();
        c.apply(UiCollectionCommand::Insert {
            index: 1,
            item: item(3, 3),
        })
        .unwrap();
        c.apply(UiCollectionCommand::UpdateField {
            id: UiItemId(2),
            field: "count".into(),
            value: UiVmValue::Int(5),
        })
        .unwrap();
        c.apply(UiCollectionCommand::Move {
            id: UiItemId(1),
            index: 2,
        })
        .unwrap();
        assert_eq!(
            c.items().iter().map(|x| x.id.0).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert_eq!(c.changes_since(initial).unwrap().len(), 3);
        assert!(matches!(
            &c.changes_since(1).unwrap()[0].change,
            UiCollectionChange::Update {
                id: UiItemId(2),
                ..
            }
        ));
        assert_eq!(c.get(UiItemId(2)).unwrap().value, item(2, 5).value);
        assert!(c
            .apply(UiCollectionCommand::Insert {
                index: 0,
                item: item(2, 9)
            })
            .is_err());
    }

    #[test]
    fn transaction_rolls_back_invalid_commands() {
        let mut c = UiObservableCollection::new(vec![item(10, 4)]).unwrap();
        let commands = vec![
            UiCollectionCommand::Insert {
                index: 1,
                item: item(11, 5),
            },
            UiCollectionCommand::Remove { id: UiItemId(999) },
        ];
        assert!(c.transaction(&commands).is_err());
        assert_eq!(c.len(), 1);
        assert_eq!(c.revision(), 0);
        let mut good = commands;
        good[1] = UiCollectionCommand::Update {
            id: UiItemId(10),
            value: item(10, 8).value,
        };
        assert_eq!(c.transaction(&good).unwrap().len(), 2);
        assert_eq!(c.revision(), 2);
    }

    #[test]
    fn queue_preserves_owner_and_batch_boundary() {
        let mut q = UiCollectionQueue::default();
        q.push(UiCollectionMessage {
            owner: 42,
            property: "inventory".into(),
            commands: vec![UiCollectionCommand::Reset {
                items: vec![item(1, 2)],
            }],
        });
        assert_eq!(q.len(), 1);
        let messages: Vec<_> = q.drain().collect();
        assert_eq!(messages[0].owner, 42);
        assert_eq!(q.len(), 0);
    }

    #[test]
    fn queue_can_purge_destroyed_owner_without_touching_other_batches() {
        let mut q = UiCollectionQueue::default();
        for owner in [7, 9, 7] {
            q.push(UiCollectionMessage {
                owner,
                property: "items".into(),
                commands: Vec::new(),
            });
        }
        q.clear_owner(7);
        let messages: Vec<_> = q.drain().collect();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].owner, 9);
    }

    #[test]
    fn bounded_delta_journal_requires_resync_after_eviction() {
        let mut c = UiObservableCollection::new(vec![item(1, 0)]).unwrap();
        for count in 1..=MAX_DELTAS + 2 {
            c.apply(UiCollectionCommand::UpdateField {
                id: UiItemId(1),
                field: "count".into(),
                value: UiVmValue::Int(count as i64),
            })
            .unwrap();
        }
        assert!(c.changes_since(0).is_none(), "stale subscribers must reset");
        assert!(c.changes_since(c.revision() + 1).is_none());
        let recent = c.changes_since(c.revision() - 2).unwrap();
        assert_eq!(recent.len(), 2);
        assert!(recent.iter().all(|change| matches!(
            &change.change,
            UiCollectionChange::Update {
                id: UiItemId(1),
                ..
            }
        )));
    }

    #[test]
    fn invalid_collection_field_updates_leave_data_and_revision_untouched() {
        let mut c = UiObservableCollection::new(vec![item(9, 2)]).unwrap();
        let before = c.items().to_vec();
        let revision = c.revision();
        for (field, value) in [
            ("count", UiVmValue::String("wrong type".into())),
            ("missing", UiVmValue::Int(1)),
            ("name.nested", UiVmValue::Int(1)),
            ("", UiVmValue::Int(1)),
        ] {
            assert!(c
                .apply(UiCollectionCommand::UpdateField {
                    id: UiItemId(9),
                    field: field.into(),
                    value,
                })
                .is_err());
            assert_eq!(c.revision(), revision);
            assert_eq!(c.items(), before);
        }
    }
}
