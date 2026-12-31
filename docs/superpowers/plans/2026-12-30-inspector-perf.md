# Inspector: lazy edit snapshots, virtual rows and CPU section timers

Base: master c149e3f6. No new worktree or commit/push. Existing user scenes, editor settings and profiler export must remain unchanged during QA.

## Design
Retain current egui editor interaction and visual layout. Avoid full WorldObject/undo snapshot per idle frame: UI reads current object and creates only necessary draft state; capture before/after command at actual edit, preserving gesture coalescing, prefab and material overrides, physics/script/gameplay/canvas and live/hot reload data. Virtualize long surface/Shader Graph Properties lists with stable row identity, visible overscan, variable row heights and proper clipping, last-row edit, popups and focus. Profile inspector CPU section scopes using bounded data and valid per-frame association, including actual object edit costs; distinguish section total from exclusive or nested values, export appended optional columns and do not leave stale values when hidden. Preserve editor usability and Undo/Redo.

## Steps
1. Lazy ObjectEdits: RED idle snapshot counter, implement draft/commit split, expand correctness tests. No full clone when drawing idle or hidden Physics/Node sections.
2. Virtualization: actual long-list layout with bounded row emissions and robust egui narrow/docked/floating guards, preserve stable IDs and active controls. No geometry/style change for short lists.
3. CPU section profiler: scope measurements, export and UI with accurate timing and delayed frame association; tests for absence/reset and CSV.
4. Independent QA: isolated copies, full test suite, benchmark before/after using existing production inspector entry and matching scene/selection; real CPU p50/p95/p99, no unconditional FPS claims. Build official Debug. Document actual remaining limitations.
