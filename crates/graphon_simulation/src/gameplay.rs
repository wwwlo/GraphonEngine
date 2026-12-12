use crate::{AssetUid, ItemInstanceId, SmartObjectId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
/// A slot within an authored object; the object/slot definition is resolved
/// by the future Smart Object adapter, not by a transient World entity ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClaimKey {
    pub object: SmartObjectId,
    pub slot: u32,
}

/// Minimal authoritative inventory payload. Transfers/economy build on this
/// without copying item ownership into transient entity representations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryItem {
    pub id: ItemInstanceId,
    pub asset: AssetUid,
    pub quantity: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentIntent {
    pub action: AssetUid,
    pub cursor: u32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HealthState {
    current: f32,
    maximum: f32,
}
impl HealthState {
    pub fn new(current: f32, maximum: f32) -> Option<Self> {
        (current.is_finite()
            && maximum.is_finite()
            && maximum > 0.0
            && current >= 0.0
            && current <= maximum)
            .then_some(Self { current, maximum })
    }
    pub fn permille(self) -> u16 {
        ((self.current / self.maximum) * 1000.0).clamp(0.0, 1000.0) as u16
    }
}
pub fn valid_inventory(items: &[InventoryItem]) -> bool {
    let mut ids = BTreeSet::new();
    items.iter().all(|i| i.quantity > 0 && ids.insert(i.id))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_health_and_duplicate_items() {
        assert_eq!(HealthState::new(25.0, 100.0).unwrap().permille(), 250);
        assert!(HealthState::new(f32::NAN, 100.0).is_none());
        assert!(HealthState::new(101.0, 100.0).is_none());
        assert!(HealthState::new(0.0, 0.0).is_none());
        let item = InventoryItem {
            id: ItemInstanceId::new(1).unwrap(),
            asset: AssetUid::new(1).unwrap(),
            quantity: 1,
        };
        assert!(valid_inventory(&[item.clone()]));
        assert!(!valid_inventory(&[item.clone(), item]));
    }
}
