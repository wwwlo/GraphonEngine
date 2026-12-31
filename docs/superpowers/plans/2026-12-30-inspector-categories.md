# Systematize selected object settings

Base: current master c149e3f6 plus verified uncommitted inspector performance changes. Keep them intact. No commit/push/worktree/user scene or prefs changes during QA.

## Design
Retain current Node and Physics rail and All default, reorganize the mesh inspector into semantic groups with a compact persistent category selector for mesh single selection: All, General, Geometry, Material, Animation, Behavior, Audio; Physics remains existing mode. Common identity/transform placement preserved as appropriate. Material category includes surface selector, material/Shader Graph controls and reflection settings. Geometry includes LOD, deformation; behavior includes script, gameplay, interaction, canvas; sound controls in Audio. All shows categorized sections, every original control reachable, no duplicated edit implementations. Other node types and multi-selection retain their contextual controls. Existing prefs without category defaults to All. Keep per-category scroll, stable focus, existing lazy draft and virtual list behavior, no profiling regressions.

## Tasks
1. Inventory, refactor object sections into category-gated render functions; same edit actions and undo. Preserve selection dependencies and package all controls.
2. Navigation in Parameters, persist selection, safe fallback for nonmesh/world/multi, narrow dock and floating guards.
3. Independent QA: compare inventory with old Node and Physics, real edit and undo, switches and persistence, full app test and official Debug in target/debug. Protected files unchanged. Document limitations and results.
