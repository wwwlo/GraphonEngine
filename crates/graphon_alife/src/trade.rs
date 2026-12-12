//! Transactional inventory, barter and money. AgentRegistry is the only
//! authoritative owner of inventory instances, including during online play.
use crate::{
    AgentId, AgentRegistry, AssetUid, ItemId, ItemInstanceId, RegistryError, SimulationTick,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemDefinition {
    pub id: ItemId,
    pub asset: AssetUid,
    pub unit_weight: u64,
    pub max_stack: u32,
    pub max_durability: u32,
    pub base_price: u64,
}
impl ItemDefinition {
    fn valid(&self) -> bool {
        self.max_stack > 0 && self.max_durability > 0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeLine {
    pub instance: ItemInstanceId,
    pub quantity: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeTerms {
    pub from: AgentId,
    pub to: AgentId,
    pub from_items: Vec<TradeLine>,
    pub to_items: Vec<TradeLine>,
    pub from_currency: u64,
    pub to_currency: u64,
    #[serde(default)]
    pub reservation_token: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryReservation {
    pub token: u64,
    pub owner: AgentId,
    pub item: ItemInstanceId,
    pub quantity: u32,
    pub expires: SimulationTick,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeReceipt {
    pub from: AgentId,
    pub to: AgentId,
    pub from_currency: u64,
    pub to_currency: u64,
    pub transferred: Vec<(ItemInstanceId, ItemInstanceId, u32)>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeCheckpoint {
    pub definitions: Vec<ItemDefinition>,
    pub wallets: BTreeMap<AgentId, u64>,
    pub weight_caps: BTreeMap<AgentId, u64>,
    pub durability: BTreeMap<ItemInstanceId, u32>,
    pub reservations: Vec<InventoryReservation>,
    pub next_item_instance: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TradeError {
    Invalid,
    Unknown,
    Capacity,
    Insufficient,
    Conflict,
    Stale,
    Overflow,
    Registry(RegistryError),
}
impl From<RegistryError> for TradeError {
    fn from(v: RegistryError) -> Self {
        Self::Registry(v)
    }
}
#[derive(Default)]
pub struct TradeSystem {
    definitions: BTreeMap<AssetUid, ItemDefinition>,
    wallets: BTreeMap<AgentId, u64>,
    weight_caps: BTreeMap<AgentId, u64>,
    durability: BTreeMap<ItemInstanceId, u32>,
    reservations: BTreeMap<ItemInstanceId, InventoryReservation>,
    next_item_instance: u64,
}
impl TradeSystem {
    pub fn define(&mut self, def: ItemDefinition) -> Result<(), TradeError> {
        if !def.valid()
            || self.definitions.contains_key(&def.asset)
            || self.definitions.values().any(|d| d.id == def.id)
        {
            return Err(TradeError::Invalid);
        }
        self.definitions.insert(def.asset, def);
        Ok(())
    }
    pub fn definition(&self, asset: AssetUid) -> Option<&ItemDefinition> {
        self.definitions.get(&asset)
    }
    pub fn definitions(&self) -> impl Iterator<Item = &ItemDefinition> {
        self.definitions.values()
    }
    pub fn balance(&self, agent: AgentId) -> u64 {
        self.wallets.get(&agent).copied().unwrap_or(0)
    }
    pub fn set_wallet(
        &mut self,
        agent: AgentId,
        value: u64,
        registry: &AgentRegistry,
    ) -> Result<(), TradeError> {
        if !registry.get(agent).is_some_and(|r| r.is_alive()) {
            return Err(TradeError::Unknown);
        }
        self.wallets.insert(agent, value);
        Ok(())
    }
    pub fn set_capacity(
        &mut self,
        agent: AgentId,
        max_weight: u64,
        registry: &AgentRegistry,
    ) -> Result<(), TradeError> {
        let r = registry.get(agent).ok_or(TradeError::Unknown)?;
        if self.weight(&r.inventory)? > max_weight {
            return Err(TradeError::Capacity);
        }
        self.weight_caps.insert(agent, max_weight);
        Ok(())
    }
    pub fn durability(&self, id: ItemInstanceId, asset: AssetUid) -> Option<u32> {
        self.definitions.get(&asset).map(|d| {
            self.durability
                .get(&id)
                .copied()
                .unwrap_or(d.max_durability)
        })
    }
    pub fn damage_item(
        &mut self,
        item: ItemInstanceId,
        asset: AssetUid,
        amount: u32,
        registry: &AgentRegistry,
    ) -> Result<u32, TradeError> {
        let def = self.definition(asset).ok_or(TradeError::Unknown)?;
        if registry.item_owner(item).is_none() && registry.loot_owner(item).is_none() {
            return Err(TradeError::Unknown);
        }
        let old = self
            .durability
            .get(&item)
            .copied()
            .unwrap_or(def.max_durability);
        let next = old.saturating_sub(amount);
        self.durability.insert(item, next);
        Ok(next)
    }
    fn weight(&self, items: &[crate::InventoryItem]) -> Result<u64, TradeError> {
        items.iter().try_fold(0u64, |acc, item| {
            let def = self.definition(item.asset).ok_or(TradeError::Unknown)?;
            if item.quantity == 0 || item.quantity > def.max_stack {
                return Err(TradeError::Invalid);
            }
            let weight = def
                .unit_weight
                .checked_mul(u64::from(item.quantity))
                .ok_or(TradeError::Overflow)?;
            acc.checked_add(weight).ok_or(TradeError::Overflow)
        })
    }
    fn check_weight(
        &self,
        agent: AgentId,
        items: &[crate::InventoryItem],
    ) -> Result<(), TradeError> {
        let weight = self.weight(items)?;
        if self
            .weight_caps
            .get(&agent)
            .is_some_and(|cap| weight > *cap)
        {
            return Err(TradeError::Capacity);
        }
        Ok(())
    }
    pub fn reserve(
        &mut self,
        owner: AgentId,
        line: TradeLine,
        now: SimulationTick,
        ttl: u64,
        token: u64,
        registry: &AgentRegistry,
    ) -> Result<InventoryReservation, TradeError> {
        if token == 0 || line.quantity == 0 || ttl == 0 {
            return Err(TradeError::Invalid);
        }
        let agent = registry.get(owner).ok_or(TradeError::Unknown)?;
        if !agent.is_alive() {
            return Err(TradeError::Unknown);
        }
        let item = agent
            .inventory
            .iter()
            .find(|i| i.id == line.instance)
            .ok_or(TradeError::Unknown)?;
        if item.quantity < line.quantity {
            return Err(TradeError::Insufficient);
        }
        if self
            .reservations
            .get(&line.instance)
            .is_some_and(|r| r.expires > now)
        {
            return Err(TradeError::Conflict);
        }
        let expires = SimulationTick::new(now.get().checked_add(ttl).ok_or(TradeError::Overflow)?);
        let lease = InventoryReservation {
            token,
            owner,
            item: line.instance,
            quantity: line.quantity,
            expires,
        };
        self.reservations.insert(line.instance, lease);
        Ok(lease)
    }
    pub fn cancel_reservation(
        &mut self,
        item: ItemInstanceId,
        token: u64,
    ) -> Result<(), TradeError> {
        if self
            .reservations
            .get(&item)
            .is_none_or(|r| r.token != token)
        {
            return Err(TradeError::Stale);
        }
        self.reservations.remove(&item);
        Ok(())
    }
    /// Reservations are logical and are never carried into a different LOD owner.
    pub fn release_agent(&mut self, id: AgentId) {
        self.reservations.retain(|_, r| r.owner != id);
    }
    pub fn expire(&mut self, now: SimulationTick, registry: &AgentRegistry) {
        self.reservations.retain(|_, r| {
            r.expires > now
                && registry.get(r.owner).is_some_and(|record| {
                    record.is_alive()
                        && record
                            .inventory
                            .iter()
                            .any(|item| item.id == r.item && item.quantity >= r.quantity)
                })
        });
    }
    fn mint(
        &self,
        registry: &AgentRegistry,
        used: &BTreeSet<ItemInstanceId>,
        next: &mut u64,
    ) -> Result<ItemInstanceId, TradeError> {
        loop {
            let id = ItemInstanceId::new(*next).map_err(|_| TradeError::Overflow)?;
            *next = next.checked_add(1).ok_or(TradeError::Overflow)?;
            if !used.contains(&id)
                && registry.item_owner(id).is_none()
                && registry.loot_owner(id).is_none()
                && !self.durability.contains_key(&id)
            {
                return Ok(id);
            }
        }
    }
    fn move_lines(
        &self,
        registry: &AgentRegistry,
        owner: AgentId,
        lines: &[TradeLine],
        src: &mut Vec<crate::InventoryItem>,
        dst: &mut Vec<crate::InventoryItem>,
        used: &mut BTreeSet<ItemInstanceId>,
        next_id: &mut u64,
        minted: &mut BTreeMap<ItemInstanceId, (ItemInstanceId, u32)>,
        transfers: &mut Vec<(ItemInstanceId, ItemInstanceId, u32)>,
        now: SimulationTick,
        token: Option<u64>,
    ) -> Result<(), TradeError> {
        let mut seen = BTreeSet::new();
        for line in lines {
            if line.quantity == 0 || !seen.insert(line.instance) {
                return Err(TradeError::Invalid);
            }
            if self.reservations.get(&line.instance).is_some_and(|r| {
                r.expires > now
                    && (r.owner != owner || Some(r.token) != token || r.quantity < line.quantity)
            }) {
                return Err(TradeError::Conflict);
            }
            let index = src
                .iter()
                .position(|i| i.id == line.instance)
                .ok_or(TradeError::Unknown)?;
            if src[index].quantity < line.quantity {
                return Err(TradeError::Insufficient);
            }
            let mut moved = src[index].clone();
            if moved.quantity == line.quantity {
                src.remove(index);
            } else {
                src[index].quantity -= line.quantity;
                moved.quantity = line.quantity;
                let old = moved.id;
                moved.id = self.mint(registry, used, next_id)?;
                used.insert(moved.id);
                minted.insert(
                    moved.id,
                    (
                        old,
                        self.durability(old, moved.asset)
                            .ok_or(TradeError::Unknown)?,
                    ),
                );
            }
            transfers.push((line.instance, moved.id, line.quantity));
            dst.push(moved);
        }
        Ok(())
    }
    /// All preconditions are checked against both original revisions.
    /// No wallet or reserve mutations occur until the registry atomic swap
    /// succeeds. Split stacks receive fresh never-reused instance identities.
    pub fn exchange(
        &mut self,
        terms: TradeTerms,
        now: SimulationTick,
        registry: &mut AgentRegistry,
    ) -> Result<TradeReceipt, TradeError> {
        if terms.from == terms.to
            || (terms.from_items.is_empty()
                && terms.to_items.is_empty()
                && terms.from_currency == 0
                && terms.to_currency == 0)
        {
            return Err(TradeError::Invalid);
        }
        let from = registry
            .get(terms.from)
            .cloned()
            .ok_or(TradeError::Unknown)?;
        let to = registry.get(terms.to).cloned().ok_or(TradeError::Unknown)?;
        if !from.is_alive() || !to.is_alive() {
            return Err(TradeError::Unknown);
        }
        let new_from_wallet = self
            .balance(from.id)
            .checked_sub(terms.from_currency)
            .ok_or(TradeError::Insufficient)?
            .checked_add(terms.to_currency)
            .ok_or(TradeError::Overflow)?;
        let new_to_wallet = self
            .balance(to.id)
            .checked_sub(terms.to_currency)
            .ok_or(TradeError::Insufficient)?
            .checked_add(terms.from_currency)
            .ok_or(TradeError::Overflow)?;
        let mut a = from.inventory.clone();
        let mut b = to.inventory.clone();
        let mut used = BTreeSet::new();
        used.extend(a.iter().chain(&b).map(|i| i.id));
        let mut next_id = self.next_item_instance.max(1);
        let mut minted = BTreeMap::<ItemInstanceId, (ItemInstanceId, u32)>::new();
        let mut transfers = Vec::new();
        self.move_lines(
            registry,
            from.id,
            &terms.from_items,
            &mut a,
            &mut b,
            &mut used,
            &mut next_id,
            &mut minted,
            &mut transfers,
            now,
            terms.reservation_token,
        )?;
        self.move_lines(
            registry,
            to.id,
            &terms.to_items,
            &mut b,
            &mut a,
            &mut used,
            &mut next_id,
            &mut minted,
            &mut transfers,
            now,
            terms.reservation_token,
        )?;
        self.check_weight(from.id, &a)?;
        self.check_weight(to.id, &b)?;
        registry.replace_two_inventories(from.id, from.revision, a, to.id, to.revision, b)?;
        self.wallets.insert(from.id, new_from_wallet);
        self.wallets.insert(to.id, new_to_wallet);
        self.next_item_instance = next_id;
        for (id, (_, durability)) in minted {
            self.durability.insert(id, durability);
        }
        for (source, _, _) in &transfers {
            self.reservations.remove(source);
        }
        Ok(TradeReceipt {
            from: from.id,
            to: to.id,
            from_currency: terms.from_currency,
            to_currency: terms.to_currency,
            transferred: transfers,
        })
    }
    pub fn buy(
        &mut self,
        buyer: AgentId,
        seller: AgentId,
        line: TradeLine,
        price: u64,
        now: SimulationTick,
        registry: &mut AgentRegistry,
    ) -> Result<TradeReceipt, TradeError> {
        self.exchange(
            TradeTerms {
                from: seller,
                to: buyer,
                from_items: vec![line],
                to_items: Vec::new(),
                from_currency: 0,
                to_currency: price,
                reservation_token: None,
            },
            now,
            registry,
        )
    }
    pub fn checkpoint(&self) -> TradeCheckpoint {
        TradeCheckpoint {
            definitions: self.definitions.values().cloned().collect(),
            wallets: self.wallets.clone(),
            weight_caps: self.weight_caps.clone(),
            durability: self.durability.clone(),
            reservations: self.reservations.values().copied().collect(),
            next_item_instance: self.next_item_instance,
        }
    }
    pub fn restore(
        saved: TradeCheckpoint,
        registry: &AgentRegistry,
        now: SimulationTick,
    ) -> Result<Self, TradeError> {
        let mut system = Self::default();
        for def in saved.definitions {
            system.define(def)?;
        }
        if saved
            .wallets
            .keys()
            .chain(saved.weight_caps.keys())
            .any(|id| registry.get(*id).is_none())
        {
            return Err(TradeError::Unknown);
        }
        system.wallets = saved.wallets;
        system.weight_caps = saved.weight_caps;
        system.durability = saved.durability;
        system.next_item_instance = saved.next_item_instance;
        for lease in saved.reservations {
            if lease.token == 0
                || lease.quantity == 0
                || lease.expires <= now
                || !registry.get(lease.owner).is_some_and(|r| {
                    r.is_alive()
                        && r.inventory
                            .iter()
                            .any(|i| i.id == lease.item && i.quantity >= lease.quantity)
                })
                || system.reservations.insert(lease.item, lease).is_some()
            {
                return Err(TradeError::Invalid);
            }
        }
        for r in registry.records().filter(|r| r.is_alive()) {
            if system.weight_caps.contains_key(&r.id) {
                system.check_weight(r.id, &r.inventory)?;
            }
        }
        Ok(system)
    }
}
