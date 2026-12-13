use graphon_alife::*;
use std::collections::BTreeSet;
use std::time::Duration;
fn region(n: u64) -> RegionId {
    RegionId::new(n).unwrap()
}
fn asset(n: u64) -> AssetUid {
    AssetUid::new(n).unwrap()
}
fn portal(n: u64, a: u64, b: u64, t: u64) -> Portal {
    Portal {
        id: PortalId::new(n).unwrap(),
        from: region(a),
        to: region(b),
        exit: [0.; 3],
        entry: [b as f32, 0., 0.],
        travel_ticks: t,
        allowed_classes: 1,
        danger_cost: 0,
        open: true,
    }
}
fn graph() -> NavigationGraph {
    let mut g = NavigationGraph::default();
    for n in 1..=3 {
        g.add_region(RegionDefinition {
            id: region(n),
            scene: asset(n),
        })
        .unwrap();
    }
    for p in [portal(1, 1, 2, 2), portal(2, 2, 3, 3), portal(3, 1, 3, 10)] {
        g.add_portal(p).unwrap();
    }
    g
}
#[test]
fn npc_and_simulation_share_current_header_across_restore() {
    use graphon_simulation::SimulationEntities;
    let mut domain = NpcDomain::default();
    let id = domain.spawn(asset(1), region(1), 100.).unwrap();
    let old = domain.get(id).unwrap().clone();
    domain
        .set_location(id, old.revision, region(2), [1., 2., 3.])
        .unwrap();
    assert_eq!(old.region, region(1));
    let yaml = serde_yaml_ng::to_string(&domain.checkpoint()).unwrap();
    assert!(!yaml.contains("header:"));
    let restored = NpcDomain::restore(serde_yaml_ng::from_str(&yaml).unwrap()).unwrap();
    for state in [domain, restored] {
        let runtime = SimulationRuntime::new(SimulationConfig::default(), state);
        let header = runtime.entities().domain(id).unwrap().as_ref();
        assert_eq!(header.region, region(2));
        assert_eq!(header.position, [1., 2., 3.]);
        assert!(std::ptr::eq(
            header,
            runtime.registry().get(id).unwrap().header()
        ));
    }
}

#[test]
fn route_closure_and_disconnected() {
    let mut g = graph();
    assert_eq!(g.route(region(1), region(3), 0, 0).unwrap().cost, 5);
    g.set_open(PortalId::new(2).unwrap(), false).unwrap();
    assert_eq!(g.route(region(1), region(3), 0, 0).unwrap().cost, 10);
    g.set_open(PortalId::new(3).unwrap(), false).unwrap();
    assert_eq!(
        g.route(region(1), region(3), 0, 0),
        Err(NavigationError::Unreachable)
    );
}
fn fixture() -> (LivingWorld, AgentId) {
    let config = SimulationConfig::try_new(SimulationSettings {
        enabled: true,
        ..Default::default()
    })
    .unwrap();
    let mut registry = NpcDomain::default();
    let id = registry.spawn(asset(1), region(1), 100.).unwrap();
    let mut world = LivingWorld::new(SimulationRuntime::new(config, registry));
    world.system.navigation = graph().into();
    for n in 1..=3 {
        world
            .system
            .residency
            .register(region(n), asset(n))
            .unwrap();
    }
    (world, id)
}

#[test]
fn shared_store_and_channel_lifetimes_survive_domain_checkpoint() {
    use graphon_simulation::{
        EntityBinding, SimulationChannel::*, SimulationEntityKind, SimulationProfile, SubsystemKey,
        SubsystemOperation,
    };
    let (mut world, npc) = fixture();
    assert!(std::ptr::eq(
        world.system.entities().domain(npc).unwrap().as_ref(),
        world.runtime().registry().get(npc).unwrap().header()
    ));
    let region = region(1);
    let load = world
        .system
        .residency
        .begin(region, ResidencyState::Loading)
        .unwrap();
    world.system.residency.finish_load(load, &[41]).unwrap();
    let pose = [0.; 16];
    let entity = world
        .system
        .register_resident_objects(vec![(
            SimulationEntityKind::Interactive,
            SimulationProfile::default(),
            SimulationObjectState {
                node_uid: 41,
                region,
                transform: pose,
            },
        )])
        .unwrap()[0];
    assert_ne!(entity, npc);
    assert_eq!(world.runtime().registry().object_for_node(41), Some(entity));
    let generation = world.system.resident_object(entity).unwrap().2;
    let channels = [
        Behavior, Navigation, Physics, Animation, Rendering, Perception, Audio,
    ];
    for channel in channels {
        let key = SubsystemKey { entity, channel };
        world
            .system
            .subsystems
            .adopt(
                key,
                EntityBinding {
                    root: 41,
                    entities: vec![41],
                },
                region,
            )
            .unwrap();
        world
            .system
            .request_representation(key, SubsystemOperation::Detach, generation, 0)
            .unwrap();
    }
    let checkpoint = world.checkpoint();
    let restored = LivingWorld::restore(checkpoint).unwrap();
    assert_ne!(world.system.epoch(), restored.system.epoch());
    assert_eq!(restored.system.entities().object_for_node(41), Some(entity));
    assert_eq!(restored.system.subsystems.pending_count(), 0);
    world
        .system
        .confirm_object_residency(entity, false, pose)
        .unwrap();
    assert_eq!(world.system.subsystems.pending_count(), 0);
    for channel in channels {
        assert_eq!(world.system.subsystems.owner(channel, 41), None);
        assert_eq!(restored.system.subsystems.owner(channel, 41), None);
    }
    assert!(world.system.entities().domain(npc).is_some());
}

