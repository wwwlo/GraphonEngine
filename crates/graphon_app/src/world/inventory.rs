//! World-owned Escape Room inventory; game state is never stored in UI widgets.
use super::World;
use crate::scene::{
    item_identity_valid, item_matches, GameplayFields, GameplayValue, GesRef, InventoryState,
};
use graphon_ui::UiVmValue;
use std::collections::BTreeMap;

fn asset_field(fields: &GameplayFields, key: &str) -> Result<GesRef, String> {
    match fields.get(key) {
        Some(GameplayValue::Asset(asset)) if item_identity_valid(asset) => Ok(asset.clone()),
        _ => Err(format!("{key}: отсутствует корректная Asset reference")),
    }
}
fn quantity_field(fields: &GameplayFields, key: &str) -> Result<u32, String> {
    match fields.get(key) {
        Some(GameplayValue::Int(value)) if *value > 0 => {
            u32::try_from(*value).map_err(|_| format!("{key}: слишком большое количество"))
        }
        _ => Err(format!("{key}: требуется положительное целое число")),
    }
}
fn resolve_inventory_owner(fields: &GameplayFields, actor: u64) -> Result<u64, String> {
    let configured = match fields.get("inventory_owner") {
        Some(GameplayValue::Entity(id)) => *id,
        None => 0, // Backward compatible with older project-authored components.
        _ => return Err("inventory_owner должен быть Entity reference".into()),
    };
    let owner = if configured == 0 { actor } else { configured };
    (owner != 0)
        .then_some(owner)
        .ok_or_else(|| "Не определён владелец инвентаря".to_string())
}

fn model_key(asset: &GesRef) -> String {
    if asset.uid != 0 {
        format!("uid:{}", asset.uid)
    } else {
        asset.path.clone()
    }
}

impl World {
    /// An asset identity and stack policy defined by an authorable Pickup
    /// component. Graph operations do not alter the source scene object.
    fn inventory_item_source(&self, source: u64) -> Result<(GesRef, u32, u32), String> {
        let object = self
            .instances
            .iter()
            .find(|instance| instance.id == source)
            .ok_or_else(|| format!("item source #{source} не найден"))?;
        let fields = object
            .gameplay
            .get("Pickup")
            .ok_or_else(|| format!("#{source} не имеет компонента Pickup"))?;
        let item = asset_field(fields, "item")?;
        let quantity = quantity_field(fields, "quantity")?;
        let max_stack = match object
            .gameplay
            .get("InventoryItem")
            .and_then(|component| component.get("max_stack"))
        {
            Some(GameplayValue::Int(value)) if *value > 0 => {
                u32::try_from(*value).map_err(|_| "max_stack слишком велик".to_string())?
            }
            None => 1,
            _ => return Err("InventoryItem.max_stack некорректен".into()),
        };
        Ok((item, quantity, max_stack))
    }

    /// The following graph commands use the same persistent InventoryState
    /// as interactions, without consuming or hiding their source component.
    pub fn inventory_add_component(&mut self, owner: u64, source: u64) -> Result<(), String> {
        let (item, quantity, max_stack) = self.inventory_item_source(source)?;
        self.inventory_add(owner, item, quantity, max_stack)
    }

    pub fn inventory_remove_component(&mut self, owner: u64, source: u64) -> Result<(), String> {
        let (item, quantity, _) = self.inventory_item_source(source)?;
        self.inventory_remove(owner, &item, quantity)
    }

    pub fn inventory_has_component(&self, owner: u64, source: u64) -> Result<bool, String> {
        let (item, quantity, _) = self.inventory_item_source(source)?;
        Ok(self.inventory_state(owner)?.has(&item, quantity))
    }

    pub fn inventory_select_component(&mut self, owner: u64, source: u64) -> Result<(), String> {
        let (item, _, _) = self.inventory_item_source(source)?;
        self.inventory_select(owner, Some(item))
    }

    pub fn inventory_use_component(
        &mut self,
        owner: u64,
        source: u64,
        consume: bool,
    ) -> Result<(), String> {
        let (item, _, _) = self.inventory_item_source(source)?;
        self.inventory_use(owner, &item, consume)
    }

    pub fn inventory_transfer_component(
        &mut self,
        source_owner: u64,
        destination: u64,
        source: u64,
    ) -> Result<(), String> {
        let (item, quantity, max_stack) = self.inventory_item_source(source)?;
        self.inventory_transfer(source_owner, destination, &item, quantity, max_stack)
    }

