# Node Wire Routing

Editor-wide setting: File → Settings → Basic → Window → Graph links (`Файл → Настройки → Основные → Окно → Связи графов`). Spline remains the backward-compatible default; Manhattan uses 90-degree turns and Subway uses 45-degree diagonal sections. Both angular styles use a 6-point corner radius, adjusted to graph zoom. Changes apply immediately and are persisted in `editor_settings.yaml` under `ui.wire_routing` (`spline`, `manhattan`, `subway`). Missing or unknown values safely use Spline. Prefab Mode restores the global choice without reverting it.

## Implementation

- Shader Graph (including function and Reroute pins), Behavior Graph, Render Graph, Animation Machine, and A-Life region topology use the same setting. The actual world-space visualization is untouched. No graph topology, asset serialization format, shader generation, or runtime behavior is changed by a style switch.
- Vendored egui-snarl uses a shared cached route for Manhattan/Subway paint, picking, and pending connection previews; rounded corners and reverse, steep, short, and coincident endpoints are handled. Spline obstacle detours keep their original appearance, except hover no longer changes the route and hit testing follows the actual smoothed curve. Double-click Reroute inserts into the visible hovered wire rather than the endpoint chord.
- Render Graph connector anchors follow zoom, and feedback remains dashed. Animation Machine/A-Life arrows, labels and hit testing follow the actual polyline; reverse transitions, parallel lanes and self-loops are preserved.
- The new angular modes do not automatically route around obstacles. Bundling and configurable radius/thickness are outside the requested three-style change.

## Verification

- Independent implementation in three GPT-6.2 Astra high scopes plus separate read-only review. Vendor RED: new style absent at compile time; old spline detour hit reproduced on curved part. Vendor GREEN: 12 passed, 0 failed.
- App targeted tests: eight passed (preferences round trip, unknown style preserves camera, actual clicks without graph edits, Prefab Mode, Render Graph zoom, routed directional transitions, Shader Graph double-click positive and negative witnesses). The initial app build corrected two Rust 2021 let-chain errors.
- Full app suite from crate CWD: 2507 passed, two failed, 40 ignored, 11 filtered. `project_window_visible_headless` passes serial recheck; `texture_param_window_does_not_grow` is the known pre-existing foliage failure with identical width sequence. Nine texture picker tests passed in isolated CWD, one GPU test ignored. Crystal import excluded to avoid modifying actual assets. The interrupted root-CWD run had baseline-reproducible UI fixture lookup failures; fixture files created by that attempt were moved into the QA archive.
- QA archive: `C:\Users\Lis\GraphonEngine-QA-archive\2026-12-31\wire-routing`. Full test log `full-suite-correct-cwd.log`, focused `focused.log`, project/picker rechecks, build logs and protected hashes.

Official Debug (`target/debug/graphon_app.exe`) built in 4m 39s, exit 0. SHA256: `700B969291DD9037A5ED19F58D47595B107A72199F2597FFF324038D3E35FAE4`. Four protected originals (terrain scene, its metadata, profiler CSV and real editor settings) are byte-identical to their pre-task state. `git diff --check` passes. No commit/push performed.
Final strengthened app tests (including actual plotted directions on Reroute-to-Reroute wires) rebuilt and ran directly: 8 passed, 0 failed (inal-focused.log). The wrapper appended cargo options after the test executable separator; direct executable invocation avoided that runner issue.