#[test]
fn offline_travel_fps_independent() {
    let mut outputs = Vec::new();
    for fps in [30u64, 60, 144] {
        let (mut w, id) = fixture();
        w.set_destination(id, region(3), 0, 0, 0).unwrap();
        let mut reports = Vec::new();
        for f in 0..fps {
            let ns = (f + 1) * 1_000_000_000 / fps - f * 1_000_000_000 / fps;
            w.advance(
                Duration::from_nanos(ns),
                &mut SerialExecutor,
                |_| Action::None,
                &mut reports,
            )
            .unwrap();
        }
        let record = w.runtime().registry().get(id).unwrap().clone();
        assert_eq!(record.region, region(3));
        assert_eq!(w.travel(id).unwrap().status, TravelStatus::Arrived);
        assert!(!w.system.residency.loaded(region(3)));
        outputs.push((record, w.travel(id).unwrap().clone()));
    }
    assert_eq!(outputs[0], outputs[1]);
    assert_eq!(outputs[0], outputs[2]);
}
#[derive(Default)]
struct Host {
    entities: BTreeSet<u64>,
    next: u64,
    visible: bool,
    fail: bool,
    preserve_position: bool,
}
impl RegionBackend for Host {
    type Prepared = Vec<u64>;
    fn entity_ids(p: &Self::Prepared) -> Vec<u64> {
        p.clone()
    }
    fn attach(&mut self, p: Self::Prepared) -> Result<(), ResidencyError> {
        if self.fail || p.iter().any(|e| self.entities.contains(e)) {
            return Err(ResidencyError::Backend);
        }
        self.entities.extend(p);
        Ok(())
    }
    fn detach(&mut self, ids: &[u64]) -> Result<(), ResidencyError> {
        if self.fail || ids.iter().any(|e| !self.entities.contains(e)) {
            return Err(ResidencyError::Backend);
        }
        for e in ids {
            self.entities.remove(e);
        }
        Ok(())
    }
}
impl AgentBackend for Host {
    fn safe_position(&self, a: &AgentRecord) -> Option<[f32; 3]> {
        Some(a.position)
    }
    fn visible(&self, _: RegionId, _: [f32; 3]) -> bool {
        self.visible
    }
    fn spawn(&mut self, _: &AgentRecord, _: [f32; 3]) -> Result<EntityBinding, BridgeError> {
        if self.fail {
            return Err(BridgeError::Backend);
        }
        self.next += 1;
        let root = 1000 + self.next;
        self.entities.insert(root);
        Ok(EntityBinding {
            root,
            entities: vec![root],
        })
    }
    fn observe(
        &mut self,
        a: &AgentRecord,
        _: &EntityBinding,
    ) -> Result<LocalObservation, BridgeError> {
        Ok(LocalObservation {
            region: region(1),
            position: if self.preserve_position {
                a.position
            } else {
                [1., 2., 3.]
            },
            state: AgentHandoffState::from_record(a),
        })
    }
    fn despawn(&mut self, b: &EntityBinding) -> Result<(), BridgeError> {
        if self.fail {
            return Err(BridgeError::Backend);
        }
        for id in &b.entities {
            self.entities.remove(id);
        }
        Ok(())
    }
    fn retire(&mut self, b: &EntityBinding) -> Result<(), BridgeError> {
        self.despawn(b)
    }
}
#[test]
fn region_cycles_pins_stale_tokens_and_rollback() {
    let (mut w, _) = fixture();
    let mut host = Host::default();
    for i in 0..100 {
        let r = region(1 + i % 2);
        let t = w
            .system
            .residency
            .begin(r, ResidencyState::Loading)
            .unwrap();
        w.system
            .residency
            .commit_load(t, vec![1, 2], &mut host)
            .unwrap();
        assert_eq!(w.system.residency.owner(1), Some(r));
        w.system.residency.pin(r, Pin::Player).unwrap();
        assert_eq!(
            w.system.residency.begin(r, ResidencyState::Unloading),
            Err(ResidencyError::Pinned)
        );
        w.system.residency.unpin(r, Pin::Player);
        let u = w
            .system
            .residency
            .begin(r, ResidencyState::Unloading)
            .unwrap();
        host.fail = true;
        assert_eq!(
            w.system.residency.commit_unload(u, &mut host),
            Err(ResidencyError::Backend)
        );
        host.fail = false;
        assert!(w.system.residency.loaded(r));
        assert_eq!(
            w.system.residency.finish_load(t, &[3]),
            Err(ResidencyError::Stale)
        );
        let u = w
            .system
            .residency
            .begin(r, ResidencyState::Unloading)
            .unwrap();
        w.system.residency.commit_unload(u, &mut host).unwrap();
        assert!(host.entities.is_empty());
        assert_eq!(w.system.residency.owner(1), None);
    }
}
#[test]
fn hundred_online_offline_cycles_preserve_authority() {
    let mut registry = NpcDomain::default();
    let id = registry.spawn(asset(1), region(1), 100.).unwrap();
    registry.set_health(id, 0, 65.).unwrap();
    registry
        .set_task(id, 1, Some(TaskId::new(7).unwrap()))
        .unwrap();
    let inventory = vec![InventoryItem {
        id: ItemInstanceId::new(1).unwrap(),
        asset: asset(42),
        quantity: 3,
    }];
    let intent = AgentIntent {
        action: asset(99),
        cursor: 4,
    };
    registry.set_inventory(id, 2, inventory.clone()).unwrap();
    registry.set_intent(id, 3, Some(intent)).unwrap();
    let mut residency = ResidencyRegistry::default();
    residency.register(region(1), asset(1)).unwrap();
    let t = residency.begin(region(1), ResidencyState::Loading).unwrap();
    residency.finish_load(t, &[]).unwrap();
    let mut bridge = OnlineBridge::default();
    let mut host = Host::default();
    for _ in 0..100 {
        bridge
            .materialize(&mut registry, &mut residency, &mut host, id)
            .unwrap();
        let root = bridge.binding(id).unwrap().root;
        assert_eq!(bridge.agent_for(root), Some(id));
        assert_eq!(
            bridge.materialize(&mut registry, &mut residency, &mut host, id),
            Err(BridgeError::Duplicate)
        );
        host.visible = true;
        assert_eq!(
            bridge.dematerialize(&mut registry, &mut residency, &mut host, id),
            Err(BridgeError::Visible)
        );
        host.visible = false;
        bridge
            .dematerialize(&mut registry, &mut residency, &mut host, id)
            .unwrap();
        assert!(host.entities.is_empty());
        assert!(bridge.is_empty());
        assert_eq!(bridge.agent_for(root), None);
        let r = registry.get(id).unwrap();
        assert_eq!(r.health, 65.);
        assert_eq!(r.task, Some(TaskId::new(7).unwrap()));
        assert_eq!(r.life(), LifeState::Unmaterialized);
        assert_eq!(r.inventory, inventory);
        assert_eq!(r.intent, Some(intent));
    }
    host.fail = true;
    assert_eq!(
        bridge.materialize(&mut registry, &mut residency, &mut host, id),
        Err(BridgeError::Backend)
    );
    assert_eq!(registry.get(id).unwrap().life(), LifeState::Unmaterialized);
}
#[test]
fn lod_hysteresis_dwell_and_unloaded_critical() {
    let id = AgentId::new(1).unwrap();
    let mut lod = LodController::default();
    let cfg = LodConfig::default();
    let mut input = LodInput {
        agent: id,
        distance: 49.,
        resident: true,
        critical: false,
        visible: false,
        audible: false,
        override_lod: None,
    };
    let d = lod.classify(cfg, SimulationTick::new(1), &[input]);
    assert_eq!(d[0].desired, AiLod::Full);
    lod.confirm(id, AiLod::Full, SimulationTick::new(1));
    input.distance = 55.;
    assert!(lod
        .classify(cfg, SimulationTick::new(10), &[input])
        .is_empty());
    input.distance = 200.;
    assert!(lod
        .classify(cfg, SimulationTick::new(2), &[input])
        .is_empty());
    assert_eq!(
        lod.classify(cfg, SimulationTick::new(10), &[input])[0].desired,
        AiLod::Abstract
    );
    input.critical = true;
    input.resident = false;
    assert_eq!(
        lod.classify(cfg, SimulationTick::new(10), &[input])[0].reason,
        LodReason::NotResident
    );
}