    fn inventory_fields(&self, owner: u64) -> Result<&GameplayFields, String> {
        self.instances
            .iter()
            .find(|instance| instance.id == owner)
            .ok_or_else(|| format!("инвентарь: объект #{owner} не найден"))?
            .gameplay
            .get("ItemContainer")
            .ok_or_else(|| format!("инвентарь: у #{owner} нет ItemContainer"))
    }
    fn inventory_fields_mut(&mut self, owner: u64) -> Result<&mut GameplayFields, String> {
        self.instances
            .iter_mut()
            .find(|instance| instance.id == owner)
            .ok_or_else(|| format!("инвентарь: объект #{owner} не найден"))?
            .gameplay
            .get_mut("ItemContainer")
            .ok_or_else(|| format!("инвентарь: у #{owner} нет ItemContainer"))
    }
    pub fn inventory_state(&self, owner: u64) -> Result<InventoryState, String> {
        InventoryState::from_fields(self.inventory_fields(owner)?)
    }
    fn inventory_commit(&mut self, owner: u64, state: InventoryState) -> Result<(), String> {
        state.write_fields(self.inventory_fields_mut(owner)?);
        if let Err(e) = self.sync_inventory_view_model(owner) {
            log::warn!("inventory #{owner}: UI projection failed: {e}");
        }
        Ok(())
    }
    pub fn sync_inventory_view_model(&self, owner: u64) -> Result<(), String> {
        let fields = self.inventory_fields(owner)?;
        let state = InventoryState::from_fields(fields)?;
        let ui_owner = match fields.get("ui_owner") {
            Some(GameplayValue::Entity(owner)) => *owner,
            None => 0,
            _ => return Err("ItemContainer.ui_owner должен быть Entity".into()),
        };
        if ui_owner == 0 {
            return Ok(());
        }
        let items_property = match fields.get("ui_items_property") {
            Some(GameplayValue::String(value)) if !value.trim().is_empty() => value.as_str(),
            None => "items",
            _ => return Err("ItemContainer.ui_items_property должен быть строкой".into()),
        };
        let selected_property = match fields.get("ui_selected_property") {
            Some(GameplayValue::String(value)) if !value.trim().is_empty() => value.as_str(),
            None => "selected",
            _ => return Err("ItemContainer.ui_selected_property должен быть строкой".into()),
        };
        let mut ui = self.ui.borrow_mut();
        let Some(runtime) = ui.as_mut() else {
            return Ok(());
        };
        let models = runtime.view_models_mut();
        let items = UiVmValue::List(
            state
                .stacks
                .iter()
                .enumerate()
                .map(|(index, stack)| {
                    UiVmValue::Object(BTreeMap::from([
                        (
                            "key".into(),
                            UiVmValue::String(format!("{}:{index}", model_key(&stack.item))),
                        ),
                        ("path".into(), UiVmValue::String(stack.item.path.clone())),
                        ("uid".into(), UiVmValue::String(stack.item.uid.to_string())),
                        ("quantity".into(), UiVmValue::Int(i64::from(stack.quantity))),
                        (
                            "max_stack".into(),
                            UiVmValue::Int(i64::from(stack.max_stack)),
                        ),
                    ]))
                })
                .collect(),
        );
        let selected =
            UiVmValue::String(state.selected.as_ref().map(model_key).unwrap_or_default());
        models.ingest(ui_owner, items_property, items)?;
        if let Some(model) = models.instance_mut(ui_owner) {
            if model
                .collection(items_property)
                .and_then(|list| list.key_field())
                .is_none()
            {
                model.set_collection_key_field(items_property, "key")?;
            }
        }
        models.ingest(ui_owner, selected_property, selected)?;
        Ok(())
    }
    /// Commit a two-way inventory selection binding to World, not to the
    /// temporary ViewModel. Only keys of items actually owned by this
    /// container are accepted; ambiguous UI bindings are rejected.
    pub(crate) fn apply_inventory_ui_selection(
        &mut self,
        ui_owner: u64,
        property: &str,
        value: &UiVmValue,
    ) -> Result<bool, String> {
        let mut container = None;
        for object in &self.instances {
            let Some(fields) = object.gameplay.get("ItemContainer") else {
                continue;
            };
            let matches_owner = matches!(
                fields.get("ui_owner"),
                Some(GameplayValue::Entity(id)) if *id != 0 && *id == ui_owner
            );
            if !matches_owner {
                continue;
            }
            let selected_property = match fields.get("ui_selected_property") {
                Some(GameplayValue::String(name)) if !name.trim().is_empty() => name.as_str(),
                None => "selected",
                _ => continue,
            };
            if selected_property != property {
                continue;
            }
            if container.replace(object.id).is_some() {
                return Err(format!(
                    "несколько ItemContainer привязаны к ViewModel #{ui_owner}.{property}"
                ));
            }
        }
        let Some(owner) = container else {
            return Ok(false);
        };
        let UiVmValue::String(key) = value else {
            return Err("выбор инвентаря ожидает строковый ключ предмета".into());
        };
        let state = self.inventory_state(owner)?;
        let selected = if key.is_empty() {
            None
        } else {
            Some(
                state
                    .stacks
                    .iter()
                    .find(|stack| model_key(&stack.item) == *key)
                    .ok_or_else(|| format!("предмет '{key}' отсутствует в инвентаре"))?
                    .item
                    .clone(),
            )
        };
        self.inventory_select(owner, selected)?;
        Ok(true)
    }

