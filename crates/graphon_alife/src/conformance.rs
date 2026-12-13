//! Headless conformance/replay/fault suites. Intentionally CPU-only.
//! These are authored tests; execution is not implicit at build or import.
#![cfg(test)]
use crate::*;
use std::time::Duration;

fn id(raw: u64) -> AgentId {
    AgentId::new(raw).unwrap()
}
fn asset(raw: u64) -> AssetUid {
    AssetUid::new(raw).unwrap()
}
fn region(raw: u64) -> RegionId {
    RegionId::new(raw).unwrap()
}
fn fixture(count: usize, seed: u64) -> LivingWorld {
    let settings = SimulationSettings {
        enabled: true,
        seed,
        max_work_per_tick: 128,
        max_catch_up_ticks: 32,
        ..Default::default()
    };
    let config = SimulationConfig::try_new(settings).unwrap();
    let mut registry = NpcDomain::default();
    for index in 0..count {
        let r = region(1 + ((index / 20) % 3) as u64);
        let mut a = AgentRecord::new(
            id(index as u64 + 1),
            asset(7000201 + (index % 2) as u64),
            r,
            100.0,
        );
        a.position = [(index % 20) as f32, 0.0, ((index / 20) % 20) as f32];
        registry.register(a).unwrap();
    }
    let mut world = LivingWorld::new(SimulationRuntime::new(config, registry));
    for n in 1..=3 {
        let r = region(n);
        world
            .system
            .navigation
            .add_region(RegionDefinition {
                id: r,
                scene: asset(7000100 + n),
            })
            .unwrap();
        world
            .system
            .residency
            .register(r, asset(7000100 + n))
            .unwrap();
    }
    for (i, (from, to)) in [(1, 2), (2, 1), (2, 3), (3, 2)].into_iter().enumerate() {
        world
            .system
            .navigation
            .add_portal(Portal {
                id: PortalId::new(i as u64 + 1).unwrap(),
                from: region(from),
                to: region(to),
                entry: [0.0, 0.0, 0.0],
                exit: [1.0, 0.0, 0.0],
                travel_ticks: 10,
                allowed_classes: u64::MAX,
                danger_cost: 1,
                open: true,
            })
            .unwrap();
    }
    world.initialize_decisions();
    world
}
fn replay(mut world: LivingWorld, frames: &[u64]) -> LivingWorld {
    let mut executor = SerialExecutor;
    let mut reports = Vec::new();
    for &micros in frames {
        world
            .advance(
                Duration::from_micros(micros),
                &mut executor,
                |_| Action::None,
                &mut reports,
            )
            .unwrap();
    }
    world
}
fn digest(world: &LivingWorld) -> String {
    format!("{:?}", world.checkpoint())
}

