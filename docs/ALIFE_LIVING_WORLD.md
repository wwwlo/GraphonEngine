# A-Life: living world (6–10)

Headless implementation in graphon_alife. No new dependencies.

- navigation.rs: directed region/portal graph, stable Dijkstra, class masks, danger weights, topology revision and bounded route cache. Portal data includes local exit/entry positions and travel duration. Authoring marker/.genav baking and intra-region node graph are not yet integrated.
- OfflineTravel: fixed-tick progress, health/load modifiers, portal closure/replan, explicit waiting/arrival/unreachable. Crossing is abstract; positions change on entry. Local approach to exit, continuous local movement and traffic arbitration are not implemented.
- residency.rs: region state machine, unique ownership, generation tokens, pins, transactional backend attach/detach. Backend contract requires atomic failure and owner-thread commit. Actual async scene loading, physics/navmesh/assets and additive World adapter remain open.
- lod.rs: five tiers, distance/critical/visibility/audibility/override, residency guard, online budget, dwell, hysteresis, staged changes and region spatial cells. Critical promotion may exceed ordinary budget. Decision frequency integration with Scheduler and incremental dirty updates remain open; current LivingWorld refreshes spatial membership per tick.
- bridge.rs: safe-position and visibility callbacks, generation-checked lifecycle, entity reverse map, pins, spawn/despawn rollback and separate terminal retirement. Backend must supply real prefab, NavMesh and physics/Behavior integration. Inventory, animation and intent fields are future subsystems; not claimed complete.
- living_world.rs: session-owned coordinator, per-committed-tick offline movement, LOD transitions via backend, persistent registry authority. No automatic World::update hook yet. Travel checkpoint persistence and active binding reconciliation on save/load remain open. No gameplay smoke has been run.

Tests in crates/graphon_alife/tests/living_world.rs cover three-region routes and closures, FPS parity, 100 residency cycles and rollback, 100 logical materialization cycles with mock backend, health/task retention and LOD boundaries. Mock backend is not an engine integration test.

Run cargo test --locked -p graphon_alife. Desktop Commander offline at implementation; compilation and tests not confirmed.