#[test]
fn hierarchical_routes_respect_disconnected_local_islands() {
    let mut g = graph();
    g.set_bake(RegionNavBake {
        region: region(2),
        links: Vec::new(),
    })
    .unwrap();
    assert_eq!(g.route(region(1), region(3), 0, 0).unwrap().cost, 10);
    g.set_bake(RegionNavBake {
        region: region(2),
        links: vec![LocalNavLink {
            from: LocalAnchor::Entry(PortalId::new(1).unwrap()),
            to: PortalId::new(2).unwrap(),
            path: LocalPath {
                points: vec![[2., 0., 0.], [0., 0., 0.]],
                travel_ticks: 2,
            },
        }],
    })
    .unwrap();
    let route = g.route(region(1), region(3), 0, 0).unwrap();
    assert_eq!(route.cost, 7);
    assert_eq!(route.local_paths[1].as_ref().unwrap().travel_ticks, 2);
}
#[test]
fn local_motion_save_resume_and_exact_arrival() {
    let (mut w, id) = fixture();
    // Start -> portal 3: 4 ticks walking, then 10 ticks crossing.
    w.runtime_mut()
        .apply_owner_command(Command {
            actor: id,
            expected_revision: 0,
            action: Action::SetLocation {
                region: region(1),
                position: [4., 0., 0.],
            },
        })
        .unwrap();
    let mut paths = std::collections::BTreeMap::new();
    paths.insert(
        PortalId::new(3).unwrap(),
        LocalPath {
            points: vec![[4., 0., 0.], [0., 0., 0.]],
            travel_ticks: 4,
        },
    );
    w.set_destination_from_paths(id, region(3), 0, 0, 0, &paths)
        .unwrap();
    let mut reports = Vec::new();
    w.advance(
        Duration::from_millis(100),
        &mut SerialExecutor,
        |_| Action::None,
        &mut reports,
    )
    .unwrap();
    assert_eq!(
        w.runtime().registry().get(id).unwrap().position,
        [3., 0., 0.]
    );
    let saved = serde_yaml_ng::to_string(&w.checkpoint()).unwrap();
    let mut restored = LivingWorld::restore(serde_yaml_ng::from_str(&saved).unwrap()).unwrap();
    assert_eq!(
        serde_yaml_ng::to_string(&restored.checkpoint()).unwrap(),
        saved
    );
    for _ in 1..14 {
        w.advance(
            Duration::from_millis(100),
            &mut SerialExecutor,
            |_| Action::None,
            &mut reports,
        )
        .unwrap();
        restored
            .advance(
                Duration::from_millis(100),
                &mut SerialExecutor,
                |_| Action::None,
                &mut reports,
            )
            .unwrap();
        assert_eq!(
            serde_yaml_ng::to_string(&restored.checkpoint()).unwrap(),
            serde_yaml_ng::to_string(&w.checkpoint()).unwrap()
        );
    }
    assert_eq!(w.runtime().registry().get(id).unwrap().region, region(3));
    assert_eq!(w.travel(id).unwrap().status, TravelStatus::Arrived);
}
#[test]
fn completed_portal_is_not_restarted_if_closed_in_flight() {
    let mut g = graph();
    let id = AgentId::new(1).unwrap();
    let route = g.route(region(1), region(3), 0, 0).unwrap();
    let mut t = OfflineTravel::new(id, route, SimulationTick::ZERO, 0, 0);
    let mut r = region(1);
    let mut pos = [0.; 3];
    t.advance(
        &mut g,
        &mut r,
        &mut pos,
        SimulationTick::new(1),
        1000,
        |_| true,
    )
    .unwrap();
    g.set_open(PortalId::new(1).unwrap(), false).unwrap();
    t.advance(
        &mut g,
        &mut r,
        &mut pos,
        SimulationTick::new(2),
        1000,
        |_| true,
    )
    .unwrap();
    assert_eq!(r, region(2));
    t.advance(
        &mut g,
        &mut r,
        &mut pos,
        SimulationTick::new(5),
        1000,
        |_| true,
    )
    .unwrap();
    assert_eq!(r, region(3));
    assert_eq!(t.status, TravelStatus::Arrived);
}
#[test]
fn inventory_is_not_duplicated_or_lost_on_death() {
    let mut registry = NpcDomain::default();
    let a = registry.spawn(asset(1), region(1), 100.).unwrap();
    let b = registry.spawn(asset(1), region(1), 100.).unwrap();
    let item = InventoryItem {
        id: ItemInstanceId::new(9).unwrap(),
        asset: asset(2),
        quantity: 5,
    };
    registry.set_inventory(a, 0, vec![item.clone()]).unwrap();
    assert_eq!(
        registry.set_inventory(b, 0, vec![item.clone()]),
        Err(RegistryError::InvalidReference)
    );
    registry.kill(a, 1).unwrap();
    assert_eq!(registry.item_owner(item.id), None);
    assert_eq!(registry.loot_owner(item.id), Some(a));
    let restored = NpcDomain::restore(registry.checkpoint()).unwrap();
    assert!(restored.get(a).unwrap().inventory.is_empty());
    assert_eq!(restored.loot(a).unwrap().items, vec![item.clone()]);
    assert_eq!(restored.loot_owner(item.id), Some(a));
    let mut restored = restored;
    restored.take_loot_item(a, 0, item.id, b, 0).unwrap();
    assert_eq!(restored.item_owner(item.id), Some(b));
    assert!(restored.loot(a).unwrap().items.is_empty());
    assert_eq!(
        restored.take_loot_item(a, 0, item.id, b, 1),
        Err(RegistryError::StaleRevision)
    );
}

