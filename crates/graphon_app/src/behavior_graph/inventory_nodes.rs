//! Data-driven inventory commands for author-authored Escape Room graphs.
//! Item identities, combinations, and lock requirements come exclusively
//! from the target entity's registered gameplay component schema.

use graphon_behavior::{
    data_in, exec_port, BgNode, BgNodeAccess, BgNodeCategory, BgNodeDef, BgPort, BgValue, ExecCx,
    EXEC_IN, EXEC_NEXT,
};
use std::sync::Arc;

const PICKUP_INPUTS: &[BgPort] = &[
    EXEC_IN,
    data_in("Владелец инвентаря", BgValue::Entity(0)),
    data_in("Объект с Pickup", BgValue::Entity(0)),
];
const COMBINE_INPUTS: &[BgPort] = &[
    EXEC_IN,
    data_in("Владелец инвентаря", BgValue::Entity(0)),
    data_in("Объект с ItemCombination", BgValue::Entity(0)),
];
const UNLOCK_INPUTS: &[BgPort] = &[
    EXEC_IN,
    data_in("Владелец инвентаря", BgValue::Entity(0)),
    data_in("Объект с Lock", BgValue::Entity(0)),
    data_in("Израсходовать ключ", BgValue::Bool(false)),
];
const USE_INPUTS: &[BgPort] = &[
    EXEC_IN,
    data_in("Владелец инвентаря", BgValue::Entity(0)),
    data_in("Объект с Pickup", BgValue::Entity(0)),
    data_in("Израсходовать предмет", BgValue::Bool(false)),
];
const TRANSFER_INPUTS: &[BgPort] = &[
    EXEC_IN,
    data_in("Откуда", BgValue::Entity(0)),
    data_in("Объект с Pickup", BgValue::Entity(0)),
    data_in("Куда", BgValue::Entity(0)),
];
const OUTPUTS: &[BgPort] = &[EXEC_NEXT, exec_port("Ошибка")];
const HAS_OUTPUTS: &[BgPort] = &[exec_port("Есть"), exec_port("Нет"), exec_port("Ошибка")];

#[derive(Clone, Copy)]
enum Action {
    Add,
    Remove,
    Has,
    Select,
    Use,
    Transfer,
    Pickup,
    Combine,
    Unlock,
}

impl Action {
    fn kind_id(self) -> &'static str {
        match self {
            Self::Add => "inventory-add",
            Self::Remove => "inventory-remove",
            Self::Has => "inventory-has",
            Self::Select => "inventory-select",
            Self::Use => "inventory-use",
            Self::Transfer => "inventory-transfer",
            Self::Pickup => "inventory-pickup",
            Self::Combine => "inventory-combine",
            Self::Unlock => "inventory-unlock",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Add => "Инвентарь: добавить",
            Self::Remove => "Инвентарь: удалить",
            Self::Has => "Инвентарь: проверить наличие",
            Self::Select => "Инвентарь: выбрать",
            Self::Use => "Инвентарь: использовать",
            Self::Transfer => "Инвентарь: перенести",
            Self::Pickup => "Инвентарь: подобрать",
            Self::Combine => "Инвентарь: комбинировать",
            Self::Unlock => "Инвентарь: открыть замок ключом",
        }
    }
}

struct InventoryCommand {
    action: Action,
}

impl BgNodeDef for InventoryCommand {
    fn kind_id(&self) -> &'static str {
        self.action.kind_id()
    }

    fn title(&self) -> &'static str {
        self.action.title()
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn access(&self) -> BgNodeAccess {
        // Transactions read and mutate the live World, not a stale snapshot.
        BgNodeAccess::MAIN_THREAD
    }

    fn inputs(&self) -> &'static [BgPort] {
        match self.action {
            Action::Combine => COMBINE_INPUTS,
            Action::Unlock => UNLOCK_INPUTS,
            Action::Use => USE_INPUTS,
            Action::Transfer => TRANSFER_INPUTS,
            _ => PICKUP_INPUTS,
        }
    }

    fn outputs(&self) -> &'static [BgPort] {
        if matches!(self.action, Action::Has) {
            HAS_OUTPUTS
        } else {
            OUTPUTS
        }
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let owner = match cx.eval_in_entity(1) {
            0 => cx.self_id,
            id => id,
        };
        let entity = match cx.eval_in_entity(2) {
            0 => cx.self_id,
            id => id,
        };
        if matches!(self.action, Action::Has) {
            match cx.host.inventory_has_component(owner, entity) {
                Ok(true) => cx.walk_to(0),
                Ok(false) => cx.walk_to(1),
                Err(error) => {
                    log::warn!(
                        "{} owner #{owner}, source #{entity}: {error}",
                        self.kind_id()
                    );
                    cx.walk_to(2);
                }
            }
            return;
        }
        let result = match self.action {
            Action::Add => cx.host.inventory_add_component(owner, entity),
            Action::Remove => cx.host.inventory_remove_component(owner, entity),
            Action::Select => cx.host.inventory_select_component(owner, entity),
            Action::Use => {
                let consume = cx.eval_in_bool(3);
                cx.host.inventory_use_component(owner, entity, consume)
            }
            Action::Transfer => {
                let destination = cx.eval_in_entity(3);
                cx.host
                    .inventory_transfer_component(owner, destination, entity)
            }
            Action::Pickup => cx.host.inventory_pickup_component(owner, entity),
            Action::Combine => cx.host.inventory_combine_component(owner, entity),
            Action::Unlock => {
                let consume = cx.eval_in_bool(3);
                cx.host.inventory_unlock_component(owner, entity, consume)
            }
            Action::Has => unreachable!("checked above"),
        };
        match result {
            Ok(()) => cx.next(),
            Err(error) => {
                log::warn!(
                    "{} owner #{owner}, target #{entity}: {error}",
                    self.kind_id()
                );
                cx.walk_to(1);
            }
        }
    }
}

pub(super) fn inventory_defs() -> Vec<Arc<dyn BgNodeDef>> {
    [
        Action::Add,
        Action::Remove,
        Action::Has,
        Action::Select,
        Action::Use,
        Action::Transfer,
        Action::Pickup,
        Action::Combine,
        Action::Unlock,
    ]
    .into_iter()
    .map(|action| Arc::new(InventoryCommand { action }) as Arc<dyn BgNodeDef>)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_nodes_registered_with_serial_world_access_and_error_paths() {
        let registry = super::super::bg_registry();
        for (kind, input_count, output_count) in [
            ("inventory-add", 3, 2),
            ("inventory-remove", 3, 2),
            ("inventory-has", 3, 3),
            ("inventory-select", 3, 2),
            ("inventory-use", 4, 2),
            ("inventory-transfer", 4, 2),
            ("inventory-pickup", 3, 2),
            ("inventory-combine", 3, 2),
            ("inventory-unlock", 4, 2),
        ] {
            let def = registry
                .get(kind)
                .unwrap_or_else(|| panic!("missing {kind}"));
            assert_eq!(def.category(), BgNodeCategory::Actions);
            assert!(def.access().main_thread_only, "{kind}");
            assert!(def.access().barrier, "{kind}");
            assert_eq!(def.outputs().len(), output_count, "{kind}");
            assert_eq!(def.inputs().len(), input_count, "{kind}");
        }
    }
}