#[test]
fn frame_cadence_equivalence() {
    // All frame partitions carry identical simulation time, with enough
    // catch-up budget to fully drain the scheduler at each call.
    let a = replay(fixture(40, 11), &vec![100_000; 120]);
    let b = replay(fixture(40, 11), &vec![1_000_000; 12]);
    assert_eq!(digest(&a), digest(&b));
}
#[test]
fn checkpoint_vs_uninterrupted_replay() {
    let baseline = replay(fixture(40, 13), &vec![100_000; 120]);
    let half = replay(fixture(40, 13), &vec![100_000; 60]);
    let yaml = serde_yaml_ng::to_string(&half.checkpoint()).unwrap();
    let checkpoint: LivingWorldCheckpoint = serde_yaml_ng::from_str(&yaml).unwrap();
    let restored = LivingWorld::restore(checkpoint).unwrap();
    let resumed = replay(restored, &vec![100_000; 60]);
    assert_eq!(digest(&baseline), digest(&resumed));
}
#[test]
fn reverse_executor_commit_matches_serial() {
    struct ReverseExecutor;
    impl JobExecutor for ReverseExecutor {
        fn execute<F>(
            &mut self,
            jobs: &mut Vec<EvaluationJob>,
            output: &mut Vec<Result<Action, EvaluationError>>,
            evaluate: F,
        ) where
            F: Fn(&EvaluationJob) -> Action + Send + Sync + 'static,
        {
            output.clear();
            output.resize(jobs.len(), Ok(Action::None));
            for i in (0..jobs.len()).rev() {
                output[i] = Ok(evaluate(&jobs[i]));
            }
            jobs.clear();
        }
    }
    let mut a = fixture(30, 7);
    let mut b = fixture(30, 7);
    let agent = id(1);
    for world in [&mut a, &mut b] {
        let due = SimulationTick::new(1);
        world
            .runtime_mut()
            .schedule(ScheduledJob {
                agent,
                due,
                priority: 3,
                interval: 2,
            })
            .unwrap();
    }
    let mut s = SerialExecutor;
    let mut r = ReverseExecutor;
    let mut reports = Vec::new();
    for _ in 0..50 {
        a.advance(
            Duration::from_millis(100),
            &mut s,
            |job| Action::SetHealth(99.0 - (job.commit_tick.get() % 5) as f32),
            &mut reports,
        )
        .unwrap();
        b.advance(
            Duration::from_millis(100),
            &mut r,
            |job| Action::SetHealth(99.0 - (job.commit_tick.get() % 5) as f32),
            &mut reports,
        )
        .unwrap();
    }
    assert_eq!(digest(&a), digest(&b));
}
#[test]
fn protected_story_agent_cannot_die_or_cross_quest_region() {
    let mut world = fixture(3, 42);
    let now = SimulationTick::ZERO;
    world
        .configure_quests(&[
            QuestLeaseSeed {
                quest: asset(9900),
                owner: id(1),
                constraint: QuestConstraint::Protect(id(1)),
                strength: ConstraintStrength::Hard,
                priority: 100,
                ttl_ticks: 1000,
            },
            QuestLeaseSeed {
                quest: asset(9900),
                owner: id(1),
                constraint: QuestConstraint::Stay(id(1), region(1)),
                strength: ConstraintStrength::Hard,
                priority: 100,
                ttl_ticks: 1000,
            },
        ])
        .unwrap();
    assert!(world.mark_dead(id(1)).is_err());
    assert!(world.set_destination(id(1), region(2), 0, 1, 0).is_err());
    assert!(world.quests.protects(id(1), now));
    assert!(world.runtime().registry().get(id(1)).unwrap().is_alive());
}
#[test]
fn quest_lease_priority_and_release() {
    let mut q = QuestSystem::new();
    let claim = ClaimKey {
        object: SmartObjectId::new(100).unwrap(),
        slot: 0,
    };
    let first = q
        .claim(
            asset(1),
            id(1),
            QuestConstraint::ReserveClaim(claim),
            ConstraintStrength::Hard,
            10,
            SimulationTick::ZERO,
            20,
        )
        .unwrap();
    assert!(q
        .claim(
            asset(2),
            id(2),
            QuestConstraint::ReserveClaim(claim),
            ConstraintStrength::Hard,
            9,
            SimulationTick::ZERO,
            20
        )
        .is_err());
    let second = q
        .claim(
            asset(2),
            id(2),
            QuestConstraint::ReserveClaim(claim),
            ConstraintStrength::Hard,
            11,
            SimulationTick::ZERO,
            20,
        )
        .unwrap();
    assert!(q.release(first).is_err());
    assert!(q.claim_reserved(claim, id(1), SimulationTick::ZERO));
    q.release(second).unwrap();
    assert!(!q.claim_reserved(claim, id(1), SimulationTick::ZERO));
}
#[test]
fn invalid_schema_fails_without_modifying_running_world() {
    let world = fixture(3, 41);
    let initial = digest(&world);
    let mut checkpoint = world.checkpoint();
    checkpoint.schema = u32::MAX;
    assert!(LivingWorld::restore(checkpoint).is_err());
    assert_eq!(initial, digest(&world));
}
#[test]
fn invalid_portal_and_stale_command_fail_closed() {
    let mut world = fixture(3, 53);
    let agent = id(1);
    let revision = world.runtime().registry().get(agent).unwrap().revision;
    assert!(world.set_destination(agent, region(999), 0, 1, 0).is_err());
    let command = Command {
        actor: agent,
        expected_revision: revision.saturating_add(100),
        action: Action::SetHealth(0.0),
    };
    assert!(world.runtime_mut().apply_owner_command(command).is_err());
    assert!(world.runtime().registry().get(agent).unwrap().is_alive());
}
#[test]
fn same_seed_same_canonical_state_and_different_seeds_distinct_streams() {
    let a = replay(fixture(10, 55), &vec![100_000; 25]);
    let b = replay(fixture(10, 55), &vec![100_000; 25]);
    assert_eq!(digest(&a), digest(&b));
    assert_ne!(
        deterministic_random(55, id(1), SimulationTick::new(7), 9, 3),
        deterministic_random(56, id(1), SimulationTick::new(7), 9, 3)
    );
}
#[test]
fn inventory_owner_unique_after_roundtrip() {
    let mut world = fixture(2, 7);
    let item = InventoryItem {
        id: ItemInstanceId::new(3).unwrap(),
        asset: asset(9101),
        quantity: 7,
    };
    let a = id(1);
    let b = id(2);
    let revision = world.runtime().registry().get(a).unwrap().revision;
    world
        .set_inventory(a, revision, vec![item.clone()])
        .unwrap();
    assert_eq!(world.runtime().registry().item_owner(item.id), Some(a));
    let rev_b = world.runtime().registry().get(b).unwrap().revision;
    assert!(world.set_inventory(b, rev_b, vec![item]).is_err());
    let restored = LivingWorld::restore(world.checkpoint()).unwrap();
    assert_eq!(
        restored
            .runtime()
            .registry()
            .item_owner(ItemInstanceId::new(3).unwrap()),
        Some(a)
    );
}
#[test]
#[ignore = "opt-in 1/7/30-day stress; no automated short-job trigger"]
fn long_world_simulation() {
    let mut world = fixture(200, 88);
    let mut executor = SerialExecutor;
    let mut reports = Vec::new();
    // A logical day at 100ms per tick = 864,000 ticks.
    // 3-second input fits the 32-tick catch-up budget with no remaining debt.
    for _ in 0..28_800 {
        world
            .advance(
                Duration::from_secs(3),
                &mut executor,
                |_| Action::None,
                &mut reports,
            )
            .unwrap();
    }
    assert_eq!(world.runtime().clock().tick().get(), 864_000);
}

