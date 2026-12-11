use graphon_deform::{gpu::pipelines::Stage, solver::schedule::*, DeformableSolverConfig};

#[test]
fn fixed_clock_is_independent_of_render_partition() {
    let config = DeformableSolverConfig::default();
    let dt = f64::from(config.fixed_dt);
    let simulate = |frames: u32| {
        let mut clock = FrameClock::new(&config, 8).unwrap();
        let mut position = 0.0;
        let mut velocity = 0.0;
        let mut ticks = Vec::new();
        for _ in 0..frames {
            clock
                .advance(&config, dt * 120.0 / f64::from(frames), |tick| {
                    ticks.push(tick.index);
                    velocity += -9.81 * tick.dt;
                    position += velocity * tick.dt;
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(ticks.len(), 120);
        (ticks, position, velocity)
    };
    assert_eq!(simulate(60), simulate(120));
    assert_eq!(simulate(120), simulate(288));
}

#[test]
fn catch_up_retains_debt_and_rejects_bad_inputs() {
    let config = DeformableSolverConfig::default();
    let dt = f64::from(config.fixed_dt);
    let mut clock = FrameClock::new(&config, 2).unwrap();
    assert!(clock.advance(&config, f64::NAN, |_| Ok(())).is_err());
    let report = clock.advance(&config, 5.0 * dt, |_| Ok(())).unwrap();
    assert_eq!(report.steps, 2);
    assert!((report.pending_seconds - 3.0 * dt).abs() < 1e-12);
    assert_eq!(clock.advance(&config, 0.0, |_| Ok(())).unwrap().steps, 2);
    assert_eq!(
        clock.advance(&config, 0.0, |_| Ok(())).unwrap().total_ticks,
        5
    );
    assert_eq!(clock.advance(&config, 0.0, |_| Ok(())).unwrap().steps, 0);
    assert!(clock
        .advance(&config, dt, |_| Err("failure".into()))
        .is_err());
    assert_eq!(
        clock
            .advance(&config, 0.0, |tick| {
                assert_eq!(tick.index, 5);
                Ok(())
            })
            .unwrap()
            .total_ticks,
        6
    );
    assert!(FrameClock::new(&config, 0).is_err());
    for bad in [
        DeformableSolverConfig {
            fixed_dt: 1.0,
            ..config
        },
        DeformableSolverConfig {
            substeps: 17,
            ..config
        },
        DeformableSolverConfig {
            iterations: 65,
            ..config
        },
    ] {
        assert!(bad.validate().is_err());
    }
}

#[test]
fn realtime_budget_prevents_catch_up_spiral_and_preserves_fixed_dt() {
    let config = DeformableSolverConfig::default();
    let dt = f64::from(config.fixed_dt);
    let mut clock = FrameClock::new(&config, 8).unwrap();
    // High FPS: fractional time is not discarded.
    for expected in [0, 1] {
        let (elapsed, dropped) = clock.limit_realtime_elapsed(dt * 0.5, 1);
        assert_eq!(dropped, 0.0);
        let report = clock
            .advance(&config, elapsed, |tick| {
                assert_eq!(tick.dt, dt);
                Ok(())
            })
            .unwrap();
        assert_eq!(report.steps, expected);
    }
    for _ in 0..60 {
        let (elapsed, dropped) = clock.limit_realtime_elapsed(dt * 6.0, 1);
        assert!((dropped - dt * 5.0).abs() < 1e-12);
        let report = clock.advance(&config, elapsed, |_| Ok(())).unwrap();
        assert_eq!(report.steps, 1);
        assert!(report.pending_seconds < dt);
    }
    let (elapsed, dropped) = clock.limit_realtime_elapsed(dt * 2.0, 2);
    assert_eq!(dropped, 0.0);
    assert_eq!(
        clock.advance(&config, elapsed, |_| Ok(())).unwrap().steps,
        2
    );
}

#[test]
fn realtime_debt_survives_uncapped_render_and_gpu_backpressure() {
    let config = DeformableSolverConfig::default();
    let dt = f64::from(config.fixed_dt);
    for fps in [60u32, 120, 144, 240, 360] {
        let mut clock = FrameClock::new(&config, 8).unwrap();
        let mut discarded = 0.0;
        for frame in 0..fps * 4 {
            discarded += clock
                .queue_realtime_elapsed(dt * 60.0 / f64::from(fps), 3)
                .unwrap();
            // Periodic stalls model asynchronous GPU or topology completion.
            if frame % 17 < 3 {
                continue;
            }
            clock.advance(&config, 0.0, |_| Ok(())).unwrap();
        }
        let report = clock.advance(&config, 0.0, |_| Ok(())).unwrap();
        assert_eq!(report.total_ticks, 240, "{fps} FPS");
        assert_eq!(discarded, 0.0);
    }
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let dropped = clock.queue_realtime_elapsed(1.0, 2).unwrap();
    assert!((dropped - 0.75).abs() < 1e-12);
    assert_eq!(clock.ready_steps(), 2);
    assert_eq!(clock.advance(&config, 0.0, |_| Ok(())).unwrap().steps, 2);
    assert!(clock.report().pending_seconds > dt);
}

#[test]
fn debt_priority_and_shared_catchup_budget_preserve_fixed_ticks() {
    let config = DeformableSolverConfig::default();
    let dt = f64::from(config.fixed_dt);
    let mut delayed = FrameClock::new(&config, 8).unwrap();
    let mut on_time = FrameClock::new(&config, 8).unwrap();
    assert_eq!(delayed.queue_realtime_elapsed(5.5 * dt, 1).unwrap(), 0.0);
    assert_eq!(on_time.queue_realtime_elapsed(0.5 * dt, 1).unwrap(), 0.0);
    assert_eq!(delayed.overdue_ticks(), 5);
    assert_eq!(on_time.overdue_ticks(), 0);
    assert_eq!(delayed.realtime_step_budget(dt * 0.5, 0, 3), 4);
    assert_eq!(delayed.realtime_step_budget(dt * 0.5, 1, 3), 3);
    assert_eq!(delayed.realtime_step_budget(dt * 0.5, 2, 3), 2);
    assert_eq!(delayed.realtime_step_budget(dt * 0.5, 3, 3), 1);
    let budget = delayed.realtime_step_budget(dt * 0.5, 0, 2);
    assert_eq!(budget, 3);
    delayed.queue_realtime_elapsed(dt * 0.5, budget).unwrap();
    let r = delayed.advance(&config, 0.0, |_| Ok(())).unwrap();
    assert_eq!(r.steps, 3);
    let remaining_extra = 2u32.saturating_sub(r.steps.saturating_sub(1));
    let budget = on_time.realtime_step_budget(dt * 0.5, 0, remaining_extra);
    assert_eq!(budget, 1);
    on_time.queue_realtime_elapsed(dt * 0.5, budget).unwrap();
    assert_eq!(on_time.advance(&config, 0.0, |_| Ok(())).unwrap().steps, 1);
    assert_eq!(delayed.overdue_ticks(), 3);
    assert_eq!(delayed.realtime_step_budget(0.0, 0, 0), 1);
    assert_eq!(delayed.realtime_step_budget(0.0, 0, 3), 3);
    delayed.queue_realtime_elapsed(0.0, 3).unwrap();
    assert_eq!(
        delayed
            .advance(&config, 0.0, |_| Ok(()))
            .unwrap()
            .total_ticks,
        6
    );
    assert_eq!(delayed.overdue_ticks(), 0);
}

#[test]
fn upstream_order_and_dat_binding_selection() {
    use HookPoint::*;
    use SolverCommand::*;
    use Stage::*;
    let config = DeformableSolverConfig {
        substeps: 1,
        iterations: 1,
        ..Default::default()
    };
    let counts = TopologyCounts {
        vertices: 65,
        faces: 1,
        hinges: 2,
        edges: 3,
        tets: 1,
        ..Default::default()
    };
    let plan = StepPlan::new(counts, config, 16384, true, 0, 65535).unwrap();
    let mut commands = Vec::new();
    plan.visit(|command| commands.push(command));
    let sub = SubstepContext {
        substep: 0,
        iteration: None,
    };
    let iter = SubstepContext {
        substep: 0,
        iteration: Some(0),
    };
    assert_eq!(
        commands,
        vec![
            Direct(Prepare, 2),
            Direct(HashClear, 256),
            Direct(HashInsert, 1),
            Direct(HashQuery, 2),
            Direct(HashClearEE, 256),
            Direct(HashInsertEE, 1),
            Direct(HashQueryEE, 1),
            Direct(BuildIndirect, 1),
            Direct(DatInit, 2),
            Indirect {
                stage: DatVtTrunc,
                offset: 0,
                prediction: true
            },
            Indirect {
                stage: DatEeTrunc,
                offset: 16,
                prediction: true
            },
            Direct(DatApplyPred, 2),
            Hook(AfterPredict, sub),
            Direct(VertexGrad, 2),
            Direct(ElasticGrad, 1),
            Direct(TetElastic, 1),
            Hook(AfterElastic, iter),
            Indirect {
                stage: VtContactGrad,
                offset: 0,
                prediction: false
            },
            Indirect {
                stage: EeContactGrad,
                offset: 16,
                prediction: false
            },
            Hook(AfterContact, iter),
            NeuralCycle,
            Direct(DatInit, 2),
            Indirect {
                stage: DatVtTrunc,
                offset: 0,
                prediction: false
            },
            Indirect {
                stage: DatEeTrunc,
                offset: 16,
                prediction: false
            },
            Direct(DatApply, 2),
            Hook(AfterApply, iter),
            CommitScale,
            Direct(FinishStep, 2),
            Hook(AfterSubstep, sub),
        ]
    );
}

#[test]
fn empty_contacts_and_broadphase_rebuild() {
    use SolverCommand::*;
    use Stage::*;
    let config = DeformableSolverConfig {
        substeps: 2,
        iterations: 3,
        ..Default::default()
    };
    let counts = TopologyCounts {
        vertices: 1,
        ..Default::default()
    };
    let plan = StepPlan::new(counts, config, 16384, true, 2, 65535).unwrap();
    let mut commands = Vec::new();
    plan.visit(|command| commands.push(command));
    assert_eq!(
        commands
            .iter()
            .filter(|c| **c == Direct(BuildIndirect, 1))
            .count(),
        6
    );
    assert_eq!(commands.iter().filter(|c| **c == NeuralCycle).count(), 6);
    assert_eq!(commands.iter().filter(|c| **c == CommitScale).count(), 6);
    assert_eq!(
        commands
            .iter()
            .filter(|c| **c == Direct(FinishStep, 1))
            .count(),
        2
    );
    assert!(!commands.iter().any(|c| matches!(
        c,
        Direct(
            HashInsert
                | HashQuery
                | HashClearEE
                | HashInsertEE
                | HashQueryEE
                | ElasticGrad
                | TetElastic
                | RodElastic
                | RodTwistGrad
                | RodOrient,
            _
        ) | Indirect {
            stage: VtContactGrad | EeContactGrad | DatEeTrunc,
            ..
        }
    )));
    assert!(StepPlan::new(counts, config, 16384, true, 0, 1).is_err());
}

#[test]
fn rod_stages_wrap_the_shared_optimizer_update() {
    use HookPoint::*;
    use SolverCommand::*;
    use Stage::*;
    let config = DeformableSolverConfig {
        substeps: 1,
        iterations: 3,
        ..Default::default()
    };
    let counts = TopologyCounts {
        vertices: 3,
        edges: 2,
        rod_segments: 2,
        rod_bends: 1,
        ..Default::default()
    };
    let plan = StepPlan::new(counts, config, 16384, false, 0, 65535).unwrap();
    let mut commands = Vec::new();
    plan.visit(|command| commands.push(command));
    let elastic = commands
        .iter()
        .position(|command| *command == Direct(RodElastic, 1))
        .unwrap();
    let after_elastic = commands
        .iter()
        .position(|command| matches!(command, Hook(AfterElastic, _)))
        .unwrap();
    let apply = commands
        .iter()
        .position(|command| *command == Direct(DatApply, 1))
        .unwrap();
    let after_apply = commands
        .iter()
        .rposition(|command| matches!(command, Hook(AfterApply, _)))
        .unwrap();
    let twist = commands
        .iter()
        .position(|command| *command == Direct(RodTwistGrad, 1))
        .unwrap();
    let orient = commands
        .iter()
        .position(|command| *command == Direct(RodOrient, 1))
        .unwrap();
    let finish = commands
        .iter()
        .position(|command| *command == Direct(FinishStep, 1))
        .unwrap();
    assert!(elastic < after_elastic);
    assert!(apply < after_apply && after_apply < twist && twist < orient && orient < finish);
    assert_eq!(
        commands
            .iter()
            .filter(|command| **command == Direct(RodTwistGrad, 1))
            .count(),
        1
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| **command == Direct(RodOrient, 1))
            .count(),
        1
    );
}

#[test]
fn damage_stages_run_after_finish_step() {
    use SolverCommand::*;
    use Stage::*;
    let config = DeformableSolverConfig {
        substeps: 2,
        iterations: 1,
        ..Default::default()
    };
    let counts = TopologyCounts {
        vertices: 8,
        faces: 6,
        hinges: 3,
        edges: 9,
        damage_faces: 6,
        damage_edges: 9,
        damage_hinges: 3,
        ..Default::default()
    };
    let plan = StepPlan::new(counts, config, 16384, true, 0, 65535).unwrap();
    let mut commands = Vec::new();
    plan.visit(|command| commands.push(command));

    assert_eq!(
        commands
            .iter()
            .filter(|command| **command == Direct(TearPlastic, 1))
            .count(),
        2
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| **command == Direct(TearEdges, 1))
            .count(),
        2
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| **command == Direct(TearHinges, 1))
            .count(),
        2
    );

    for substep in 0..2 {
        let finish = commands
            .iter()
            .position(|command| {
                *command
                    == Hook(
                        HookPoint::AfterSubstep,
                        SubstepContext {
                            substep,
                            iteration: None,
                        },
                    )
            })
            .unwrap();
        let prefix = &commands[..finish];
        let last_finish = prefix
            .iter()
            .rposition(|command| *command == Direct(FinishStep, 1))
            .unwrap();
        let tear = prefix
            .iter()
            .rposition(|command| *command == Direct(TearPlastic, 1))
            .unwrap();
        let edges = prefix
            .iter()
            .rposition(|command| *command == Direct(TearEdges, 1))
            .unwrap();
        let hinges = prefix
            .iter()
            .rposition(|command| *command == Direct(TearHinges, 1))
            .unwrap();
        assert!(last_finish < tear && tear < edges && edges < hinges);
    }
}

