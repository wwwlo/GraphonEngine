# Shared editor tree controls

`graphon_app::tree_controls` owns the navigation/selection policy and focus / drop visuals, not scene or filesystem data. Hierarchy, Asset Browser folders and the UI document hierarchy keep their own stable identities, ownership checks, commands and undo semantics. The Skeleton Editor currently selects bones through a combo box, rather than a tree.

- Up/Down moves through visible logical rows; Left/Right moves toward parent/child or closes/opens a branch; Home/End goes to either end. Enter activates the focused node; Space selects, Ctrl+Space toggles; Ctrl+arrows move the cursor independently of selection; Shift extends the range and Ctrl+Shift adds a range. Existing panel actions and domain-specific primary selection semantics are preserved.
- Tree focus is independent of the pointer, viewport clip and row lifetime. Text edits, menus, modal dialogs, hidden dock tabs and invalid owner/selection changes must not take commands from another panel. Editor-wide Save and Undo/Redo remain available via the configured shortcuts; Hierarchy clipboard actions retain scene semantics. Folder clipboard actions and UI document actions stay in their own panels.
- Drop zones use shared `Above` / `Into` / `Below` indicators where the panel permits those operations. Validation and actual mutation happen in the existing domain commands; a rejected drop must not mutate hierarchy or undo state. Folder transfers only permit valid directory targets. UI document drag is a single grouped edit. Existing outliner stable-ID topology and Asset Browser listing caches remain in place.

## Why not add egui_ltreeview as a runtime dependency?

A QA-only A/B compared the official `egui_ltreeview 0.9.0` full-tree builder and an identical renderer fed with cached visible row groups. Both used the same `egui 0.36.2`; the 24 visible text rows and output mesh matched. The virtualized arm submitted at most 40 rows, rather than all N. This is a synthetic isolated CPU layout comparison, not a measured frame-time improvement of the editor. It does not include production topology checks, asset I/O, active DnD or scene rendering.

Warm viewport in the middle, layout p50/p95/p99 (ms):

| Nodes | Full builder | Cached visible rows |
|---:|---:|---:|
| 1,000 | 0.116/0.131/0.179 | 0.105/0.120/0.155 |
| 10,000 | 0.226/0.259/0.398 | 0.105/0.130/0.172 |
| 100,000 | 1.371/1.558/1.685 | 0.108/0.150/0.170 |

4,320 matched pairs included top/middle, steady/rebuild/fresh context; parity checks covered stable IDs, text positions and tessellated geometry. Another 1,440 matched pairs compared the staged shared focus controller on the same virtualized renderer. At 100,000 rows, p50 remained 0.106 ms, p95 0.125→0.127 ms and p99 0.171→0.174 ms. The controller does not make the entire underlying scene topology O(visible): the outliner retains its existing change detection. We therefore reuse the interaction ideas, but do not replace the cached virtualized renderer or introduce egui_ltreeview to Cargo dependencies.

Raw study: QA archive `2026-12-26/tree-controls/ab/REPORT.md`, `raw.csv`, `controller-raw.csv`. Upstream: https://github.com/LennysLounge/egui_ltreeview (v0.9.0 compatible with egui 0.36).

## Production integration verification

- Hierarchy: 30 tests; shared controller: 3 tests. Real pointer click, keyboard navigation and range contraction, drag/reparent/reorder, atomic Undo/Redo, invalid drops, stale topology and focus ownership during release.
- Asset Browser: 138 passed, 4 ignored. 1,002 folders with real Ctrl+End / Ctrl+Space / Enter and scroll reveal; fewer than 70 row widgets, same cached listing; folder rename, history and filesystem validation kept intact.
- UI Editor: 55 passed. A 1,540-element document creates 18–19 row widgets in the dock and 30–31 in the floating window at 100% and 200%. The off-screen widget ID is not registered, Home/End and wheel reveal the expected rows. The metadata cache avoids a full document clone in the tree itself; the existing outer Undo snapshot and canvas layout remain separate. Group drag commits one undoable edit; a tree key cannot nudge the canvas.
- Editor-wide shortcut routing: 2 passed. Focus ownership, visibility and text-edit gating are tested through real `egui::Context` frame input; native OS key routing is not inferred from these headless checks.

All 228 targeted tests passed on the same Debug test executable. The two benchmark arms are synthetic and not a claim about full-editor Present FPS.

Broad app suite: 2,143 passed, 25 failed, 34 ignored; the single test that starts a Release player build was expressly filtered for this Debug-only work. The previous suite had the same 23 failures across `behavior_graph`, `editor::project_window` and indexed PNG compression. The two remaining `sg_texture_picker` meta-file assertions (`sg_texture_picker_click_loads_only_selected_color_and_normal_sources` and `sg_texture_picker_refresh_discovers_additions_and_removals_without_import`) passed in the full isolated picker group, 8 passed / 1 hardware-ignored, on both the previous and current test executables. Thus the broad suite is not entirely green; these picker failures are observed as parallel-run flakes, not proven fixed. Logs: `2026-12-26/tree-controls/final-app-full.log` in the QA archive. Test-generated sidecars were removed from the working tree; the changed test-generated Grass_export metadata was archived and the original tracked bytes restored.