#[test]
fn mixed_registry_shares_ids_and_restores_legacy_and_generic_records() {
    use graphon_simulation::{
        PersistentEntity, RepresentationPhase, SimulationEntityKind, SimulationProfile,
    };
    let mut registry = NpcDomain::default();
    let npc = registry.spawn(asset(1), region(1), 100.0).unwrap();
    let pose = [1.0; 16];
    let object = registry
        .register_object(
            SimulationEntityKind::Vehicle,
            SimulationProfile::default(),
            SimulationObjectState {
                node_uid: 999,
                region: region(1),
                transform: pose,
            },
        )
        .unwrap();
    assert!(object > npc);
    assert_eq!(
        registry.register(AgentRecord::new(object, asset(1), region(1), 100.)),
        Err(RegistryError::DuplicateId)
    );
    assert_eq!(registry.len(), 1);
    assert_eq!(registry.entity_count(), 2);
    registry
        .confirm_object_residency(object, true, pose)
        .unwrap();
    let yaml = serde_yaml_ng::to_string(&registry.checkpoint()).unwrap();
    let mut restored = NpcDomain::restore(serde_yaml_ng::from_str(&yaml).unwrap()).unwrap();
    assert_eq!(restored.object_for_node(999), Some(object));
    assert_eq!(
        restored
            .object(object)
            .unwrap()
            .lifecycle()
            .representation(),
        RepresentationPhase::Attached
    );
    restored
        .confirm_object_residency(object, false, pose)
        .unwrap();
    restored.destroy_object(object).unwrap();
    assert_eq!(restored.object_for_node(999), None);
    assert!(restored.spawn(asset(1), region(1), 100.).unwrap() > object);
}