#[test]
fn portal_capacity_queues_and_pins_survive_checkpoint() {
    let (mut w, first) = fixture();
    let second = w.runtime_mut().spawn(asset(1), region(1), 100.).unwrap();
    let portal = PortalId::new(1).unwrap();
    w.set_portal_capacity(portal, 1).unwrap();
    w.system.residency.pin(region(2), Pin::Quest(17)).unwrap();
    w.set_destination(first, region(2), 0, 0, 0).unwrap();
    w.set_destination(second, region(2), 0, 0, 0).unwrap();
    let mut reports = Vec::new();
    w.advance(
        Duration::from_millis(200),
        &mut SerialExecutor,
        |_| Action::None,
        &mut reports,
    )
    .unwrap();
    assert_eq!(w.travel(first).unwrap().status, TravelStatus::Arrived);
    assert_eq!(w.travel(second).unwrap().status, TravelStatus::Waiting);
    let yaml = serde_yaml_ng::to_string(&w.checkpoint()).unwrap();
    let mut restored = LivingWorld::restore(serde_yaml_ng::from_str(&yaml).unwrap()).unwrap();
    assert!(restored.system.residency.pinned(region(2)));
    restored
        .advance(
            Duration::from_millis(100),
            &mut SerialExecutor,
            |_| Action::None,
            &mut reports,
        )
        .unwrap();
    assert_eq!(
        restored.travel(second).unwrap().status,
        TravelStatus::Arrived
    );
}

#[test]
fn transfer_region_ownership_repeatedly_without_duplicates() {
    let mut registry = ResidencyRegistry::default();
    for r in [region(1), region(2)] {
        registry.register(r, asset(r.get())).unwrap();
        let t = registry.begin(r, ResidencyState::Loading).unwrap();
        let ids = if r == region(1) { vec![7, 8] } else { vec![] };
        registry.finish_load(t, &ids).unwrap();
    }
    for _ in 0..100 {
        registry
            .transfer_entities(region(1), region(2), &[7, 8])
            .unwrap();
        assert_eq!(registry.entities(region(1)), Some(vec![]));
        assert_eq!(registry.owner(7), Some(region(2)));
        assert_eq!(
            registry.transfer_entities(region(1), region(2), &[7]),
            Err(ResidencyError::InvalidEntities)
        );
        registry
            .transfer_entities(region(2), region(1), &[7, 8])
            .unwrap();
        assert_eq!(registry.entities(region(2)), Some(vec![]));
    }
}

