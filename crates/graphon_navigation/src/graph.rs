use graphon_simulation::{
    AssetUid, PersistentEntityId as AgentId, PortalId, RegionId, SimulationTick,
};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationError {
    Duplicate,
    MissingRegion,
    InvalidEdge,
    Unreachable,
    Overflow,
    InvalidRoute,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationDiagnostics {
    pub revision: u64,
    pub class: u8,
    pub disconnected: Vec<(RegionId, RegionId)>,
    pub blocked_portals: Vec<PortalId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionDefinition {
    pub id: RegionId,
    pub scene: AssetUid,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Portal {
    pub id: PortalId,
    pub from: RegionId,
    pub to: RegionId,
    pub exit: [f32; 3],
    pub entry: [f32; 3],
    pub travel_ticks: u64,
    pub allowed_classes: u64,
    pub danger_cost: u32,
    pub open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LocalAnchor {
    Entry(PortalId),
    Exit(PortalId),
}

/// Baked polyline on the region NavMesh. The first and last points are
/// the snapped endpoints. Length and duration are separate from portal travel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalPath {
    pub points: Vec<[f32; 3]>,
    pub travel_ticks: u64,
}
impl LocalPath {
    pub fn valid(&self) -> bool {
        !self.points.is_empty()
            && self.points.iter().flatten().all(|v| v.is_finite())
            && self.travel_ticks <= u64::MAX / 1000
            && (self.travel_ticks != 0 || self.points.windows(2).all(|p| p[0] == p[1]))
    }
    pub fn position_at(&self, units: u64) -> [f32; 3] {
        let last = *self.points.last().expect("validated local path");
        let total_units = self.travel_ticks * 1000;
        if total_units == 0 || units >= total_units {
            return last;
        }
        fn length(a: [f32; 3], b: [f32; 3]) -> f64 {
            a.iter()
                .zip(b)
                .map(|(x, y)| (f64::from(*x) - f64::from(y)).powi(2))
                .sum::<f64>()
                .sqrt()
        }
        let total = self
            .points
            .windows(2)
            .map(|p| length(p[0], p[1]))
            .sum::<f64>();
        let mut distance = total * (units as f64 / total_units as f64);
        for p in self.points.windows(2) {
            let len = length(p[0], p[1]);
            if len > 0. && distance <= len {
                let t = distance / len;
                return std::array::from_fn(|i| {
                    (f64::from(p[0][i]) + (f64::from(p[1][i]) - f64::from(p[0][i])) * t) as f32
                });
            }
            distance -= len;
        }
        last
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalNavLink {
    pub from: LocalAnchor,
    pub to: PortalId,
    pub path: LocalPath,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionNavBake {
    pub region: RegionId,
    pub links: Vec<LocalNavLink>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Route {
    pub start: RegionId,
    pub destination: RegionId,
    pub portals: Vec<PortalId>,
    pub revision: u64,
    pub cost: u64,
    #[serde(default)]
    pub local_paths: Vec<Option<LocalPath>>,
}

#[derive(Clone, Debug, Default)]
pub struct NavigationGraph {
    regions: BTreeMap<RegionId, RegionDefinition>,
    portals: BTreeMap<PortalId, Portal>,
    outgoing: BTreeMap<RegionId, BTreeSet<PortalId>>,
    revision: u64,
    local: BTreeMap<RegionId, BTreeMap<(LocalAnchor, PortalId), LocalPath>>,
    cache: BTreeMap<(RegionId, RegionId, u8, u32), Route>,
}

impl NavigationGraph {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn restore_revision(&mut self, revision: u64) -> Result<(), NavigationError> {
        if revision < self.revision {
            return Err(NavigationError::InvalidRoute);
        }
        self.revision = revision;
        self.cache.clear();
        Ok(())
    }
    pub fn regions(&self) -> impl Iterator<Item = &RegionDefinition> {
        self.regions.values()
    }
    pub fn portals(&self) -> impl Iterator<Item = &Portal> {
        self.portals.values()
    }
    pub fn from_definitions(
        regions: Vec<RegionDefinition>,
        portals: Vec<Portal>,
    ) -> Result<Self, NavigationError> {
        let mut graph = Self::default();
        for r in regions {
            graph.add_region(r)?;
        }
        for p in portals {
            graph.add_portal(p)?;
        }
        Ok(graph)
    }
    pub fn region(&self, id: RegionId) -> Option<&RegionDefinition> {
        self.regions.get(&id)
    }
    pub fn portal(&self, id: PortalId) -> Option<&Portal> {
        self.portals.get(&id)
    }
    pub fn diagnostics(&self, class: u8) -> Result<NavigationDiagnostics, NavigationError> {
        if class >= 64 {
            return Err(NavigationError::InvalidEdge);
        }
        let regions: Vec<_> = self.regions.keys().copied().collect();
        let mut disconnected = Vec::new();
        for start in &regions {
            for destination in &regions {
                if start == destination {
                    continue;
                }
                match self.route_internal(*start, *destination, class, 0, None, None) {
                    Ok(_) => {}
                    Err(NavigationError::Unreachable) => disconnected.push((*start, *destination)),
                    Err(e) => return Err(e),
                }
            }
        }
        let blocked_portals = self
            .portals
            .values()
            .filter(|p| !Self::allowed(p, class))
            .map(|p| p.id)
            .collect();
        Ok(NavigationDiagnostics {
            revision: self.revision,
            class,
            disconnected,
            blocked_portals,
        })
    }
    fn changed(&mut self) -> Result<(), NavigationError> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(NavigationError::Overflow)?;
        self.cache.clear();
        Ok(())
    }
    pub fn add_region(&mut self, region: RegionDefinition) -> Result<(), NavigationError> {
        if self.regions.contains_key(&region.id) {
            return Err(NavigationError::Duplicate);
        }
        self.changed()?;
        self.regions.insert(region.id, region);
        Ok(())
    }
    pub fn add_portal(&mut self, portal: Portal) -> Result<(), NavigationError> {
        if self.portals.contains_key(&portal.id) {
            return Err(NavigationError::Duplicate);
        }
        if !self.regions.contains_key(&portal.from) || !self.regions.contains_key(&portal.to) {
            return Err(NavigationError::MissingRegion);
        }
        if portal.from == portal.to
            || portal.travel_ticks == 0
            || portal.travel_ticks > u64::MAX / 1000
            || portal.allowed_classes == 0
            || portal
                .exit
                .iter()
                .chain(portal.entry.iter())
                .any(|x| !x.is_finite())
        {
            return Err(NavigationError::InvalidEdge);
        }
        self.changed()?;
        self.outgoing
            .entry(portal.from)
            .or_default()
            .insert(portal.id);
        self.portals.insert(portal.id, portal);
        Ok(())
    }
    pub fn set_open(&mut self, id: PortalId, open: bool) -> Result<(), NavigationError> {
        let old = self
            .portals
            .get(&id)
            .ok_or(NavigationError::InvalidEdge)?
            .open;
        if old != open {
            self.changed()?;
            self.portals.get_mut(&id).unwrap().open = open;
        }
        Ok(())
    }
    pub fn bakes(&self) -> Vec<RegionNavBake> {
        self.local
            .iter()
            .map(|(region, links)| RegionNavBake {
                region: *region,
                links: links
                    .iter()
                    .map(|((from, to), path)| LocalNavLink {
                        from: *from,
                        to: *to,
                        path: path.clone(),
                    })
                    .collect(),
            })
            .collect()
    }
    pub fn set_bake(&mut self, bake: RegionNavBake) -> Result<(), NavigationError> {
        if self.region(bake.region).is_none() {
            return Err(NavigationError::MissingRegion);
        }
        let mut links = BTreeMap::new();
        for link in bake.links {
            let (region, position) = self
                .anchor_position(link.from)
                .ok_or(NavigationError::InvalidEdge)?;
            let target = self.portal(link.to).ok_or(NavigationError::InvalidEdge)?;
            fn near(a: [f32; 3], b: [f32; 3]) -> bool {
                a.iter()
                    .zip(b)
                    .map(|(x, y)| (f64::from(*x) - f64::from(y)).powi(2))
                    .sum::<f64>()
                    <= 4.
            }
            if region != bake.region
                || target.from != region
                || !link.path.valid()
                || !near(link.path.points[0], position)
                || !near(*link.path.points.last().unwrap(), target.exit)
            {
                return Err(NavigationError::InvalidEdge);
            }
            if links.insert((link.from, link.to), link.path).is_some() {
                return Err(NavigationError::Duplicate);
            }
        }
        self.changed()?;
        self.local.insert(bake.region, links);
        Ok(())
    }
    pub fn anchor_position(&self, anchor: LocalAnchor) -> Option<(RegionId, [f32; 3])> {
        match anchor {
            LocalAnchor::Entry(id) => self.portal(id).map(|p| (p.to, p.entry)),
            LocalAnchor::Exit(id) => self.portal(id).map(|p| (p.from, p.exit)),
        }
    }
    pub fn allowed(p: &Portal, class: u8) -> bool {
        p.open && class < 64 && (p.allowed_classes & (1u64 << class)) != 0
    }
    pub fn route(
        &mut self,
        start: RegionId,
        destination: RegionId,
        class: u8,
        danger_weight: u32,
    ) -> Result<Route, NavigationError> {
        let key = (start, destination, class, danger_weight);
        if let Some(route) = self.cache.get(&key) {
            return Ok(route.clone());
        }
        let route = self.route_internal(start, destination, class, danger_weight, None, None)?;
        if self.cache.len() >= 4096 {
            self.cache.clear();
        }
        self.cache.insert(key, route.clone());
        Ok(route)
    }
    /// Initial paths are built from the actual current pose, not a synthetic
    /// region centroid. Missing paths mean unreachable exits.
    pub fn route_from_paths(
        &self,
        start: RegionId,
        destination: RegionId,
        class: u8,
        danger_weight: u32,
        paths: &BTreeMap<PortalId, LocalPath>,
    ) -> Result<Route, NavigationError> {
        for (id, path) in paths {
            if !path.valid()
                || !self.portal(*id).is_some_and(|p| {
                    p.from == start
                        && path.points.last().is_some_and(|point| {
                            point
                                .iter()
                                .zip(p.exit)
                                .map(|(x, y)| (f64::from(*x) - f64::from(y)).powi(2))
                                .sum::<f64>()
                                <= 4.
                        })
                })
            {
                return Err(NavigationError::InvalidRoute);
            }
        }
        self.route_internal(start, destination, class, danger_weight, None, Some(paths))
    }
    fn route_from_anchor(
        &self,
        start: RegionId,
        destination: RegionId,
        class: u8,
        danger_weight: u32,
        anchor: LocalAnchor,
    ) -> Result<Route, NavigationError> {
        self.route_internal(start, destination, class, danger_weight, Some(anchor), None)
    }
    fn route_internal(
        &self,
        start: RegionId,
        destination: RegionId,
        class: u8,
        danger_weight: u32,
        anchor: Option<LocalAnchor>,
        initial: Option<&BTreeMap<PortalId, LocalPath>>,
    ) -> Result<Route, NavigationError> {
        if self.region(start).is_none() || self.region(destination).is_none() {
            return Err(NavigationError::MissingRegion);
        }
        if class >= 64 {
            return Err(NavigationError::InvalidEdge);
        }
        // Dijkstra over arrival endpoints, not just region IDs. Two portals
        // entering disconnected islands of the same region are distinct.
        let first = (start, anchor);
        let mut queue = BinaryHeap::new();
        let mut dist = BTreeMap::new();
        let mut prev = BTreeMap::new();
        dist.insert(first, 0u64);
        queue.push(Reverse((0u64, first)));
        let mut goal = None;
        while let Some(Reverse((cost, node))) = queue.pop() {
            if dist.get(&node) != Some(&cost) {
                continue;
            }
            if node.0 == destination {
                goal = Some(node);
                break;
            }
            for id in self.outgoing.get(&node.0).into_iter().flatten() {
                let p = &self.portals[id];
                if !Self::allowed(p, class) {
                    continue;
                }
                let local = if node == first && initial.is_some() {
                    let Some(path) = initial.and_then(|m| m.get(id)) else {
                        continue;
                    };
                    Some(path)
                } else if node.1 == Some(LocalAnchor::Exit(*id)) {
                    None
                } else if let Some(anchor) = node.1 {
                    if let Some(bake) = self.local.get(&node.0) {
                        let Some(path) = bake.get(&(anchor, *id)) else {
                            continue;
                        };
                        Some(path)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let local_ticks = local.map_or(0, |p| p.travel_ticks);
                let next = cost
                    .checked_add(local_ticks)
                    .and_then(|n| n.checked_add(p.travel_ticks))
                    .and_then(|n| {
                        n.checked_add(u64::from(p.danger_cost) * u64::from(danger_weight))
                    })
                    .ok_or(NavigationError::Overflow)?;
                let dest = (p.to, Some(LocalAnchor::Entry(*id)));
                if dist.get(&dest).map_or(true, |old| next < *old) {
                    dist.insert(dest, next);
                    prev.insert(dest, (node, *id, local.cloned()));
                    queue.push(Reverse((next, dest)));
                }
            }
        }
        let mut cursor = goal.ok_or(NavigationError::Unreachable)?;
        let cost = dist[&cursor];
        let mut portals = Vec::new();
        let mut local_paths = Vec::new();
        while cursor != first {
            let (parent, id, path) = prev.remove(&cursor).ok_or(NavigationError::InvalidRoute)?;
            portals.push(id);
            local_paths.push(path);
            cursor = parent;
        }
        portals.reverse();
        local_paths.reverse();
        Ok(Route {
            start,
            destination,
            portals,
            revision: self.revision,
            cost,
            local_paths,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TravelStatus {
    Moving,
    Waiting,
    Arrived,
    Unreachable,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OfflineTravel {
    pub agent: AgentId,
    pub route: Route,
    pub cursor: usize,
    pub progress_units: u64,
    #[serde(default)]
    pub local_progress_units: u64,
    #[serde(default)]
    pub departing: bool,
    pub last_tick: SimulationTick,
    pub class: u8,
    pub danger_weight: u32,
    pub load_permille: u16,
    #[serde(default = "normal_speed_permille")]
    pub speed_permille: u32,
    pub status: TravelStatus,
    #[serde(default)]
    pub wait_since: Option<SimulationTick>,
    #[serde(default = "healthy_permille")]
    pub last_health_permille: u16,
}

fn healthy_permille() -> u16 {
    1000
}
fn normal_speed_permille() -> u32 {
    1000
}
impl OfflineTravel {
    pub fn new(
        agent: AgentId,
        route: Route,
        tick: SimulationTick,
        class: u8,
        danger_weight: u32,
    ) -> Self {
        let status = if route.portals.is_empty() {
            TravelStatus::Arrived
        } else {
            TravelStatus::Moving
        };
        Self {
            agent,
            route,
            cursor: 0,
            progress_units: 0,
            local_progress_units: 0,
            departing: false,
            last_tick: tick,
            class,
            danger_weight,
            load_permille: 0,
            speed_permille: 1000,
            status,
            wait_since: None,
            last_health_permille: 1000,
        }
    }
    fn speed_units(&self, health_permille: u16) -> u128 {
        (u128::from(health_permille.max(100)) * u128::from(self.speed_permille)
            / (1000 + u128::from(self.load_permille)))
        .max(1)
    }
    pub fn next_delay(
        &self,
        graph: &NavigationGraph,
        health_permille: u16,
        cadence: u64,
    ) -> Option<u64> {
        if matches!(
            self.status,
            TravelStatus::Arrived | TravelStatus::Unreachable
        ) {
            return None;
        }
        if self.status == TravelStatus::Waiting {
            return Some(1);
        }
        let portal = graph.portal(*self.route.portals.get(self.cursor)?)?;
        let local = self.local_path().map_or(0, |p| {
            p.travel_ticks * 1000 - self.local_progress_units.min(p.travel_ticks * 1000)
        });
        let remaining = if local > 0 {
            local
        } else {
            portal.travel_ticks * 1000 - self.progress_units.min(portal.travel_ticks * 1000)
        };
        let speed = self.speed_units(health_permille);
        Some(
            u128::from(remaining)
                .div_ceil(speed)
                .max(1)
                .min(u128::from(cadence.max(1))) as u64,
        )
    }
    pub fn local_path(&self) -> Option<&LocalPath> {
        self.route
            .local_paths
            .get(self.cursor)
            .and_then(Option::as_ref)
    }
    pub fn advance(
        &mut self,
        graph: &mut NavigationGraph,
        region: &mut RegionId,
        position: &mut [f32; 3],
        tick: SimulationTick,
        health_permille: u16,
        can_enter: impl Fn(RegionId) -> bool,
    ) -> Result<(), NavigationError> {
        self.advance_with_gate(
            graph,
            region,
            position,
            tick,
            health_permille,
            |_, region| can_enter(region),
        )
    }
    /// Capacity is checked only when the edge traversal is complete. A denied
    /// arrival keeps the full progress and retries on a later logical tick.
    pub fn advance_with_gate(
        &mut self,
        graph: &mut NavigationGraph,
        region: &mut RegionId,
        position: &mut [f32; 3],
        tick: SimulationTick,
        health_permille: u16,
        mut can_enter: impl FnMut(PortalId, RegionId) -> bool,
    ) -> Result<(), NavigationError> {
        if tick < self.last_tick
            || health_permille > 1000
            || self.load_permille > 1000
            || self.speed_permille == 0
            || self.cursor > self.route.portals.len()
        {
            return Err(NavigationError::InvalidRoute);
        }
        let delta = tick.get() - self.last_tick.get();
        self.last_tick = tick;
        if matches!(
            self.status,
            TravelStatus::Arrived | TravelStatus::Unreachable
        ) {
            return Ok(());
        }
        let speed = self.speed_units(health_permille);
        let mut remaining = u128::from(delta) * speed;
        loop {
            let Some(id) = self.route.portals.get(self.cursor).copied() else {
                self.status = TravelStatus::Arrived;
                return Ok(());
            };
            let p = graph.portal(id).ok_or(NavigationError::InvalidRoute)?;
            if p.from != *region {
                return Err(NavigationError::InvalidRoute);
            }
            // Reach the exit along a baked local path before crossing the
            // portal. Partial travel updates a continuous position.
            if let Some(path) = self
                .route
                .local_paths
                .get(self.cursor)
                .and_then(Option::as_ref)
            {
                let required = path.travel_ticks * 1000;
                if self.local_progress_units > required {
                    return Err(NavigationError::InvalidRoute);
                }
                let step = remaining.min(u128::from(required - self.local_progress_units));
                self.local_progress_units += step as u64;
                remaining -= step;
                *position = path.position_at(self.local_progress_units);
                if self.local_progress_units < required {
                    self.status = TravelStatus::Moving;
                    return Ok(());
                }
            }
            // An already entered portal completes even if closed behind the
            // agent. Before entry, replan at the known exit anchor.
            if self.progress_units == 0
                && (!NavigationGraph::allowed(p, self.class)
                    || self.route.revision != graph.revision())
            {
                match graph.route_from_anchor(
                    *region,
                    self.route.destination,
                    self.class,
                    self.danger_weight,
                    LocalAnchor::Exit(id),
                ) {
                    Ok(route) => {
                        self.route = route;
                        self.cursor = 0;
                        self.progress_units = 0;
                        self.local_progress_units = 0;
                        self.departing = false;
                        continue;
                    }
                    Err(NavigationError::Unreachable) => {
                        self.status = TravelStatus::Unreachable;
                        return Ok(());
                    }
                    Err(e) => return Err(e),
                }
            }
            self.departing = true;
            let required = p.travel_ticks * 1000;
            if self.progress_units > required {
                return Err(NavigationError::InvalidRoute);
            }
            let step = remaining.min(u128::from(required - self.progress_units));
            self.progress_units += step as u64;
            remaining -= step;
            if self.progress_units < required {
                self.status = TravelStatus::Moving;
                return Ok(());
            }
            if !can_enter(id, p.to) {
                self.status = TravelStatus::Waiting;
                self.wait_since.get_or_insert(tick);
                return Ok(());
            }
            self.wait_since = None;
            *region = p.to;
            *position = p.entry;
            self.cursor += 1;
            self.progress_units = 0;
            self.local_progress_units = 0;
            self.departing = false;
        }
    }
}