#[test]
fn spread_owner_ticks_preserves_realtime_at_high_render_rates() {
    use graphon_deform::solver::schedule::realtime_owner_slots;
    let config = DeformableSolverConfig::default();
    let dt = f64::from(config.fixed_dt);
    for fps in [60, 120, 144, 180, 240, 360] {
        let elapsed = 1.0 / f64::from(fps);
        let mut clocks: Vec<_> = (0..3)
            .map(|_| FrameClock::new(&config, 8).unwrap())
            .collect();
        let mut peak_ticks = 0;
        for _ in 0..fps * 4 {
            let mut ids = [0, 1, 2];
            ids.sort_by_key(|&i| std::cmp::Reverse(clocks[i].overdue_ticks()));
            let mut slots = realtime_owner_slots(elapsed, dt, 3);
            let mut ticks = 0;
            for i in ids {
                let c = &mut clocks[i];
                assert_eq!(c.queue_realtime_elapsed(elapsed, 2).unwrap(), 0.0);
                if c.ready_steps() != 0 && (slots > 0 || c.overdue_ticks() >= 2) {
                    slots = slots.saturating_sub(1);
                    ticks += c.advance(&config, 0.0, |_| Ok(())).unwrap().steps;
                }
                assert!(c.report().pending_seconds < 2.0 * dt + 1e-9);
            }
            peak_ticks = peak_ticks.max(ticks);
        }
        let expected = (4.0 / dt).floor() as u64;
        for c in &clocks {
            assert!(c.report().total_ticks + 1 >= expected);
        }
        if fps == 180 {
            // Exactly one owner tick per high-refresh frame after startup.
            assert_eq!(peak_ticks, 1);
        }
    }
}