#[test]
fn simulation_profile_drives_scheduler_and_survives_checkpoint() {
    let config = SimulationConfig::try_new(SimulationSettings {
        enabled: true,
        ..Default::default()
    })
    .unwrap();
    let mut registry = NpcDomain::default();
    let id = AgentId::new(1).unwrap();
    let mut record = AgentRecord::new(id, asset(1), region(1), 100.);
    let legacy_yaml = serde_yaml_ng::to_string(&record).unwrap();
    assert!(!legacy_yaml.contains("simulation_profile"));
    assert_eq!(
        serde_yaml_ng::from_str::<AgentRecord>(&legacy_yaml)
            .unwrap()
            .simulation_profile,
        SimulationProfile::default()
    );
    record.simulation_profile =
        serde_yaml_ng::from_str("abstract_micros: 300000\nstrategic_micros: 700000").unwrap();
    let profile = record.simulation_profile;
    registry.register(record).unwrap();
    let mut world = LivingWorld::new(SimulationRuntime::new(config, registry));
    world.system.navigation = graph().into();
    world.initialize_decisions();
    let quantum = world.runtime().clock().tick_micros();
    assert_eq!(
        world.runtime().scheduler().jobs().next().unwrap().interval,
        profile.interval_ticks(AiLod::Strategic, quantum)
    );
    let input = LodInput {
        agent: id,
        distance: 250.,
        resident: false,
        critical: false,
        visible: false,
        audible: false,
        override_lod: None,
    };
    let results = world.apply_lod(LodConfig::default(), &[input], &mut Host::default());
    assert_eq!(results.len(), 1);
    assert!(results[0].1.is_ok());
    assert_eq!(world.lod.current(id), AiLod::Abstract);
    assert_eq!(
        world.runtime().scheduler().jobs().next().unwrap().interval,
        profile.interval_ticks(AiLod::Abstract, quantum)
    );
    let checkpoint = world.runtime().registry().checkpoint();
    let yaml = serde_yaml_ng::to_string(&checkpoint).unwrap();
    let saved: RegistryCheckpoint = serde_yaml_ng::from_str(&yaml).unwrap();
    assert_eq!(saved.agents[0].id, id);
    assert_eq!(saved.agents[0].simulation_profile, profile);
}
#[test]
fn independent_channels_drive_offline_cadence_and_roundtrip() {
    use SimulationChannel::*;
    let (mut world, id) = fixture();
    let mut behavior = ChannelLodPolicy::default();
    behavior.distances.full = 300.;
    behavior.distances.reduced = 400.;
    behavior.distances.dwell_ticks = 0;
    let mut nav = ChannelLodPolicy::default();
    nav.distances.full = 10.;
    nav.distances.reduced = 20.;
    nav.distances.strategic = 100.;
    nav.distances.hysteresis = 2.;
    nav.distances.dwell_ticks = 0;
    let physical = ChannelLodPolicy {
        require_resident: true,
        ..behavior
    };
    world
        .configure_channel_lod(
            [(Behavior, behavior), (Navigation, nav), (Physics, physical)]
                .into_iter()
                .collect(),
        )
        .unwrap();
    world.initialize_decisions();
    let input = LodInput {
        agent: id,
        distance: 250.,
        resident: false,
        critical: false,
        visible: false,
        audible: false,
        override_lod: None,
    };
    world.apply_lod(LodConfig::default(), &[input], &mut Host::default());
    assert_eq!(world.lod.current(id), AiLod::Abstract);
    assert_eq!(world.channel_lod().current(Behavior, id), Some(AiLod::Full));
    assert_eq!(
        world.channel_lod().current(Navigation, id),
        Some(AiLod::Strategic)
    );
    assert_eq!(
        world.channel_lod().current(Physics, id),
        Some(AiLod::Strategic)
    );
    assert_eq!(
        world
            .channel_plans()
            .iter()
            .find(|p| p.channel == Physics)
            .unwrap()
            .decisions[0]
            .desired,
        AiLod::Abstract
    );
    assert!(world.confirm_presentation_channel(Physics, |_, _| false));
    assert_eq!(
        world.channel_lod().current(Physics, id),
        Some(AiLod::Strategic)
    );
    assert!(world.confirm_presentation_channel(Physics, |_, _| true));
    assert_eq!(
        world.channel_lod().current(Physics, id),
        Some(AiLod::Abstract)
    );
    assert!(!world.confirm_presentation_channel(Rendering, |_, _| true));
    let quantum = world.runtime().clock().tick_micros();
    assert_eq!(
        world.runtime().scheduler().jobs().next().unwrap().interval,
        AiLod::Full.interval_ticks(quantum)
    );
    world.set_destination(id, region(3), 0, 0, 0).unwrap();
    let yaml = serde_yaml_ng::to_string(&world.checkpoint()).unwrap();
    let saved: LivingWorldCheckpoint = serde_yaml_ng::from_str(&yaml).unwrap();
    let restored = LivingWorld::restore(saved).unwrap();
    assert_eq!(
        restored.channel_lod().current(Behavior, id),
        Some(AiLod::Full)
    );
    assert_eq!(
        restored.channel_lod().current(Navigation, id),
        Some(AiLod::Strategic)
    );
    assert_eq!(
        restored
            .runtime()
            .scheduler()
            .jobs()
            .next()
            .unwrap()
            .interval,
        AiLod::Full.interval_ticks(quantum)
    );
    assert!(restored.travel(id).is_some());
}

#[test]
fn shared_behavior_action_survives_mode_switch_and_checkpoint() {
    shared_behavior_checkpoint_case(false);
}

#[test]
fn for_loop_survives_lod_handoffs_and_checkpoint() {
    shared_behavior_checkpoint_case(true);
}

#[test]
fn delay_survives_checkpoint_and_lod_handoffs_without_early_completion() {
    delayed_checkpoint_case(false, false, false);
}

#[test]
fn nested_run_graph_survives_checkpoint_and_lod_handoffs() {
    delayed_checkpoint_case(true, false, false);
}

#[test]
fn staged_transform_commits_once_after_checkpoint_and_lod_handoffs() {
    delayed_checkpoint_case(false, true, false);
}

#[test]
fn staged_transform_does_not_overwrite_intervening_physical_motion() {
    delayed_checkpoint_case(false, true, true);
}