    fn inventory_modify(
        &mut self,
        owner: u64,
        f: impl FnOnce(&mut InventoryState) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut staged = self.inventory_state(owner)?;
        f(&mut staged)?;
        self.inventory_commit(owner, staged)
    }
    pub fn inventory_has(&self, owner: u64, item: &GesRef, quantity: u32) -> bool {
        self.inventory_state(owner)
            .is_ok_and(|state| state.has(item, quantity))
    }
    pub fn inventory_add(
        &mut self,
        owner: u64,
        item: GesRef,
        quantity: u32,
        max_stack: u32,
    ) -> Result<(), String> {
        self.inventory_modify(owner, |state| state.add(item, quantity, max_stack))
    }
    pub fn inventory_remove(
        &mut self,
        owner: u64,
        item: &GesRef,
        quantity: u32,
    ) -> Result<(), String> {
        self.inventory_modify(owner, |state| state.remove(item, quantity))
    }
    pub fn inventory_select(&mut self, owner: u64, item: Option<GesRef>) -> Result<(), String> {
        self.inventory_modify(owner, |state| state.select(item))
    }
    pub fn inventory_use(
        &mut self,
        owner: u64,
        item: &GesRef,
        consume: bool,
    ) -> Result<(), String> {
        self.inventory_modify(owner, |state| state.use_item(item, consume))
    }
    pub fn inventory_transfer(
        &mut self,
        source: u64,
        destination: u64,
        item: &GesRef,
        quantity: u32,
        max_stack: u32,
    ) -> Result<(), String> {
        if source == destination {
            return Err("источник и цель переноса совпадают".into());
        }
        let mut from = self.inventory_state(source)?;
        let mut to = self.inventory_state(destination)?;
        InventoryState::transfer(&mut from, &mut to, item, quantity, max_stack)?;
        from.write_fields(self.inventory_fields_mut(source)?);
        to.write_fields(self.inventory_fields_mut(destination)?);
        for owner in [source, destination] {
            if let Err(e) = self.sync_inventory_view_model(owner) {
                log::warn!("inventory #{owner}: UI projection failed: {e}");
            }
        }
        Ok(())
    }
    pub fn inventory_combine(&mut self, owner: u64, recipe_entity: u64) -> Result<(), String> {
        let fields = self
            .instances
            .iter()
            .find(|o| o.id == recipe_entity)
            .ok_or_else(|| format!("recipe entity #{recipe_entity} отсутствует"))?
            .gameplay
            .get("ItemCombination")
            .ok_or_else(|| "у объекта нет ItemCombination".to_string())?;
        let first = asset_field(fields, "first")?;
        let second = asset_field(fields, "second")?;
        let output = asset_field(fields, "result")?;
        let quantity = quantity_field(fields, "result_quantity")?;
        let max_stack = quantity_field(fields, "result_max_stack")?;
        self.inventory_modify(owner, |state| {
            state.combine(&first, &second, output, quantity, max_stack)
        })
    }
    pub fn inventory_pickup(&mut self, owner: u64, pickup_entity: u64) -> Result<(), String> {
        if owner == pickup_entity {
            return Err("нельзя подбирать объект самим собой".into());
        }
        let pickup = self
            .instances
            .iter()
            .find(|o| o.id == pickup_entity)
            .ok_or_else(|| format!("pickup entity #{pickup_entity} отсутствует"))?;
        let fields = pickup
            .gameplay
            .get("Pickup")
            .ok_or_else(|| "у объекта нет Pickup".to_string())?;
        if matches!(fields.get("picked"), Some(GameplayValue::Bool(true))) {
            return Err("предмет уже подобран".into());
        }
        let auto_select = match fields.get("auto_select") {
            Some(GameplayValue::Bool(value)) => *value,
            None => true,
            _ => return Err("Pickup.auto_select должен быть bool".into()),
        };
        let (item, quantity, max_stack) = self.inventory_item_source(pickup_entity)?;
        let mut state = self.inventory_state(owner)?;
        state.add(item.clone(), quantity, max_stack)?;
        if auto_select && state.selected.is_none() {
            state.select(Some(item))?;
        }
        state.write_fields(self.inventory_fields_mut(owner)?);
        if let Some(pickup) = self.instances.iter_mut().find(|o| o.id == pickup_entity) {
            if let Some(fields) = pickup.gameplay.get_mut("Pickup") {
                fields.insert("picked".into(), GameplayValue::Bool(true));
            }
            if let Some(interactable) = pickup.interactable.as_mut() {
                interactable.enabled = false;
            }
        }
        if let Err(e) = self.sync_inventory_view_model(owner) {
            log::warn!("inventory #{owner}: UI projection failed: {e}");
        }
        Ok(())
    }
    /// Apply only gameplay actions explicitly selected by the Interactable kind
    /// and an authorable component. A code-based lock without a key reference
    /// remains controlled by Behavior Graph, not by an implicit item rule.
    ///
    /// Some(event) means the action was handled (an empty event is allowed);
    /// None means no built-in inventory action applies to this interaction.
    pub(crate) fn apply_inventory_interaction(
        &mut self,
        actor: u64,
        target: u64,
        kind: crate::scene::InteractionKind,
    ) -> Result<Option<String>, String> {
        use crate::scene::InteractionKind;
        let object = self
            .instances
            .iter()
            .find(|instance| instance.id == target)
            .ok_or_else(|| format!("объект взаимодействия #{target} не найден"))?;
        match kind {
            InteractionKind::Pickup => {
                let Some(fields) = object.gameplay.get("Pickup") else {
                    return Ok(None);
                };
                let owner = resolve_inventory_owner(fields, actor)?;
                let event = match fields.get("pickup_event") {
                    Some(GameplayValue::String(name)) => name.clone(),
                    None => String::new(),
                    _ => return Err("Pickup.pickup_event должен быть строкой".into()),
                };
                self.inventory_pickup(owner, target)?;
                Ok(Some(event))
            }
            InteractionKind::Use => {
                let Some(fields) = object.gameplay.get("Lock") else {
                    return Ok(None);
                };
                // Empty key denotes a lock operated by a code/graph mechanism.
                if !matches!(
                    fields.get("key_item"),
                    Some(GameplayValue::Asset(key)) if item_identity_valid(key)
                ) {
                    return Ok(None);
                }
                let owner = resolve_inventory_owner(fields, actor)?;
                let consume = match fields.get("consume_key") {
                    Some(GameplayValue::Bool(value)) => *value,
                    None => false,
                    _ => return Err("Lock.consume_key должен быть bool".into()),
                };
                let event = match fields.get("unlock_event") {
                    Some(GameplayValue::String(name)) => name.clone(),
                    None => String::new(),
                    _ => return Err("Lock.unlock_event должен быть строкой".into()),
                };
                self.inventory_unlock(owner, target, consume)?;
                Ok(Some(event))
            }
            InteractionKind::Press | InteractionKind::Inspect => Ok(None),
        }
    }

