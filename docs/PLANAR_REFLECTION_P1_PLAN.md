# Reflection Plane P1 — implementation contract

> Implementation: parallel scene/editor, material routing, capture scheduling, GPU resource and QA lanes; integrate and verify in master. No worktrees, commit or push without instruction.

## Goal

A reflection plane is an independently transformable scene node with its own enable/scale/shadow controls, and a material can select one plane. Multiple distinct captures must be available in the same frame. Preserve Planar P0 and legacy authored water/graph scenes.

## Contract

- Scene kind `reflection_plane`, stable u64 node ID, group transform and hierarchy lifecycle. Plane local +Y maps through inverse transpose to world normal; offset = normal dot world origin; invalid transforms are unsampleable. Save/load, duplicate, delete, undo, prefab and hierarchy are required.
- Scene-scoped `material UID -> plane node ID` mapping, stored with scene settings and exposed in the material inspector. A shared `.gmat` is not overwritten with a scene-specific ID. Unbound materials use the old global Plane; explicit disabled, missing, invalid or over-budget planes yield weight 0, not another plane. References remain precise when deletion/reordering changes slot assignment.
- Renderer snapshot `reflection_planes: Vec<ReflectionPlaneSnapshot { id, capture: PlanarSnapshot }>`; material `planar_plane_id: Option<u64>`. Initial cap: 4 slots total, 0 legacy + 3 explicit by stable ID. Legacy can coexist with explicit nodes; no automatic assignment to unrelated materials. GPU selector 0 = invalid, 1 = legacy, 2+ = explicit slot+1; population/instance cache must be sensitive to selector changes. No change to Object record stride; preserve generated foliage selector and normal-space xyz.
- Fixed RGBA16F independent capture targets with per-plane scale/size/depth and mip chain; shared working buffers allowed only with ordered GPU copies and capture passes. Common D2Array publication with per-plane valid rectangle, width/height/mips and per-slot view projection. Single legacy capture can alias the existing allocation (no extra copy). Shader uses actual per-slot texel/mip bounds, stable selected slot and weight 0 if invalid, no sampling other slots. All static/dynamic bind groups and capture-safe dummy views must match the new dimension. No recursion. Separate main/auxiliary light clusters and correct shadow count; gate stale producers, preserve P0 mirrored projection and HDR format.
- Budget and caps deterministically limit allocation; no GPU validation, no user scene changes to migrate, no silent fallback to another plane. Report allocation bounds and trade-offs; no FPS gain claim without measurement. Additional multi-plane spatial culling, automatic scheduling, sky/fog capture and full layered refraction remain separate.

## Work and acceptance

1. Scene/editor: implement node serialization + transforms, hierarchy management and inspector. Verify scene roundtrip, copy/undo/prefab, layout visibility.
2. Binding: implement scene-scoped mapping, picker, persistence, runtime snapshot selector + generation/slot validation. Test missing/disabled, identity/remapping, old material behavior and scatter.
3. GPU resources: exact per-plane target dimensions, views/mips, table, capture-safe dummy, resize, R11 main; verify explicitly at 0.25/0.5/1.0 and zero active planes.
4. Capture scheduling: P0 shadow/opaque/Glass/cluster paths independent per capture; ordered uniform updates; stage skip no stale sampling. Verify 1 and multiple planes, mixed flags, no recursion, no feedback conflicts.
5. Hardware acceptance on RTX 4070 Ti: two planes and distinct out-of-main-frustum world markers, both independently visible via the same material graph; swap plane order, disable/delete/re-add, explicit missing weight0 and legacy path, resize, cap/overflow. Run all old P0 and renderer tests; app scene/editor tests, isolated native scene smoke; build official Debug only. Preserve original user settings/camera hashes. Document actual results and remaining limits.