fn delayed_checkpoint_case(nested: bool, pose: bool, conflict: bool) {
    use graphon_behavior::{BehaviorGraph, BgParamValue, BgRuntime};
    let (mut w, id) = fixture();
    let goal = GoalDefinition {
        id: asset(8501),
        base: 1.,
        weight: 1.,
        considerations: vec![],
        emergency: false,
        cooldown_ticks: 0,
        min_commit_ticks: 0,
        inertia: 0.,
    };
    let effect = Condition {
        key: asset(9001),
        value: FactValue::Bool(true),
    };
    let action = ActionSpec {
        id: asset(8001),
        preconditions: vec![],
        effects: vec![effect.clone()],
        cost: 10,
        online_only: false,
        needs_claim: false,
    };
    w.cognition
        .configure(
            asset(1),
            vec![GoalProgram {
                goal,
                desired: vec![effect],
                actions: vec![action],
                relief: Default::default(),
            }],
        )
        .unwrap();
    let mut graph: BehaviorGraph = serde_yaml_ng::from_str(include_str!(
        "../../../assets/behaviors/simulation_action.geb"
    ))
    .unwrap();
    let mut extra: BehaviorGraph = serde_yaml_ng::from_str(
        r#"
version: 2
nodes:
  - { id: 8, pos: [0.0, 0.0], kind: delay, params: { seconds: 1.0 } }
edges:
  - { from_node: 1, from_port: 0, to_node: 8, to_port: 0 }
  - { from_node: 8, from_port: 0, to_node: 2, to_port: 0 }
"#,
    )
    .unwrap();
    let quantum = w.runtime().clock().tick_micros();
    extra.nodes[0].params.insert(
        "seconds".into(),
        BgParamValue::F32(4.0 * quantum as f32 / 1_000_000.0),
    );
    graph
        .edges
        .retain(|e| !(e.from_node == 1 && e.to_node == 2));
    graph.nodes.extend(extra.nodes);
    graph.edges.extend(extra.edges);
    let base = w.runtime().registry().get(id).unwrap().position;
    if pose {
        let fragment: BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
vars:
  - { name: delta, value: [1.0, 0.0, 2.0] }
nodes:
  - { id: 10, pos: [0.0, 0.0], kind: translate }
  - { id: 11, pos: [0.0, 0.0], kind: get-var-vec3, params: { var: delta } }
edges:
  - { from_node: 1, from_port: 0, to_node: 10, to_port: 0 }
  - { from_node: 11, from_port: 0, to_node: 10, to_port: 1 }
  - { from_node: 10, from_port: 0, to_node: 8, to_port: 0 }
"#,
        )
        .unwrap();
        graph
            .edges
            .retain(|e| !(e.from_node == 1 && e.to_node == 8));
        graph.nodes.extend(fragment.nodes);
        graph.edges.extend(fragment.edges);
        graph.vars.extend(fragment.vars);
    }
    if nested {
        let delay = graph.nodes.iter().find(|n| n.id == 8).unwrap().clone();
        let mut child: BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
nodes:
  - { id: 1, pos: [0.0, 0.0], kind: on-start }
edges:
  - { from_node: 1, from_port: 0, to_node: 8, to_port: 0 }
"#,
        )
        .unwrap();
        child.nodes.push(delay);
        let n = graph.nodes.iter_mut().find(|n| n.id == 8).unwrap();
        n.kind = "run-graph".into();
        n.params.clear();
        n.params
            .insert("path".into(), BgParamValue::Str("test_child.geb".into()));
        w.cognition
            .configure_logical_bundle(
                asset(1),
                graph.clone(),
                std::collections::BTreeMap::from([("test_child.geb".into(), child)]),
            )
            .unwrap();
    } else {
        w.cognition
            .configure_logical_graph(asset(1), graph.clone())
            .unwrap();
    }
    w.initialize_decisions();
    fn ticks(w: &mut LivingWorld, n: u64) {
        let dt = Duration::from_micros(w.runtime().clock().tick_micros());
        for _ in 0..n {
            w.advance(dt, &mut SerialExecutor, |_| Action::None, &mut Vec::new())
                .unwrap();
        }
    }
    ticks(&mut w, 11);
    let partial = w.cognition.logical_context(id).unwrap();
    let now = w.runtime().clock().tick().get();
    let continuation = &partial.runtime.continuation;
    if pose {
        assert_eq!(
            continuation.pose.unwrap().position,
            [base[0] + 1., base[1], base[2] + 2.]
        );
        assert_eq!(w.runtime().registry().get(id).unwrap().position, base);
    }
    let wake = if nested {
        continuation
            .call
            .as_ref()
            .unwrap()
            .runtime
            .continuation
            .wait
            .as_ref()
            .unwrap()
            .wake_tick
    } else {
        continuation.wait.as_ref().unwrap().wake_tick
    };
    assert_eq!(wake, now + 4);
    let invocation = w.cognition.active_action(id).unwrap().invocation_id();
    let saved = serde_yaml_ng::to_string(&w.checkpoint()).unwrap();
    let mut w = LivingWorld::restore(serde_yaml_ng::from_str(&saved).unwrap()).unwrap();
    assert_eq!(w.cognition.logical_context(id).unwrap(), partial);
    if nested {
        assert!(w
            .cognition
            .portable_subgraph(asset(1), "test_child.geb")
            .is_some());
    }
    ticks(&mut w, 1);
    assert_eq!(w.cognition.logical_context(id).unwrap(), partial);
    let load = w
        .system
        .residency
        .begin(region(1), ResidencyState::Loading)
        .unwrap();
    w.system.residency.finish_load(load, &[]).unwrap();
    let mut host = Host {
        preserve_position: pose && !conflict,
        ..Default::default()
    };
    let mut cfg = LodConfig::default();
    cfg.dwell_ticks = 0;
    let near = LodInput {
        agent: id,
        distance: 0.,
        resident: true,
        critical: false,
        visible: false,
        audible: false,
        override_lod: None,
    };
    assert!(w
        .apply_lod(cfg, &[near], &mut host)
        .iter()
        .all(|(_, r)| r.is_ok()));
    assert_eq!(
        w.cognition.active_action(id).unwrap().execution,
        ActionExecution::Online
    );
    assert_eq!(
        w.cognition.active_action(id).unwrap().invocation_id(),
        invocation
    );
    let mut physical = BgRuntime::from_graph(&graph);
    assert!(w
        .cognition
        .restore_physical_context(id, asset(1), &graph, &mut physical)
        .unwrap());
    assert_eq!(physical.portable_wake_tick(), Some(wake));
    assert!(w
        .cognition
        .capture_physical_context(id, asset(1), &graph, &physical)
        .unwrap());
    let far = LodInput {
        distance: 10000.,
        ..near
    };
    assert!(w
        .apply_lod(cfg, &[far], &mut host)
        .iter()
        .all(|(_, r)| r.is_ok()));
    ticks(&mut w, 2);
    assert_eq!(w.runtime().clock().tick().get(), wake - 1);
    if pose {
        assert_eq!(
            w.runtime().registry().get(id).unwrap().position,
            if conflict { [1., 2., 3.] } else { base }
        );
    }
    assert_eq!(
        w.cognition
            .logical_context(id)
            .unwrap()
            .runtime
            .continuation,
        partial.runtime.continuation
    );
    assert!(w.cognition.active_action(id).is_some());
    ticks(&mut w, 1);
    assert_eq!(w.runtime().clock().tick().get(), wake);
    if conflict {
        assert_eq!(
            w.runtime().registry().get(id).unwrap().position,
            [1., 2., 3.]
        );
        assert!(w.cognition.active_action(id).is_none());
        assert_ne!(
            w.cognition.facts(id).map(|f| f.0.get(&asset(9001))),
            Some(Some(&FactValue::Bool(true)))
        );
        return;
    }
    if pose {
        assert_eq!(
            w.runtime().registry().get(id).unwrap().position,
            [base[0] + 1., base[1], base[2] + 2.]
        );
    }
    assert!(w.cognition.active_action(id).is_none());
    assert_eq!(
        w.cognition.facts(id).unwrap().0.get(&asset(9001)),
        Some(&FactValue::Bool(true))
    );
    assert!(w
        .cognition
        .logical_context(id)
        .unwrap()
        .runtime
        .continuation
        .is_empty());
}