    pub fn inventory_unlock(
        &mut self,
        owner: u64,
        target: u64,
        consume: bool,
    ) -> Result<(), String> {
        let fields = self
            .instances
            .iter()
            .find(|o| o.id == target)
            .ok_or_else(|| format!("lock entity #{target} отсутствует"))?
            .gameplay
            .get("Lock")
            .ok_or_else(|| format!("#{target} не имеет компонента Lock"))?;
        let required = asset_field(fields, "key_item")?;
        if !matches!(fields.get("locked"), Some(GameplayValue::Bool(true))) {
            return Err("замок уже открыт".into());
        }
        let mut state = self.inventory_state(owner)?;
        let selected = state
            .selected
            .as_ref()
            .ok_or_else(|| "предмет не выбран".to_string())?;
        if !item_matches(selected, &required) {
            return Err("выбранный предмет не подходит к замку".into());
        }
        let selected = selected.clone();
        state.use_item(&selected, consume)?;
        state.write_fields(self.inventory_fields_mut(owner)?);
        if let Some(fields) = self
            .instances
            .iter_mut()
            .find(|o| o.id == target)
            .and_then(|o| o.gameplay.get_mut("Lock"))
        {
            fields.insert("locked".into(), GameplayValue::Bool(false));
        }
        if let Err(e) = self.sync_inventory_view_model(owner) {
            log::warn!("inventory #{owner}: UI projection failed: {e}");
        }
        Ok(())
    }
}
