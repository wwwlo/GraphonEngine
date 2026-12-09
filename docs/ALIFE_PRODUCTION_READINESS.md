# GraphonEngine A-Life — M6 Production Readiness

**Status: implementation in progress; NOT RELEASE APPROVED.** Source changes for stages 31–34 are committed, but no build, unit, integration, Play smoke or performance measurements have been executed for this delivery. Do not mark an acceptance gate green without a recorded command, exit code and logs.

## Scope and ownership contracts

- Project-level opt-in via `SimulationSettings.enabled`; a disabled project must not instantiate autonomous A-Life.
- Persistent `AgentId`, `RegionId`, `AssetUid`, `PortalId`, `SquadId`, `TaskId`; no transient scene entity IDs stored in the core checkpoint.
- Authoring: `.ges` `settings.alife_authoring` version 1, plus `alife_world.yaml`, `alife_cognition.yaml`, `alife_strategic.yaml` and `alife_quests.yaml` beside active `.gproj`.
- Checkpoint: `LivingWorldCheckpoint.schema=2`, A-Life save `schema=2`, `.gesave` outer version 1. Newer core schemas are rejected; legacy/default empty A-Life remains valid. Runtime playback depends on migration of mod asset IDs and reconciliation with currently loaded entities.
- Offline changes stay in the logical `AgentRegistry`; Play bridges must perform generation/revision checks, residency pinning and no duplicate materialization.
- Quest hard leases can protect actors, regions, inventory, objects and Smart Terrain slots; they must never be overridden by budget optimization.
- `CognitionCheckpoint` now persists Utility AI context (including threat) across replay; `AdaptiveBudget` is part of the checkpoint.
- Dematerialized NPCs are updated by logical time, not display FPS. Thread scheduling must not alter deterministic counters or event order.

## Stage 31 — Demo acceptance

Fixture: [examples/alife_demo/README.md](../examples/alife_demo/README.md).

- Three independent `.ges` regions, four directed portals, procedural agent prefabs, two hostile factions plus trader.
- Work/rest sites and GOAP, protected NPC, offline combat participants in both opposing regions, economy with supply routes, population spawners, scheduled hazard and rumor.
- Acceptance requires a real Play walk-through: camp → market → factory → camp, unload/reload, confirm preserved NPC state, combat and quest safety. **Not run.**
- Missing high-fidelity visuals or specific `.geb` interactions must be tracked separately from the headless simulation.

## Stage 32 — Conformance and replay

Authored CPU-only tests in `crates/graphon_alife/src/conformance.rs`:
`frame_cadence_equivalence`, `checkpoint_vs_uninterrupted_replay`, `reverse_executor_commit_matches_serial`,
`protected_story_agent_cannot_die_or_cross_quest_region`,
`quest_lease_priority_and_release`, `invalid_schema_fails_without_modifying_running_world`,
`invalid_portal_and_stale_command_fail_closed`, `same_seed_same_canonical_state_and_different_seeds_distinct_streams`, `inventory_owner_unique_after_roundtrip`.
An ignored longer headless scenario is opt-in and not part of quick CI.

Commands (not executed during this change):

```powershell
cargo test --locked -p graphon_alife --lib
cargo run --locked -p graphon_app --bin alife_headless -- --fixture examples/alife_demo --seed 42 --ticks 300 --roundtrip --csv artifacts/alife/fixture.csv
cargo test --locked -p graphon_app --lib world::alife::tests
```

Fault injection still needs explicit Play tests for malformed prefab, region-load timeout/cancellation, async behavior at save barrier, dead targets, broken mod UID remaps and nonempty active bindings. The current headless runner does not exercise graphical or physically coupled systems.

## Stage 33 — Performance

- `StrategicRuntime::auto_engage`: stable spatial cells with nearby candidate search instead of quadratic region-wide pairing.
- `CognitionRuntime::tick_filtered`: bounded min-deadline selection without building a sorted vector of every due agent.
- `AgentRegistry::sync_snapshot_records`: linear merge for bursts of dirty records, incremental replacement for sparse updates.
- `AdaptiveBudget`: logical backlog-dependent expansion up to the configured per-tick limit. By default the original budget is preserved; explicit authoring can lower baseline and allocate burst capacity.
- `BudgetHistory` stores bounded runtime samples and p50/p95/p99 in microseconds; `PerformanceGate` returns `NotMeasured`, `Pass` or `Fail`. No outcome is guessed.
- `alife_headless` emits stable canonical fingerprints, per-tick `wall_us`, `core_us`, due/deferred counts, oldest age and CSV.

Recommended short matrix: 100 and 1,000 agents × 300 logical ticks, seed 42. Opt-in stress: 10,000 and 100,000 agents × 120 ticks. Run each with single core and a worker-count matrix once available; replay fingerprints must be compared separately from wall-clock measurements.

Provisional target: for 1,000 persistent agents and 30–50 active NPCs, **p95 main-thread A-Life ≤2 ms**, no persistent due backlog, and no loss of critical events. Core time and total Play time are not interchangeable. No CPU/OS/build configuration or A/B baseline has yet been measured. **Status: not measured.**

## Stage 34 — Release gate and CI

Manual workflow `.github/workflows/alife-production.yml`:
- `workflow_dispatch` **only**; deliberately does not trigger on commits, honoring the instruction not to run tests now.
- Windows Debug conformance then same-definition headless replay and short 100/1,000 agent profiles.
- Separate 10k/100k stress input; always upload `artifacts/alife/` log/CSV/status files even on failure. The actual command exit code is preserved.
- No Release build, tag, branch merge, reset or deployment step.

Outstanding acceptance gates (all **OPEN** until measured/reviewed):

| Gate | Evidence required |
| --- | --- |
| Source build | Debug `cargo check` / `cargo test` exit=0, full log |
| Core conformance | All relevant tests pass with deterministic fingerprint |
| Editor authoring | Create/modify `.ges`, undo/redo, asset UID validation, reload |
| Play integration | Visual online/offline transitions, streaming, Behavior Graph bridge and no duplicate entities |
| Save/restore | Real `.gesave` with active travel, combat, trade, LOD and missing mod references |
| Performance | Recorded machine/seed/build, p95/p99, allocations and throughput vs baseline |
| GPU/player smoke | Actual player build and graphic/physics smoke including logs |
| Package/mods | UID migration and mounted assets in bundled player |
| Review | Code review, critical defects closed, rollback instructions documented |

## Operational controls and troubleshooting

- A-Life will not start if disabled in project config; confirm `enabled: true` only in intended demo project.
- Missing `alife_world.yaml`: headless uses `--fixture`; Play requires that file or a scene-authored primary region.
- Invalid UID: check companion `.meta`, project asset roots, scene authoring diagnostics and `.gproj` tag dictionary.
- No NPC renders: inspect `AgentPresentation` prefab UID and loaded region; the logical agent can exist even if no corresponding scene entity was spawned.
- Quest NPC dies: inspect hard lease validity/expiration and direct non-A-Life damage paths; test must confirm both.
- Save fails: inspect asynchronous Behavior tasks and commit barrier; never work around by saving half-completed commands.
- FPS falls: compare `core_us`, worker timings, due-job backlog, materialization cost and GPU separately. Never infer speedup solely from a theoretical algorithm change.
- All replay IDs and RNG inputs must be stable; external callbacks and live physics are not deterministic by default.

No release readiness claim is warranted until every gate above has recorded evidence.