fn shared_behavior_checkpoint_case(use_loop: bool) {
    let (mut w, id) = fixture();
    let goal = GoalDefinition {
        id: asset(8501),
        base: 1.,
        weight: 1.,
        considerations: vec![],
        emergency: false,
        cooldown_ticks: 0,
        min_commit_ticks: 0,
        inertia: 0.,
    };
    let effect = Condition {
        key: asset(9001),
        value: FactValue::Bool(true),
    };
    let action = ActionSpec {
        id: asset(8001),
        preconditions: vec![],
        effects: vec![effect.clone()],
        cost: 10,
        online_only: false,
        needs_claim: false,
    };
    w.cognition
        .configure(
            asset(1),
            vec![GoalProgram {
                goal,
                desired: vec![effect],
                actions: vec![action],
                relief: Default::default(),
            }],
        )
        .unwrap();
    let mut graph: graphon_behavior::BehaviorGraph = serde_yaml_ng::from_str(include_str!(
        "../../../assets/behaviors/simulation_action.geb"
    ))
    .unwrap();
    graph.vars.push(graphon_behavior::BgVar {
        name: "counter".into(),
        value: graphon_behavior::BgValue::F32(0.),
    });
    let extra: graphon_behavior::BehaviorGraph = serde_yaml_ng::from_str(
        r#"
version: 2
nodes:
  - { id: 4, pos: [0.0, 0.0], kind: set-var, params: { var: counter } }
  - { id: 5, pos: [0.0, 0.0], kind: get-var, params: { var: counter } }
  - { id: 6, pos: [0.0, 0.0], kind: add }
  - { id: 7, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 1.0 } }
edges:
  - { from_node: 1, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 4, from_port: 0, to_node: 2, to_port: 0 }
  - { from_node: 6, from_port: 0, to_node: 4, to_port: 1 }
  - { from_node: 5, from_port: 0, to_node: 6, to_port: 0 }
  - { from_node: 7, from_port: 0, to_node: 6, to_port: 1 }
"#,
    )
    .unwrap();
    graph
        .edges
        .retain(|e| !(e.from_node == 1 && e.to_node == 2));
    graph.nodes.extend(extra.nodes);
    graph.edges.extend(extra.edges);
    if use_loop {
        let extra: graphon_behavior::BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
nodes:
  - { id: 8, pos: [0.0, 0.0], kind: for }
  - { id: 9, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 20.0 } }
edges:
  - { from_node: 1, from_port: 0, to_node: 8, to_port: 0 }
  - { from_node: 9, from_port: 0, to_node: 8, to_port: 2 }
  - { from_node: 8, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 8, from_port: 1, to_node: 2, to_port: 0 }
