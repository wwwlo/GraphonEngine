//! Sparse regional economy, conserved cargo and explicit source/sink ledger.
use crate::{AssetUid, NavigationGraph, RegionId, SimulationTick, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Market {
    pub region: RegionId,
    pub stock: BTreeMap<AssetUid, u64>,
    pub capacity: BTreeMap<AssetUid, u64>,
    pub production: BTreeMap<AssetUid, u64>,
    pub consumption: BTreeMap<AssetUid, u64>,
    pub base_price: BTreeMap<AssetUid, u64>,
    pub min_price: u64,
    pub max_price: u64,
    pub last_tick: SimulationTick,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplyRoute {
    pub from: RegionId,
    pub to: RegionId,
    pub cargo: AssetUid,
    pub max_per_delivery: u64,
    pub travel_ticks: u64,
    pub agent_class: u8,
}
/// Conversion tracks explicit input/output quantities; unlike production,
/// recipes cannot create output without consuming their required inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessingRecipe {
    pub region: RegionId,
    pub inputs: BTreeMap<AssetUid, u64>,
    pub outputs: BTreeMap<AssetUid, u64>,
    pub max_batches_per_interval: u64,
}
impl ProcessingRecipe {
    pub fn valid(&self) -> bool {
        self.max_batches_per_interval > 0
            && !self.inputs.is_empty()
            && !self.outputs.is_empty()
            && self
                .inputs
                .values()
                .chain(self.outputs.values())
                .all(|n| *n > 0)
            && self
                .inputs
                .keys()
                .all(|asset| !self.outputs.contains_key(asset))
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shipment {
    pub id: u64,
    pub from: RegionId,
    pub to: RegionId,
    pub cargo: AssetUid,
    pub quantity: u64,
    pub arrival: SimulationTick,
    pub class: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EconomicTaskKind {
    Find,
    Purchase,
    Deliver,
    Escort,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EconomicTask {
    pub id: TaskId,
    pub region: RegionId,
    pub item: AssetUid,
    pub missing: u64,
    pub kind: EconomicTaskKind,
    pub raised: SimulationTick,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EconomicLedger {
    pub production: BTreeMap<AssetUid, u64>,
    pub consumption: BTreeMap<AssetUid, u64>,
    pub losses: BTreeMap<AssetUid, u64>,
    #[serde(default)]
    pub transformed_in: BTreeMap<AssetUid, u64>,
    #[serde(default)]
    pub transformed_out: BTreeMap<AssetUid, u64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EconomyCheckpoint {
    pub interval_ticks: u64,
    pub markets: Vec<Market>,
    pub routes: Vec<SupplyRoute>,
    #[serde(default)]
    pub recipes: Vec<ProcessingRecipe>,
    pub shipments: Vec<Shipment>,
    pub tasks: Vec<EconomicTask>,
    pub next_shipment: u64,
    pub next_task: u64,
    pub ledger: EconomicLedger,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EconomyError {
    Duplicate,
    Invalid,
    Missing,
    Insufficient,
    Full,
    Overflow,
}
#[derive(Default)]
pub struct EconomySystem {
    interval_ticks: u64,
    markets: BTreeMap<RegionId, Market>,
    routes: Vec<SupplyRoute>,
    recipes: Vec<ProcessingRecipe>,
    shipments: BTreeMap<u64, Shipment>,
    tasks: BTreeMap<(RegionId, AssetUid), EconomicTask>,
    next_shipment: u64,
    next_task: u64,
    ledger: EconomicLedger,
}
impl EconomySystem {
    pub fn new(interval_ticks: u64) -> Result<Self, EconomyError> {
        if interval_ticks == 0 {
            return Err(EconomyError::Invalid);
        }
        Ok(Self {
            interval_ticks,
            next_shipment: 1,
            next_task: 1,
            ..Self::default()
        })
    }
    pub fn market(&self, region: RegionId) -> Option<&Market> {
        self.markets.get(&region)
    }
    pub fn markets(&self) -> impl Iterator<Item = &Market> {
        self.markets.values()
    }
    pub fn shipments(&self) -> impl Iterator<Item = &Shipment> {
        self.shipments.values()
    }
    pub fn tasks(&self) -> impl Iterator<Item = &EconomicTask> {
        self.tasks.values()
    }
    pub fn ledger(&self) -> &EconomicLedger {
        &self.ledger
    }
    pub fn define_market(&mut self, market: Market) -> Result<(), EconomyError> {
        if self.markets.contains_key(&market.region) {
            return Err(EconomyError::Duplicate);
        }
        if market.min_price > market.max_price
            || market
                .capacity
                .iter()
                .any(|(asset, cap)| market.stock.get(asset).copied().unwrap_or(0) > *cap)
            || market
                .stock
                .iter()
                .any(|(asset, qty)| *qty > market.capacity.get(asset).copied().unwrap_or(0))
            || market
                .production
                .keys()
                .chain(market.consumption.keys())
                .chain(market.base_price.keys())
                .any(|id| !market.capacity.contains_key(id))
        {
            return Err(EconomyError::Invalid);
        }
        self.markets.insert(market.region, market);
        Ok(())
    }
    pub fn define_route(&mut self, route: SupplyRoute) -> Result<(), EconomyError> {
        if route.from == route.to
            || route.travel_ticks == 0
            || route.max_per_delivery == 0
            || route.agent_class >= 64
            || self.routes.contains(&route)
        {
            return Err(EconomyError::Invalid);
        }
        if !self.markets.contains_key(&route.from) || !self.markets.contains_key(&route.to) {
            return Err(EconomyError::Missing);
        }
        self.routes.push(route);
        self.routes.sort_by_key(|r| (r.to, r.from, r.cargo));
        Ok(())
    }
    pub fn define_recipe(&mut self, recipe: ProcessingRecipe) -> Result<(), EconomyError> {
        if !recipe.valid() || self.recipes.contains(&recipe) {
            return Err(EconomyError::Invalid);
        }
        let market = self.market(recipe.region).ok_or(EconomyError::Missing)?;
        if recipe
            .inputs
            .keys()
            .chain(recipe.outputs.keys())
            .any(|i| !market.capacity.contains_key(i))
        {
            return Err(EconomyError::Invalid);
        }
        self.recipes.push(recipe);
        self.recipes
            .sort_by_key(|r| (r.region, r.inputs.keys().next().copied()));
        Ok(())
    }
    fn process_recipe(
        &mut self,
        recipe: &ProcessingRecipe,
        periods: u64,
    ) -> Result<(), EconomyError> {
        let market = self.market(recipe.region).ok_or(EconomyError::Missing)?;
        let mut batches = recipe.max_batches_per_interval.saturating_mul(periods);
        for (&item, &qty) in &recipe.inputs {
            batches = batches.min(market.stock.get(&item).copied().unwrap_or(0) / qty);
        }
        for (&item, &qty) in &recipe.outputs {
            let cap = market
                .capacity
                .get(&item)
                .copied()
                .ok_or(EconomyError::Missing)?;
            let stock = market.stock.get(&item).copied().unwrap_or(0);
            batches = batches.min(cap.saturating_sub(stock) / qty);
        }
        if batches == 0 {
            return Ok(());
        }
        let input: Vec<_> = recipe
            .inputs
            .iter()
            .map(|(i, q)| (*i, q.saturating_mul(batches)))
            .collect();
        let output: Vec<_> = recipe
            .outputs
            .iter()
            .map(|(i, q)| (*i, q.saturating_mul(batches)))
            .collect();
        for (item, qty) in &input {
            let old = self.ledger.transformed_in.get(item).copied().unwrap_or(0);
            old.checked_add(*qty).ok_or(EconomyError::Overflow)?;
        }
        for (item, qty) in &output {
            let old = self.ledger.transformed_out.get(item).copied().unwrap_or(0);
            old.checked_add(*qty).ok_or(EconomyError::Overflow)?;
        }
        let market = self.markets.get_mut(&recipe.region).unwrap();
        for (item, qty) in input {
            *market.stock.get_mut(&item).expect("preflight recipe") -= qty;
            *self.ledger.transformed_in.entry(item).or_default() += qty;
        }
        for (item, qty) in output {
            *market.stock.entry(item).or_default() += qty;
            *self.ledger.transformed_out.entry(item).or_default() += qty;
        }
        Ok(())
    }
    pub fn price(&self, region: RegionId, item: AssetUid) -> Option<u64> {
        let market = self.market(region)?;
        let base = *market.base_price.get(&item)?;
        let capacity = market.capacity.get(&item).copied().unwrap_or(0);
        let stock = market.stock.get(&item).copied().unwrap_or(0);
        if capacity == 0 {
            return Some(market.max_price);
        }
        // Price doubles at total scarcity and halves at full stock.
        let multiplier = 200u128.saturating_sub((stock as u128 * 150) / capacity as u128);
        Some(((base as u128).saturating_mul(multiplier) / 100).min(u64::MAX as u128) as u64)
            .map(|p| p.clamp(market.min_price, market.max_price))
    }
    pub fn consume(
        &mut self,
        region: RegionId,
        item: AssetUid,
        quantity: u64,
    ) -> Result<(), EconomyError> {
        let m = self.markets.get_mut(&region).ok_or(EconomyError::Missing)?;
        let stock = m.stock.get_mut(&item).ok_or(EconomyError::Missing)?;
        if *stock < quantity {
            return Err(EconomyError::Insufficient);
        }
        let total = self
            .ledger
            .consumption
            .get(&item)
            .copied()
            .unwrap_or(0)
            .checked_add(quantity)
            .ok_or(EconomyError::Overflow)?;
        *stock -= quantity;
        self.ledger.consumption.insert(item, total);
        Ok(())
    }
    /// Explicit stock source, separate from conserved shipments.
    pub fn produce(
        &mut self,
        region: RegionId,
        item: AssetUid,
        quantity: u64,
    ) -> Result<u64, EconomyError> {
        let market = self.markets.get_mut(&region).ok_or(EconomyError::Missing)?;
        let cap = market
            .capacity
            .get(&item)
            .copied()
            .ok_or(EconomyError::Missing)?;
        let stock = market.stock.entry(item).or_default();
        let added = quantity.min(cap.saturating_sub(*stock));
        let total = self
            .ledger
            .production
            .get(&item)
            .copied()
            .unwrap_or(0)
            .checked_add(added)
            .ok_or(EconomyError::Overflow)?;
        *stock += added;
        self.ledger.production.insert(item, total);
        Ok(added)
    }
    /// Advance analytically by completed strategic intervals rather than
    /// iterating every simulated second of an unloaded region.
    pub fn tick(
        &mut self,
        now: SimulationTick,
        navigation: &mut NavigationGraph,
        max_dispatch: usize,
    ) -> Result<Vec<EconomicTask>, EconomyError> {
        let ids: Vec<_> = self.markets.keys().copied().collect();
        for region in ids {
            let m = self.markets.get(&region).ok_or(EconomyError::Missing)?;
            if now < m.last_tick {
                return Err(EconomyError::Invalid);
            }
            let intervals = (now.get() - m.last_tick.get()) / self.interval_ticks;
            if intervals == 0 {
                continue;
            }
            let productions: Vec<_> = m.production.iter().map(|(i, q)| (*i, *q)).collect();
            let consumptions: Vec<_> = m.consumption.iter().map(|(i, q)| (*i, *q)).collect();
            let recipes: Vec<_> = self
                .recipes
                .iter()
                .filter(|r| r.region == region)
                .cloned()
                .collect();
            // Count explicit source/sink volume, including elapsed sparse time.
            for (item, rate) in productions {
                self.produce(region, item, rate.saturating_mul(intervals))?;
            }
            for recipe in &recipes {
                self.process_recipe(recipe, intervals)?;
            }
            for (item, rate) in consumptions {
                let have = self
                    .market(region)
                    .and_then(|m| m.stock.get(&item))
                    .copied()
                    .unwrap_or(0);
                self.consume(region, item, have.min(rate.saturating_mul(intervals)))?;
            }
            let m = self.markets.get_mut(&region).unwrap();
            m.last_tick = SimulationTick::new(
                m.last_tick
                    .get()
                    .saturating_add(intervals.saturating_mul(self.interval_ticks)),
            );
        }
        // Cargo is not created on arrival; it was removed from the origin
        // at dispatch. Route closure defers delivery without losing cargo.
        let arrivals: Vec<_> = self
            .shipments
            .values()
            .filter(|s| s.arrival <= now)
            .cloned()
            .collect();
        for cargo in arrivals {
            if navigation
                .route(cargo.from, cargo.to, cargo.class, 0)
                .is_err()
            {
                continue;
            }
            let m = self
                .markets
                .get_mut(&cargo.to)
                .ok_or(EconomyError::Missing)?;
            let capacity = m
                .capacity
                .get(&cargo.cargo)
                .copied()
                .ok_or(EconomyError::Missing)?;
            let stock = m.stock.entry(cargo.cargo).or_default();
            if cargo.quantity > capacity.saturating_sub(*stock) {
                continue;
            }
            *stock += cargo.quantity;
            self.shipments.remove(&cargo.id);
        }
        let mut outstanding = BTreeMap::<(RegionId, AssetUid), u64>::new();
        for shipment in self.shipments.values() {
            *outstanding
                .entry((shipment.to, shipment.cargo))
                .or_default() += shipment.quantity;
        }
        let mut dispatched = 0usize;
        for route in &self.routes {
            if dispatched >= max_dispatch {
                break;
            }
            if navigation
                .route(route.from, route.to, route.agent_class, 0)
                .is_err()
            {
                continue;
            }
            let destination = self.markets.get(&route.to).ok_or(EconomyError::Missing)?;
            let target = destination.capacity.get(&route.cargo).copied().unwrap_or(0);
            let stock = destination.stock.get(&route.cargo).copied().unwrap_or(0);
            let in_transit = outstanding
                .get(&(route.to, route.cargo))
                .copied()
                .unwrap_or(0);
            let missing = target.saturating_sub(stock).saturating_sub(in_transit);
            let available = self
                .markets
                .get(&route.from)
                .and_then(|m| m.stock.get(&route.cargo))
                .copied()
                .unwrap_or(0);
            let quantity = missing.min(available).min(route.max_per_delivery);
            if quantity == 0 {
                continue;
            }
            let arrival = now
                .get()
                .checked_add(route.travel_ticks)
                .ok_or(EconomyError::Overflow)?;
            let id = self.next_shipment;
            let next = id.checked_add(1).ok_or(EconomyError::Overflow)?;
            let source = self.markets.get_mut(&route.from).unwrap();
            *source.stock.get_mut(&route.cargo).unwrap() -= quantity;
            self.shipments.insert(
                id,
                Shipment {
                    id,
                    from: route.from,
                    to: route.to,
                    cargo: route.cargo,
                    quantity,
                    arrival: SimulationTick::new(arrival),
                    class: route.agent_class,
                },
            );
            self.next_shipment = next;
            *outstanding.entry((route.to, route.cargo)).or_default() += quantity;
            dispatched += 1;
        }
        let mut active = BTreeSet::new();
        let mut raised = Vec::new();
        for m in self.markets.values() {
            for (item, demand) in &m.consumption {
                let target = demand.saturating_mul(2);
                let current = m.stock.get(item).copied().unwrap_or(0);
                let inbound = outstanding.get(&(m.region, *item)).copied().unwrap_or(0);
                let missing = target.saturating_sub(current.saturating_add(inbound));
                if missing == 0 {
                    continue;
                }
                let key = (m.region, *item);
                active.insert(key);
                if let Some(task) = self.tasks.get_mut(&key) {
                    task.missing = missing;
                } else {
                    let id = TaskId::new(self.next_task).map_err(|_| EconomyError::Overflow)?;
                    self.next_task = self
                        .next_task
                        .checked_add(1)
                        .ok_or(EconomyError::Overflow)?;
                    let kind = if inbound > 0 {
                        EconomicTaskKind::Escort
                    } else if self
                        .routes
                        .iter()
                        .any(|r| r.to == m.region && r.cargo == *item)
                    {
                        EconomicTaskKind::Deliver
                    } else if self.markets.values().any(|other| {
                        other.region != m.region && other.stock.get(item).copied().unwrap_or(0) > 0
                    }) {
                        EconomicTaskKind::Purchase
                    } else {
                        EconomicTaskKind::Find
                    };
                    let task = EconomicTask {
                        id,
                        region: m.region,
                        item: *item,
                        missing,
                        kind,
                        raised: now,
                    };
                    self.tasks.insert(key, task.clone());
                    raised.push(task);
                }
            }
        }
        self.tasks.retain(|key, _| active.contains(key));
        Ok(raised)
    }
    pub fn checkpoint(&self) -> EconomyCheckpoint {
        EconomyCheckpoint {
            interval_ticks: self.interval_ticks,
            markets: self.markets.values().cloned().collect(),
            routes: self.routes.clone(),
            recipes: self.recipes.clone(),
            shipments: self.shipments.values().cloned().collect(),
            tasks: self.tasks.values().cloned().collect(),
            next_shipment: self.next_shipment,
            next_task: self.next_task,
            ledger: self.ledger.clone(),
        }
    }
    pub fn restore(saved: EconomyCheckpoint, now: SimulationTick) -> Result<Self, EconomyError> {
        let mut economy = Self::new(saved.interval_ticks)?;
        for market in saved.markets {
            if market.last_tick > now {
                return Err(EconomyError::Invalid);
            }
            economy.define_market(market)?;
        }
        for route in saved.routes {
            economy.define_route(route)?;
        }
        for recipe in saved.recipes {
            economy.define_recipe(recipe)?;
        }
        for shipment in saved.shipments {
            if shipment.id == 0
                || shipment.id >= saved.next_shipment
                || shipment.quantity == 0
                || !economy.markets.contains_key(&shipment.from)
                || !economy.markets.contains_key(&shipment.to)
                || economy.shipments.insert(shipment.id, shipment).is_some()
            {
                return Err(EconomyError::Invalid);
            }
        }
        for task in saved.tasks {
            if task.id.get() >= saved.next_task
                || !economy.markets.contains_key(&task.region)
                || economy
                    .tasks
                    .insert((task.region, task.item), task)
                    .is_some()
            {
                return Err(EconomyError::Invalid);
            }
        }
        economy.ledger = saved.ledger;
        economy.next_shipment = saved.next_shipment;
        economy.next_task = saved.next_task;
        Ok(economy)
    }
}
