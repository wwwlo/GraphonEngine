# A-Life vertical slice — M6 / Stage 31

This fixture is isolated from user scenes and requires no proprietary S.T.A.L.K.E.R. content.

## Scene layout

| RegionId | Scene | Purpose |
| --- | --- | --- |
| 1 | `assets/scenes/alife_demo.ges` | Ranger camp, protected shelter, patrol and supply |
| 2 | `assets/scenes/alife_demo_market.ges` | Neutral trader, market and cargo handoff |
| 3 | `assets/scenes/alife_demo_factory.ges` | Bandit territory, hazard and contested salvage |

Assets include `assets/prefabs/alife_demo_{guard,bandit,trader}.gesp` and stable `.meta` UIDs.

**Play setup:** enable `project.alife.enabled` in the active `.gproj`, open the camp scene, and copy these four authored YAML files beside the active project file:

- `alife_world.yaml`: persistent agent roster and bidirectional region portals.
- `alife_cognition.yaml`: work/rest GOAP, needs, Smart Terrain claims.
- `alife_strategic.yaml`: factions, offline combat, markets, caravans, populations, squads and hazards.
- `alife_quests.yaml`: hard quest protection for trader AgentId 105.

The Editor A-Life panel is opt-in with the project setting. `.ges` stores authored UID references, not runtime instances. `.gesave` stores the persistent simulated world. The demo uses a procedural cube visual for each NPC; animation, detailed attacks and interactions depend on authored Behavior Graphs.

**Headless replay:** the same four definitions are read by:

```powershell
cargo run --locked -p graphon_app --bin alife_headless -- --fixture examples/alife_demo --seed 42 --ticks 300 --roundtrip --csv artifacts/alife/fixture.csv
```

To compare deterministic replay, repeat the command using the same seed and verify the `fingerprint` output. This runner does not instantiate Play entities or run GPU rendering, physics, or animation. It is not a substitute for in-editor Play and region-streaming acceptance.

**Region visits:** load camp, visit market, then factory, leave factory, inspect A-Life debugger's world events and agent state, return after many logical ticks. Observe spawn, supply, threats, Utility AI, worker claims, territory status and preserved quest actor. Online visuals are intentionally minimal.

The `.meta` files carry stable UID and kind; the asset scanner fills optional source fingerprint fields. No existing project files or scenes are overwritten by this fixture.