"#,
        )
        .unwrap();
        graph.edges.retain(|e| {
            !((e.from_node == 1 && e.to_node == 4) || (e.from_node == 4 && e.to_node == 2))
        });
        graph.nodes.extend(extra.nodes);
        graph.edges.extend(extra.edges);
    } else {
        let template = graph.nodes.iter().find(|n| n.id == 4).unwrap().clone();
        let exec_edge = graph
            .edges
            .iter()
            .find(|e| e.from_node == 4 && e.to_node == 2)
            .unwrap()
            .clone();
        let data_edge = graph
            .edges
            .iter()
            .find(|e| e.from_node == 6 && e.to_node == 4)
            .unwrap()
            .clone();
        graph
            .edges
            .retain(|e| !(e.from_node == 4 && e.to_node == 2));
        let mut previous = 4;
        for id in 20..60 {
            let mut node = template.clone();
            node.id = id;
            graph.nodes.push(node);
            graph.edges.push(graphon_behavior::BgEdge {
                from_node: previous,
                to_node: id,
                ..exec_edge.clone()
            });
            graph.edges.push(graphon_behavior::BgEdge {
                to_node: id,
                ..data_edge.clone()
            });
            previous = id;
        }
        graph.edges.push(graphon_behavior::BgEdge {
            from_node: previous,
            ..exec_edge
        });
    }
    w.cognition
        .configure_logical_graph(asset(1), graph.clone())
        .unwrap();
    w.initialize_decisions();
    fn ticks(w: &mut LivingWorld, n: u64) {
        let dt = Duration::from_micros(w.runtime().clock().tick_micros());
        for _ in 0..n {
            w.advance(dt, &mut SerialExecutor, |_| Action::None, &mut Vec::new())
                .unwrap();
        }
    }
    ticks(&mut w, 1);
    let first = w.cognition.active_action(id).unwrap().clone();
    assert_eq!(first.execution, ActionExecution::Offline);
    ticks(&mut w, 3);
    let load = w
        .system
        .residency
        .begin(region(1), ResidencyState::Loading)
        .unwrap();
    w.system.residency.finish_load(load, &[]).unwrap();
    let mut host = Host::default();
    let mut cfg = LodConfig::default();
    cfg.dwell_ticks = 0;
    let near = LodInput {
        agent: id,
        distance: 0.,
        resident: true,
        critical: false,
        visible: false,
        audible: false,
        override_lod: None,
    };
    assert!(w
        .apply_lod(cfg, &[near], &mut host)
        .iter()
        .all(|(_, r)| r.is_ok()));
    let physical = w.cognition.active_action(id).unwrap().clone();
    assert_eq!(physical.execution, ActionExecution::Online);
    assert_eq!(physical.invocation_id(), first.invocation_id());
    assert_eq!(physical.due, first.due);
    assert_ne!(physical.token, first.token);
    assert!(w.complete_behavior(first.token).is_err());
    assert_eq!(
        w.runtime()
            .registry()
            .get(id)
            .unwrap()
            .intent
            .unwrap()
            .cursor,
        3
    );
    let mut physical_runtime = graphon_behavior::BgRuntime::from_graph(&graph);
    physical_runtime.vars[0] = graphon_behavior::BgValue::F32(12.);
    physical_runtime.started = true;
    assert!(w
        .cognition
        .capture_physical_context(id, asset(1), &graph, &physical_runtime)
        .unwrap());
    w.set_behavior_progress(physical.token, 6).unwrap();
    assert!(w.set_behavior_progress(physical.token, 5).is_err());
    ticks(&mut w, 1);
    let far = LodInput {
        distance: 10000.,
        ..near
    };
    assert!(w
        .apply_lod(cfg, &[far], &mut host)
        .iter()
        .all(|(_, r)| r.is_ok()));
    let logical = w.cognition.active_action(id).unwrap().clone();
    assert_eq!(logical.execution, ActionExecution::Offline);
    assert_eq!(logical.invocation_id(), first.invocation_id());
    assert_eq!(logical.due, first.due);
    assert_ne!(logical.token, physical.token);
    assert!(w.complete_behavior(physical.token).is_err());
    assert_eq!(
        w.runtime()
            .registry()
            .get(id)
            .unwrap()
            .intent
            .unwrap()
            .cursor,
        7
    );
    let yaml = serde_yaml_ng::to_string(&w.checkpoint()).unwrap();
    let mut restored = LivingWorld::restore(serde_yaml_ng::from_str(&yaml).unwrap()).unwrap();
    assert_eq!(restored.cognition.active_action(id).unwrap(), &logical);
    assert_eq!(
        restored.cognition.logical_context(id).unwrap().runtime.vars[0],
        graphon_behavior::BgValue::F32(12.)
    );
    ticks(&mut restored, 3);
    assert!(restored.cognition.active_action(id).is_some());
    let partial = restored.cognition.logical_context(id).unwrap();
    assert!(partial.runtime.continuation.is_active());
    let yaml = serde_yaml_ng::to_string(&restored.checkpoint()).unwrap();
    let mut restored = LivingWorld::restore(serde_yaml_ng::from_str(&yaml).unwrap()).unwrap();
    assert_eq!(restored.cognition.logical_context(id).unwrap(), partial);
    if use_loop {
        assert_eq!(partial.runtime.continuation.for_frames.len(), 1);
        // Restoring a logical checkpoint registers scenes without loading their assets.
        let load = restored
            .system
            .residency
            .begin(region(1), ResidencyState::Loading)
            .unwrap();
        restored.system.residency.finish_load(load, &[]).unwrap();
        let mut host = Host::default();
        let results = restored.apply_lod(cfg, &[near], &mut host);
        assert!(results.iter().all(|(_, r)| r.is_ok()), "{results:?}");
        let mid_ticket = restored.cognition.active_action(id).unwrap().clone();
        assert_eq!(mid_ticket.execution, ActionExecution::Online);
        assert_eq!(mid_ticket.invocation_id(), logical.invocation_id());
        let mut mid = graphon_behavior::BgRuntime::from_graph(&graph);
        assert!(restored
            .cognition
            .restore_physical_context(id, asset(1), &graph, &mut mid)
            .unwrap());
        assert_eq!(mid.continuation, partial.runtime.continuation);
        assert_eq!(mid.vars, partial.runtime.vars);
        assert!(restored
            .cognition
            .capture_physical_context(id, asset(1), &graph, &mid)
            .unwrap());
        assert!(restored
            .apply_lod(cfg, &[far], &mut host)
            .iter()
            .all(|(_, r)| r.is_ok()));
    }
    ticks(&mut restored, 1);
    let mut next_physical = graphon_behavior::BgRuntime::from_graph(&graph);
    assert!(restored
        .cognition
        .restore_physical_context(id, asset(1), &graph, &mut next_physical)
        .unwrap());
    assert_eq!(
        next_physical.vars[0],
        graphon_behavior::BgValue::F32(if use_loop { 32. } else { 53. })
    );
    assert!(!next_physical.has_continuation());
    assert!(next_physical.started);
    assert_eq!(
        restored.cognition.facts(id).unwrap().0.get(&asset(9001)),
        Some(&FactValue::Bool(true))
    );
    assert!(restored
        .runtime()
        .registry()
        .get(id)
        .unwrap()
        .intent
        .is_none());
    assert!(restored.cognition.active_action(id).is_none());
    assert!(restored.complete_behavior(logical.token).is_err());
}
