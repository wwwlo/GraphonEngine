# A-Life acceptance test scene

Open the scene using `examples/alife_demo/run_editor.cmd` from the repository. It selects the isolated test project via GRAPHON_PROJECT and the camp via GRAPHON_SCENE. The main project.gproj and its start scene are not changed. The launcher expects a current Debug build of graphon_app.

## Layout

| Region | Scene | Center X | Test content |
| --- | --- | ---: | --- |
| 1 | assets/scenes/alife_demo.ges | 0 m | Ranger camp, supply depot, cover, work/rest areas |
| 2 | assets/scenes/alife_demo_market.ges | 48 m | Neutral market, protected trader, trade and supplies |
| 3 | assets/scenes/alife_demo_factory.ges | 96 m | Hostile factory, cover, hazards, contested territory |

Each region has its own baked .genav, unique static entity IDs, physical ground slab, and color-coded portals. East gates are cyan, west gates amber. Green and blue pads indicate work and rest. The 8 persistent seed agents use colored physical cube proxies (rangers green, bandits red, trader yellow); additional NPCs can spawn through population rules. No NPC is duplicated in the static scene.

The project automatically reads these YAML definitions in this folder:
- alife_world.yaml: roster, regions, directed portal routes, capacity, LOD and streaming bounds.
- alife_cognition.yaml: work/rest goals, needs, Smart Terrain jobs and claims.
- alife_strategic.yaml: factions, squads, trade, markets, caravans, populations, combat and world events.
- alife_quests.yaml: hard protection of trader AgentId 105.
- alife_names.yaml: optional Russian display names for regions, factions, goals, actions and tasks. Edit names by stable ID; no changes to simulation/save format. Loaded at Play start and save restore. Missing names are shown explicitly.

## Manual Play checklist

1. Run run_editor.cmd, press Play. The active fly camera starts in the camp at [0,7,12]. WASD + mouse; move to market (+48 X) and factory (+96 X). The primary region stays pinned to preserve the observer camera; market/factory can unload.
2. NPC promotion deliberately refuses to materialize in the observer's visible cone or within 15 m. Before entering a new region, fly to its north-side staging point [center X,7,25], look toward +Z (away from the NPCs), and allow the loader/LOD scheduler to work. Then turn back and approach. The automated test uses these same staging positions.
3. Live NPC labels are shown automatically during editor Play (AgentId, faction, region, LOD, HP, fatigue, threat, goal/action/task/target and travel destination/status). Toggle the Russian checkbox Подписи НПС in the A-Life panel to hide them. Labels use current mesh bounds, ignore offline/dead agents, and are limited to 64 nearby bindings within 80 m. This is a debug overlay, not a depth-tested game HUD. In the A-Life editor panel, enable Validation / Simulation debugger and inspect agent IDs, LOD, location, health, goals, claims, market and event counts. Seed agents 102 and 104 have opposing multi-region destinations. Agent 105 is the protected trader. Agent 107 has loot inventory.
4. Save in Play, continue, restore and compare tick, persistent agent count, region ownership, inventory and health. Return to the far west of the camp (X=-20 m) to observe unloading of regions 2 and 3.
5. The scene uses a fly observer, not a fully authored player character or interactive combat animation. Detailed online action execution requires Behavior Graph authoring. Offline strategic simulation and World materialization are independent of those visuals.

## Global navigation graph

Open Вид → Debug-виды → граф A-Life (Ctrl+Shift+G). The A-Life authoring/diagnostics window opens from the adjacent A-Life button (Ctrl+Shift+A); authoring is read-only during Play. Trace collection is explicitly enabled using Запись журнала. In Edit the graph previews project and scene topology; in Play it refreshes every 250 ms from the live NavigationGraph, including unloaded regions, directed portal state, arrivals in progress and waiting agents, territory owners, threat and all living population counts. Click a region to filter the NPC list, a portal to inspect cost/capacity/coordinates, and an NPC to highlight the remaining route. Zoom with the wheel, pan by dragging, fit with Вписать граф; Обновить rereads Edit configuration. The NPC detail list is bounded to 256 rows per filter; aggregate counts are not capped. Read-only diagnostics; topology changes are authored elsewhere.

## Automated checks

From the repository root, with Cargo on PATH:

```powershell
cargo run --locked -p graphon_app --bin alife_scene_smoke -- --bake
cargo run --locked -p graphon_app --bin alife_scene_smoke
```

The first command rebuilds the three navigation assets and verifies a cross-region transit lane. The second runs the actual CPU World in Play: initial materialization, automatic streaming, local online agents in every region, capture of .gesave, restore from disk, return and unload. It is not a GPU rendering or interactive UI test. The save artifact is written to logs/builds/alife_scene_smoke.gesave.

Separate logical replay:

```powershell
cargo run --locked -p graphon_app --bin alife_headless -- --fixture examples/alife_demo --seed 42 --ticks 300 --roundtrip --csv logs/builds/alife_fixture.csv
```

This headless runner does not instantiate Play entities or render/animate them. The real scene smoke above covers World ownership, physics-backed NPC materialization and streaming.
## Validation record - 2026-12-11

Debug editor build exited 0. Scene smoke exited 0: 8 initial agents, 3 initially online; 9 agents after population growth, online NPCs in all three regions, save/restore, both secondary regions unloaded on return. A repeated run recorded a transient UnsafePosition promotion rejection for travelling agent 102; the smoke does not assert that every promotion succeeds. Logical headless replay also exited 0. Graphical interaction, full online Behavior Graph combat and production performance have not been measured. Logs: logs/builds/alife_scene_smoke_verified.log, alife_scene_editor_build.log, alife_scene_headless.log.