#[test]
fn authored_object_registration_batch_is_atomic_and_legacy_compatible() {
    use graphon_simulation::{
        PersistentEntity, RepresentationPhase, SimulationEntityKind, SimulationProfile,
    };
    let mut registry = NpcDomain::default();
    let npc = registry.spawn(asset(1), region(1), 100.).unwrap();
    let before = registry.checkpoint();
    let make = |node_uid, kind| {
        (
            kind,
            SimulationProfile::default(),
            SimulationObjectState {
                node_uid,
                region: region(1),
                transform: [1.; 16],
            },
        )
    };
    let valid = make(90, SimulationEntityKind::Vehicle);
    let invalid = make(90, SimulationEntityKind::Interactive);
    assert_eq!(
        registry.register_resident_objects(vec![valid.clone(), invalid]),
        Err(RegistryError::DuplicateId)
    );
    assert_eq!(registry.checkpoint(), before);
    assert_eq!(
        registry
            .register_resident_objects(vec![valid.clone(), make(91, SimulationEntityKind::Npc)]),
        Err(RegistryError::InvalidRecord)
    );
    assert_eq!(registry.checkpoint(), before);
    let ids = registry
        .register_resident_objects(vec![
            valid,
            make(91, SimulationEntityKind::Interactive),
            make(92, SimulationEntityKind::Procedural),
        ])
        .unwrap();
    assert_eq!(ids[0].get(), npc.get() + 1);
    assert_eq!(registry.entity_count(), 4);
    for id in ids {
        assert_eq!(
            registry.object(id).unwrap().lifecycle().representation(),
            RepresentationPhase::Attached
        );
    }
    let old: SceneAlifeAuthoring =
        serde_yaml_ng::from_str("version: 1\nscene: 1\ncomponents: []\nassets: []\n").unwrap();
    assert!(old.simulation_entities.is_empty());
    let mut author = old;
    author.simulation_entities.push(SceneSimulationEntity {
        node_uid: 90,
        kind: SimulationEntityKind::Vehicle,
        profile: SimulationProfile::default(),
    });
    let yaml = serde_yaml_ng::to_string(&author).unwrap();
    assert_eq!(
        serde_yaml_ng::from_str::<SceneAlifeAuthoring>(&yaml).unwrap(),
        author
    );
    assert!(author.validate(&AssetCatalog::default(), None).valid());
    author
        .simulation_entities
        .push(author.simulation_entities[0].clone());
    assert!(!author.validate(&AssetCatalog::default(), None).valid());
}

#[test]
fn mixed_assembly_relocation_is_atomic_and_invalidates_old_generation() {
    use graphon_simulation::{
        PersistentEntity, RepresentationPhase, SimulationEntityKind, SimulationProfile,
    };
    let mut registry = NpcDomain::default();
    let make = |node_uid, kind| {
        (
            kind,
            SimulationProfile::default(),
            SimulationObjectState {
                node_uid,
                region: region(1),
                transform: [1.; 16],
            },
        )
    };
    let ids = registry
        .register_resident_objects(vec![
            make(90, SimulationEntityKind::Vehicle),
            make(91, SimulationEntityKind::Physical),
        ])
        .unwrap();
    let before = registry.checkpoint();
    let a = registry.object(ids[0]).unwrap().generation();
    let b = registry.object(ids[1]).unwrap().generation();
    let moved = [2.; 16];
    assert_eq!(
        registry.relocate_objects(
            region(1),
            region(2),
            &[(ids[0], a, moved), (ids[1], b - 1, moved)]
        ),
        Err(RegistryError::StaleTransition)
    );
    assert_eq!(registry.checkpoint(), before);
    assert_eq!(
        registry.relocate_objects(
            region(1),
            region(2),
            &[(ids[0], a, moved), (ids[0], a, moved)]
        ),
        Err(RegistryError::DuplicateId)
    );
    assert_eq!(registry.checkpoint(), before);
    assert_eq!(
        registry.relocate_objects(
            region(1),
            region(2),
            &[(ids[0], a, moved), (ids[1], b, [f32::NAN; 16])]
        ),
        Err(RegistryError::InvalidRecord)
    );
    assert_eq!(registry.checkpoint(), before);
    registry
        .relocate_objects(
            region(1),
            region(2),
            &[(ids[0], a, moved), (ids[1], b, moved)],
        )
        .unwrap();
    for (id, generation) in [(ids[0], a), (ids[1], b)] {
        let o = registry.object(id).unwrap();
        assert_eq!(o.generation(), generation + 1);
        assert_eq!(o.payload().region, region(2));
        assert_eq!(o.payload().transform, moved);
        assert_eq!(
            o.lifecycle().representation(),
            RepresentationPhase::Attached
        );
    }
    let after = registry.checkpoint();
    assert_eq!(
        registry.relocate_objects(region(2), region(1), &[(ids[0], a, moved)]),
        Err(RegistryError::StaleTransition)
    );
    assert_eq!(registry.checkpoint(), after);
    let yaml = serde_yaml_ng::to_string(&after).unwrap();
    assert_eq!(
        NpcDomain::restore(serde_yaml_ng::from_str(&yaml).unwrap())
            .unwrap()
            .checkpoint(),
        after
    );
}

