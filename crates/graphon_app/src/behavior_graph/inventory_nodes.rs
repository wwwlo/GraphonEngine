//! Data-driven inventory commands for author-authored Escape Room graphs.
//! Item identities, combinations, and lock requirements come exclusively
//! from the target entity's registered gameplay component schema.

use graphon_behavior::{
    data_in, exec_port, BgNode, BgNodeAccess, BgNodeCategory, BgNodeDef, BgPort, BgValue, ExecCx,
    EXEC_IN, EXEC_NEXT,
};
use std::sync::Arc;

const PAIR_INPUTS: &[BgPort] = &[
    EXEC_IN,
    data_in("Владелец инвентаря", BgValue::Entity(0)),
    data_in("Объект с компонентом", BgValue::Entity(0)),
];
const UNLOCK_INPUTS: &[BgPort] = &[
    EXEC_IN,
    data_in("Владелец инвентаря", BgValue::Entity(0)),
    data_in("Объект с Lock", BgValue::Entity(0)),
    data_in("Израсходовать ключ", BgValue::Bool(false)),
];
const OUTPUTS: &[BgPort] = &[EXEC_NEXT, exec_port("Ошибка")];

#[derive(Clone, Copy)]
enum Action {
    Pickup,
    Combine,
    Unlock,
}

struct InventoryCommand {
    action: Action,
}

impl BgNodeDef for InventoryCommand {
    fn kind_id(&self) -> &'static str {
        match self.action {
            Action::Pickup => "inventory-pickup",
            Action::Combine => "inventory-combine",
            Action::Unlock => "inventory-unlock",
        }
    }

    fn title(&self) -> &'static str {
        match self.action {
            Action::Pickup => "Инвентарь: подобрать",
            Action::Combine => "Инвентарь: комбинировать",
            Action::Unlock => "Инвентарь: открыть замок ключом",
        }
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn access(&self) -> BgNodeAccess {
        // Inventory mutations are transactional against the live World.
        BgNodeAccess::MAIN_THREAD
    }

    fn inputs(&self) -> &'static [BgPort] {
        match self.action {
            Action::Unlock => UNLOCK_INPUTS,
            _ => PAIR_INPUTS,
        }
    }

    fn outputs(&self) -> &'static [BgPort] {
        OUTPUTS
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
        let result = match self.action {
            Action::Pickup => cx.host.inventory_pickup_component(owner, entity),
            Action::Combine => cx.host.inventory_combine_component(owner, entity),
            Action::Unlock => {
                let consume = cx.eval_in_bool(3);
                cx.host.inventory_unlock_component(owner, entity, consume)
            }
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
    [Action::Pickup, Action::Combine, Action::Unlock]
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
        for kind in ["inventory-pickup", "inventory-combine", "inventory-unlock"] {
            let def = registry
                .get(kind)
                .unwrap_or_else(|| panic!("missing {kind}"));
            assert_eq!(def.category(), BgNodeCategory::Actions);
            assert!(def.access().main_thread_only, "{kind}");
            assert!(def.access().barrier, "{kind}");
            assert_eq!(def.outputs().len(), 2);
            assert_eq!(
                def.inputs().len(),
                if kind == "inventory-unlock" { 4 } else { 3 }
            );
        }
    }
}
