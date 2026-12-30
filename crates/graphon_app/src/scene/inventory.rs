//! Game-owned inventory operations on project-authored ItemContainer properties.
//! Runtime state lives in SceneObject.gameplay, never in the UI widget.
//! The names here identify a reusable component protocol, not game content.

use super::{GameplayFields, GameplayValue, GesRef};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct InventoryStack {
    pub item: GesRef,
    pub quantity: u32,
    pub max_stack: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InventoryState {
    pub capacity: usize,
    pub stacks: Vec<InventoryStack>,
    pub selected: Option<GesRef>,
}

pub fn item_identity_valid(item: &GesRef) -> bool {
    item.uid != 0 || !item.path.trim().is_empty()
}

/// The UID identifies an asset when both references have it. A path is an
/// explicit fallback for older authoring references without a UID.
pub fn item_matches(a: &GesRef, b: &GesRef) -> bool {
    if !item_identity_valid(a) || !item_identity_valid(b) {
        return false;
    }
    if a.uid != 0 && b.uid != 0 {
        a.uid == b.uid
    } else {
        !a.path.trim().is_empty() && a.path == b.path
    }
}

fn read_i64(fields: &GameplayFields, name: &str) -> Result<i64, String> {
    match fields.get(name) {
        Some(GameplayValue::Int(value)) => Ok(*value),
        _ => Err(format!("ItemContainer: некорректное поле '{name}'")),
    }
}

fn read_asset(fields: &GameplayFields, name: &str) -> Result<GesRef, String> {
    match fields.get(name) {
        Some(GameplayValue::Asset(value)) => Ok(value.clone()),
        _ => Err(format!("ItemContainer: некорректное поле '{name}'")),
    }
}

impl InventoryState {
    pub fn from_fields(fields: &GameplayFields) -> Result<Self, String> {
        let capacity = usize::try_from(read_i64(fields, "capacity")?)
            .map_err(|_| "ItemContainer.capacity должен быть >= 0".to_string())?;
        // Never allow a corrupted save to materialize arbitrarily large lists.
        if capacity > 1_000_000 {
            return Err("ItemContainer.capacity слишком велик".into());
        }
        let items = match fields.get("items") {
            Some(GameplayValue::List(items)) => items,
            _ => return Err("ItemContainer.items не является списком".into()),
        };
        if items.len() > capacity {
            return Err("ItemContainer: количество стеков больше вместимости".into());
        }
        let mut stacks = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let GameplayValue::Object(values) = item else {
                return Err(format!("ItemContainer.items[{index}]: ожидался объект"));
            };
            let item = read_asset(values, "item")?;
            if !item_identity_valid(&item) {
                return Err(format!("ItemContainer.items[{index}]: нет Asset reference"));
            }
            let quantity = u32::try_from(read_i64(values, "quantity")?)
                .map_err(|_| format!("ItemContainer.items[{index}]: неверное количество"))?;
            let max_stack = u32::try_from(read_i64(values, "max_stack")?)
                .map_err(|_| format!("ItemContainer.items[{index}]: неверный максимум"))?;
            if max_stack == 0 || quantity == 0 || quantity > max_stack {
                return Err(format!("ItemContainer.items[{index}]: неверный стек"));
            }
            stacks.push(InventoryStack {
                item,
                quantity,
                max_stack,
            });
        }
        let selected = match fields.get("selected") {
            Some(GameplayValue::Asset(reference)) if item_identity_valid(reference) => {
                Some(reference.clone())
            }
            Some(GameplayValue::Asset(_)) | None => None,
            _ => return Err("ItemContainer.selected: ожидался Asset reference".into()),
        };
        if selected
            .as_ref()
            .is_some_and(|item| !stacks.iter().any(|stack| item_matches(&stack.item, item)))
        {
            return Err("ItemContainer.selected отсутствует в контейнере".into());
        }
        Ok(Self {
            capacity,
            stacks,
            selected,
        })
    }

    pub fn write_fields(&self, fields: &mut GameplayFields) {
        fields.insert("capacity".into(), GameplayValue::Int(self.capacity as i64));
        fields.insert(
            "items".into(),
            GameplayValue::List(
                self.stacks
                    .iter()
                    .map(|stack| {
                        GameplayValue::Object(BTreeMap::from([
                            ("item".into(), GameplayValue::Asset(stack.item.clone())),
                            ("quantity".into(), GameplayValue::Int(stack.quantity as i64)),
                            (
                                "max_stack".into(),
                                GameplayValue::Int(stack.max_stack as i64),
                            ),
                        ]))
                    })
                    .collect(),
            ),
        );
        fields.insert(
            "selected".into(),
            GameplayValue::Asset(self.selected.clone().unwrap_or(GesRef {
                uid: 0,
                path: String::new(),
            })),
        );
    }

    pub fn count(&self, item: &GesRef) -> u64 {
        self.stacks
            .iter()
            .filter(|stack| item_matches(&stack.item, item))
            .map(|stack| stack.quantity as u64)
            .sum()
    }

    pub fn has(&self, item: &GesRef, quantity: u32) -> bool {
        quantity != 0 && self.count(item) >= u64::from(quantity)
    }

    pub fn add(&mut self, item: GesRef, quantity: u32, max_stack: u32) -> Result<(), String> {
        if !item_identity_valid(&item) || quantity == 0 || max_stack == 0 {
            return Err("некорректный предмет, количество или max_stack".into());
        }
        let mut staged = self.stacks.clone();
        let mut remaining = quantity;
        for stack in &mut staged {
            if item_matches(&stack.item, &item) && stack.quantity < stack.max_stack {
                let added = remaining.min(stack.max_stack - stack.quantity);
                stack.quantity += added;
                remaining -= added;
                if remaining == 0 {
                    break;
                }
            }
        }
        while remaining != 0 {
            if staged.len() >= self.capacity {
                return Err("недостаточно слотов контейнера".into());
            }
            let added = remaining.min(max_stack);
            staged.push(InventoryStack {
                item: item.clone(),
                quantity: added,
                max_stack,
            });
            remaining -= added;
        }
        self.stacks = staged;
        Ok(())
    }

    pub fn remove(&mut self, item: &GesRef, quantity: u32) -> Result<(), String> {
        if !self.has(item, quantity) {
            return Err("предмета недостаточно в контейнере".into());
        }
        let mut remaining = quantity;
        for stack in &mut self.stacks {
            if item_matches(&stack.item, item) && remaining != 0 {
                let removed = remaining.min(stack.quantity);
                stack.quantity -= removed;
                remaining -= removed;
            }
        }
        self.stacks.retain(|stack| stack.quantity != 0);
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| item_matches(selected, item))
            && self.count(item) == 0
        {
            self.selected = None;
        }
        Ok(())
    }

    pub fn select(&mut self, item: Option<GesRef>) -> Result<(), String> {
        if item.as_ref().is_some_and(|item| !self.has(item, 1)) {
            return Err("выбранный предмет отсутствует".into());
        }
        self.selected = item;
        Ok(())
    }

    /// All changes are staged; failed target add cannot consume source items.
    pub fn transfer(
        source: &mut Self,
        destination: &mut Self,
        item: &GesRef,
        quantity: u32,
        max_stack: u32,
    ) -> Result<(), String> {
        let mut from = source.clone();
        let mut to = destination.clone();
        from.remove(item, quantity)?;
        to.add(item.clone(), quantity, max_stack)?;
        *source = from;
        *destination = to;
        Ok(())
    }

    /// The recipe itself is data-authored, not a branch for a particular key.
    pub fn combine(
        &mut self,
        first: &GesRef,
        second: &GesRef,
        output: GesRef,
        output_quantity: u32,
        output_max_stack: u32,
    ) -> Result<(), String> {
        let mut staged = self.clone();
        staged.remove(first, 1)?;
        staged.remove(second, 1)?;
        staged.add(output, output_quantity, output_max_stack)?;
        *self = staged;
        Ok(())
    }

    pub fn use_item(&mut self, item: &GesRef, consume: bool) -> Result<(), String> {
        if consume {
            self.remove(item, 1)
        } else if self.has(item, 1) {
            Ok(())
        } else {
            Err("предмета нет в контейнере".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(uid: u64) -> GesRef {
        GesRef {
            uid,
            path: format!("assets/items/{uid}.gitem"),
        }
    }
    fn state(capacity: usize) -> InventoryState {
        InventoryState {
            capacity,
            stacks: Vec::new(),
            selected: None,
        }
    }

    #[test]
    fn stack_capacity_atomicity_and_roundtrip() {
        let mut inventory = state(2);
        inventory.add(item(1), 5, 3).unwrap();
        assert_eq!(inventory.stacks.len(), 2);
        assert_eq!(inventory.count(&item(1)), 5);
        let before = inventory.clone();
        assert!(inventory.add(item(2), 1, 1).is_err());
        assert_eq!(inventory, before);
        inventory.remove(&item(1), 3).unwrap();
        inventory.add(item(2), 1, 1).unwrap();
        let mut fields = GameplayFields::new();
        inventory.write_fields(&mut fields);
        assert_eq!(InventoryState::from_fields(&fields).unwrap(), inventory);
        let yaml = serde_yaml_ng::to_string(&fields).unwrap();
        let decoded: GameplayFields = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(InventoryState::from_fields(&decoded).unwrap(), inventory);
    }

    #[test]
    fn selected_items_use_transfer_and_combine_are_atomic() {
        let mut a = state(2);
        let mut b = state(1);
        a.add(item(1), 2, 2).unwrap();
        a.add(item(2), 1, 1).unwrap();
        a.select(Some(item(1))).unwrap();
        b.add(item(3), 1, 1).unwrap();
        let old_a = a.clone();
        assert!(InventoryState::transfer(&mut a, &mut b, &item(1), 1, 2).is_err());
        assert_eq!(a, old_a);
        b.remove(&item(3), 1).unwrap();
        InventoryState::transfer(&mut a, &mut b, &item(1), 1, 2).unwrap();
        assert_eq!(a.count(&item(1)), 1);
        assert_eq!(b.count(&item(1)), 1);
        assert!(a.use_item(&item(1), false).is_ok());
        a.use_item(&item(1), true).unwrap();
        assert_eq!(a.selected, None);
        assert!(a.combine(&item(2), &item(2), item(9), 1, 1).is_err());
        assert_eq!(a.count(&item(2)), 1);
        a.add(item(1), 1, 1).unwrap();
        a.combine(&item(1), &item(2), item(9), 1, 1).unwrap();
        assert_eq!(a.count(&item(9)), 1);
        assert_eq!(a.count(&item(1)), 0);
        assert_eq!(a.count(&item(2)), 0);
    }

    #[test]
    fn corrupted_stack_and_selected_reference_are_rejected() {
        let mut inventory = state(1);
        inventory.add(item(1), 1, 1).unwrap();
        let mut fields = GameplayFields::new();
        inventory.write_fields(&mut fields);
        if let GameplayValue::List(stacks) = fields.get_mut("items").unwrap() {
            if let GameplayValue::Object(values) = &mut stacks[0] {
                values.insert("quantity".into(), GameplayValue::Int(3));
            }
        }
        assert!(InventoryState::from_fields(&fields).is_err());
        inventory.write_fields(&mut fields);
        fields.insert("selected".into(), GameplayValue::Asset(item(999)));
        assert!(InventoryState::from_fields(&fields).is_err());
    }
}