#[test]
fn smart_terrain_retires_cross_region_claim_even_without_decision_budget() {
    let mut registry = NpcDomain::default();
    let owner = id(1);
    let agent = AgentRecord::new(owner, asset(1), region(1), 100.0);
    registry.register(agent).unwrap();
    let mut cognition = CognitionRuntime::new(100);
    let terrain = TerrainId::new(1).unwrap();
    let job = TaskId::new(1).unwrap();
    let action = asset(2);
    cognition
        .terrains
        .define(SmartTerrain {
            id: terrain,
            region: region(1),
            entrance: [0.; 3],
            exit: [0.; 3],
            jobs: vec![TerrainJob {
                id: job,
                action,
                capacity: 1,
                priority: 0,
                archetypes: Default::default(),
                factions: Default::default(),
                opens_at: 0,
                closes_at: 0,
                max_threat: 1.,
            }],
        })
        .unwrap();
    let now = SimulationTick::new(1);
    let record = registry.get(owner).unwrap();
    let lease = cognition
        .terrains
        .claim(record, terrain, job, now, 100, 0.)
        .unwrap();
    let token = cognition
        .behavior
        .request(
            owner,
            action,
            None,
            Some(job),
            None,
            ActionExecution::Offline,
            now,
            100,
        )
        .unwrap();
    cognition.behavior.start(token, now).unwrap();
    registry
        .begin_intent(
            owner,
            registry.get(owner).unwrap().revision,
            AgentIntent { action, cursor: 0 },
            Some(job),
        )
        .unwrap();
    let saved = cognition.terrains.checkpoint();
    assert!(TerrainSystem::restore(saved.clone(), |id| registry.get(id).cloned(), now).is_ok());
    registry
        .set_location(
            owner,
            registry.get(owner).unwrap().revision,
            region(2),
            [1., 0., 0.],
        )
        .unwrap();
    assert!(!cognition
        .terrains
        .lease_valid(lease, registry.get(owner).unwrap(), now));
    assert!(matches!(
        TerrainSystem::restore(saved, |id| registry.get(id).cloned(), now),
        Err(TerrainError::Unavailable)
    ));
    cognition.tick(SimulationTick::new(2), 100_000, &mut registry, 0);
    assert!(cognition.terrains.lease(owner).is_none());
    assert!(cognition.active_action(owner).is_none());
    assert!(registry.get(owner).unwrap().intent.is_none());
    assert!(registry.get(owner).unwrap().task.is_none());
    let yaml = serde_yaml_ng::to_string(&cognition.terrains.checkpoint()).unwrap();
    let checkpoint: TerrainCheckpoint = serde_yaml_ng::from_str(&yaml).unwrap();
    assert!(TerrainSystem::restore(
        checkpoint,
        |id| registry.get(id).cloned(),
        SimulationTick::new(2)
    )
    .is_ok());
}
