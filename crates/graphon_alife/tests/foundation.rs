use graphon_alife::*;
use std::time::Duration;

fn id(raw: u64) -> AgentId {
    AgentId::new(raw).unwrap()
}
fn region(raw: u64) -> RegionId {
    RegionId::new(raw).unwrap()
}
fn spawn(registry: &mut AgentRegistry) -> AgentId {
    registry
        .spawn(AssetUid::new(1).unwrap(), region(1), 100.0)
        .unwrap()
}
fn config(budget: u32) -> SimulationConfig {
    SimulationConfig::try_new(SimulationSettings {
        enabled: true,
        seed: 42,
        max_work_per_tick: budget,
        ..Default::default()
    })
    .unwrap()
}
fn slot(raw: u32) -> ClaimKey {
    ClaimKey {
        object: SmartObjectId::new(1).unwrap(),
        slot: raw,
    }
}

#[test]
fn registry_round_trip_10000_and_tombstones() {
    let mut registry = AgentRegistry::default();
    let faction = FactionId::new(2).unwrap();
    let squad = SquadId::new(3).unwrap();
    for i in 1..=10_000 {
        let agent = spawn(&mut registry);
        assert_eq!(agent, id(i));
        registry
            .set_membership(agent, 0, Some(faction), Some(squad))
            .unwrap();
        if i > 1 {
            registry.set_target(agent, 1, Some(id(1))).unwrap();
        }
    }
    registry.set_claim(id(1), 1, Some(slot(0))).unwrap();
    registry
        .set_task(id(1), 2, Some(TaskId::new(1).unwrap()))
        .unwrap();
    registry.kill(id(1), 3).unwrap();
    registry.remove(id(1), 4).unwrap();
    assert_eq!(registry.claim_owner(slot(0)), None);
    assert_eq!(registry.by_region(region(1)).count(), 9999);
    assert_eq!(registry.by_faction(faction).count(), 9999);
    assert_eq!(registry.by_squad(squad).count(), 9999);
    assert!(registry.records().all(|r| r.target.is_none()));
    let before = registry.checkpoint();
    let yaml = serde_yaml_ng::to_string(&before).unwrap();
    let decoded: RegistryCheckpoint = serde_yaml_ng::from_str(&yaml).unwrap();
    let mut restored = AgentRegistry::restore(decoded).unwrap();
    assert_eq!(restored.checkpoint(), before);
    assert_eq!(restored.get(id(1)).unwrap().life(), LifeState::Removed);
    assert_eq!(restored.by_squad(squad).count(), 9999);
    assert_eq!(spawn(&mut restored), id(10001));
    assert_eq!(
        restored.register(AgentRecord::new(
            id(1),
            AssetUid::new(1).unwrap(),
            region(1),
            1.0
        )),
        Err(RegistryError::DuplicateId)
    );
}

#[test]
fn load_rejects_bad_ids_links_claims_and_health() {
    let mut registry = AgentRegistry::default();
    spawn(&mut registry);
    spawn(&mut registry);
    let valid = registry.checkpoint();
    let mut duplicate = valid.clone();
    duplicate.agents.push(duplicate.agents[0].clone());
    assert!(matches!(
        AgentRegistry::restore(duplicate),
        Err(RegistryError::DuplicateId)
    ));
    let mut dangling = valid.clone();
    dangling.agents[0].target = Some(id(99));
    assert!(matches!(
        AgentRegistry::restore(dangling),
        Err(RegistryError::InvalidReference)
    ));
    let mut conflict = valid.clone();
    conflict.agents[0].claim = Some(slot(0));
    conflict.agents[1].claim = Some(slot(0));
    assert!(matches!(
        AgentRegistry::restore(conflict),
        Err(RegistryError::ClaimOccupied)
    ));
    let mut nan = valid.clone();
    nan.agents[0].health = f32::NAN;
    assert!(AgentRegistry::restore(nan).is_err());
    let mut cursor = valid;
    cursor.next_id = 2;
    assert!(AgentRegistry::restore(cursor).is_err());
}

#[test]
fn transition_rollback_generation_and_revision_guards() {
    let mut registry = AgentRegistry::default();
    let agent = spawn(&mut registry);
    let first = registry
        .begin_transition(agent, 0, LifeState::Activating)
        .unwrap();
    registry.finish_transition(first, false).unwrap();
    let second = registry
        .begin_transition(agent, 2, LifeState::Activating)
        .unwrap();
    assert_ne!(first.generation, second.generation);
    assert_eq!(
        registry.finish_transition(first, true),
        Err(RegistryError::StaleTransition)
    );
    registry.finish_transition(second, true).unwrap();
    assert_eq!(
        registry.set_claim(agent, 3, Some(slot(0))),
        Err(RegistryError::StaleRevision)
    );
    let third = registry
        .begin_transition(agent, 4, LifeState::Deactivating)
        .unwrap();
    registry.kill(agent, 5).unwrap();
    assert_eq!(
        registry.finish_transition(third, false),
        Err(RegistryError::StaleTransition)
    );
    assert_eq!(registry.get(agent).unwrap().life(), LifeState::Dead);
}

fn fixture(budget: u32, count: u64) -> SimulationRuntime {
    let mut runtime = SimulationRuntime::new(config(budget), AgentRegistry::default());
    for i in 1..=count {
        let agent = runtime
            .spawn(AssetUid::new(1).unwrap(), region(1), 100.0)
            .unwrap();
        runtime
            .schedule(ScheduledJob {
                agent,
                due: SimulationTick::new(1),
                priority: (i % 3) as i32,
                interval: 1,
            })
            .unwrap();
    }
    runtime
}

fn evaluate(job: &EvaluationJob) -> Action {
    Action::SetLocation {
        region: region(1),
        position: [(job.random(7, 0) % 1000) as f32, 0.0, 0.0],
    }
}

fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |state, byte| {
        (state ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

fn replay(fps: u64) -> (Vec<CommitEvent>, u64, RuntimeCheckpoint) {
    let mut runtime = fixture(7, 24);
    let mut log = Vec::new();
    let mut reports = Vec::new();
    for frame in 0..fps * 4 {
        // Cumulative integer boundaries produce exactly four seconds at each FPS.
        let dt = (frame + 1) * 1_000_000_000 / fps - frame * 1_000_000_000 / fps;
        runtime
            .advance_into(
                Duration::from_nanos(dt),
                &mut SerialExecutor,
                evaluate,
                &mut reports,
            )
            .unwrap();
        log.extend(reports.drain(..).flat_map(|report| report.events));
    }
    let saved = runtime.checkpoint();
    let bytes = serde_yaml_ng::to_string(&saved).unwrap();
    (log, hash(bytes.as_bytes()), saved)
}

#[test]
fn fps_30_60_144_same_log_and_hash_under_budget() {
    let a = replay(30);
    assert_eq!(a, replay(60));
    assert_eq!(a, replay(144));
    assert_eq!(a.2.clock.tick, SimulationTick::new(40));
    // The work budget is intentionally insufficient; due jobs survive overload.
    assert!(a.2.jobs.iter().any(|job| job.due <= a.2.clock.tick));
}

#[test]
fn pause_scale_debt_and_save_resume() {
    let mut runtime = fixture(8, 8);
    let mut reports = Vec::new();
    runtime.set_time_scale_ppm(1_500_000).unwrap();
    runtime
        .advance_into(
            Duration::from_secs(2),
            &mut SerialExecutor,
            evaluate,
            &mut reports,
        )
        .unwrap();
    assert_eq!(runtime.clock().tick().get(), 8);
    assert_eq!(runtime.clock().pending_ticks(), 22);
    runtime.set_paused(true);
    let saved = runtime.checkpoint();
    runtime
        .advance_into(
            Duration::from_secs(20),
            &mut SerialExecutor,
            evaluate,
            &mut reports,
        )
        .unwrap();
    assert_eq!(runtime.checkpoint(), saved);
    let yaml = serde_yaml_ng::to_string(&saved).unwrap();
    let mut restored = SimulationRuntime::restore(serde_yaml_ng::from_str(&yaml).unwrap()).unwrap();
    runtime.set_paused(false);
    restored.set_paused(false);
    let mut other = Vec::new();
    while runtime.clock().pending_ticks() > 0 {
        runtime
            .advance_into(Duration::ZERO, &mut SerialExecutor, evaluate, &mut reports)
            .unwrap();
        restored
            .advance_into(Duration::ZERO, &mut SerialExecutor, evaluate, &mut other)
            .unwrap();
        assert_eq!(reports, other);
    }
    assert_eq!(runtime.checkpoint(), restored.checkpoint());
    assert_eq!(runtime.clock().tick().get(), 30);
}

#[test]
fn claims_death_and_snapshot_conflicts_are_stable() {
    let mut runtime = fixture(64, 64);
    // All actors contend for one slot, except actor 2 who kills actor 3.
    // Priorities are 2, 1, 0: actor 2 executes before actor 3.
    let mut reports = Vec::new();
    runtime
        .advance_into(
            Duration::from_millis(100),
            &mut SerialExecutor,
            |job| {
                if job.scheduled.agent == id(2) {
                    Action::Kill {
                        target: id(3),
                        expected_revision: job.snapshot.get(id(3)).unwrap().revision,
                    }
                } else {
                    Action::SetClaim(Some(slot(0)))
                }
            },
            &mut reports,
        )
        .unwrap();
    assert_eq!(
        runtime.registry().get(id(3)).unwrap().life(),
        LifeState::Dead
    );
    assert!(runtime.scheduler().jobs().all(|job| job.agent != id(3)));
    assert_eq!(runtime.registry().claim_owner(slot(0)), Some(id(5)));
    let events = &reports[0].events;
    assert_eq!(events.iter().filter(|e| e.result.is_ok()).count(), 2);
    assert_eq!(
        events
            .iter()
            .find(|e| e.command.actor == id(3))
            .unwrap()
            .result,
        Err(RegistryError::StaleRevision)
    );
}

#[test]
fn worker_failure_retains_tick_and_cursors() {
    let mut runtime = fixture(10, 4);
    let mut reports = Vec::new();
    let before = runtime.checkpoint();
    let result = runtime.advance_into(
        Duration::from_millis(100),
        &mut SerialExecutor,
        |_| panic!("injected evaluator failure"),
        &mut reports,
    );
    assert_eq!(
        result,
        Err(RuntimeError::Evaluation(EvaluationError::WorkerFailed))
    );
    assert_eq!(runtime.clock().tick(), SimulationTick::ZERO);
    assert_eq!(runtime.clock().pending_ticks(), 1);
    assert_eq!(runtime.checkpoint().registry, before.registry);
    assert_eq!(runtime.checkpoint().jobs, before.jobs);
    assert!(reports.is_empty());
    runtime
        .advance_into(Duration::ZERO, &mut SerialExecutor, evaluate, &mut reports)
        .unwrap();
    assert_eq!(runtime.clock().tick().get(), 1);
}
