# Selected object Inspector performance

Base c149e3f6. Two rounds of implementation and matched benchmarks; B2 is final.

## Implementation
- ObjectInspectorDraft is reusable, keyed by scene serial and object ID. Node and Physics prepare only the inputs needed by opened sections; reusable working maps are synchronized against live values including no-touch external modifications. A Box keeps the draft allocation stable across idle passes. Full WorldObject/UNDO snapshots are taken only for accepted edits, not drawing. Unchanged reset/paste, empty name, no-op physics/probe and stale identity are rejected. Material drafts use registry revision; accepted edits keep the prior Undo/Redo semantics. Reflection-probe-only edit dirty flag fixed.
- Long lists of mesh surfaces, inline/asset Shader Graph Properties, arrays, local overrides and custom properties use mixed-height row virtualization in existing ScrollArea, bounded geometry cache, focused or modal owner retention, overscan, stable IDs. Short lists (<=32 elements) use direct old-style traversal, no row geometry cache or per-row child UIs. On threshold changes stale focus/input must not be sent to a different property. No visual/layout redesign. 512 mixed rows near tail visit 9-11, real surface #255, 128th property edit and floating/narrow layouts verified.
- Profiler panel section `Inspector object - CPU` below the old summary/stage details reports total and 10 exclusive scopes: selection, draft, transform, LOD, surfaces, material/Shader Graph, script/Behavior, physics, other, apply/Undo. On-demand measured p95/p99. 13 `inspector_*` CSV columns appended, not reordered; `inspector_ui_build_id` joins the exact submitted UI packet, even when coalesced or renderer report delayed. Unvisited sections are blank, and capture off/hidden panel has no timings. Multiple egui passes are accumulated. No timing claimed for non-mesh selections. Not all ancillary widget formatting/optional deformation payload copies are eliminated.

## Paired A/B CPU benchmark
Ryzen 7 5800X; isolated snapshot of exact c149e3f6 and frozen B2 compiled from same harness and settings (debug test profile opt-level=0). Matched test_terrain _Terrain.004, 2560x1440 viewport context; 8 scenarios, each 40 warmups + 300 measured frames, ABBA twice = 19200 measured frames, 1200 per arm/scenario. Profiler stopped during CPU benchmark. `ctx.run_ui` (widget build + shape list; no tessellation, GPU or Present). 128-property and 256-surface cases are QA-only synthetic large variants. All 8 layout hashes/visible geometry exact; actual rename/undo/redo/undo passed in all runs. Live 27-property shader is water_detail.

| Scenario | Baseline p50/p95/p99 ms | B2 p50/p95/p99 ms | Allocation calls A->B2 |
|---|---|---|---|
| terrain Node | .549/.571/.603 | .535/.558/.600 | 918->901 |
| terrain Physics | .073/.076/.084 | .066/.069/.089 | 92->89 |
| live water_detail 27 | .752/.842/.984 | .737/.771/.843 | 1452->1450 |
| 128 SG properties dock | 1.418/1.476/1.549 | .773/.816/.883 | 3137->1419 |
| 128 properties narrow | 1.444/1.512/1.624 | .809/.843/.917 | 3170->1498 |
| 128 properties floating | 1.432/1.493/1.565 | .454/.470/.509 | 3154->722 |
| 256 PBR surfaces | 1.625/1.679/1.737 | .850/.888/.925 | 4177->1644 |
| 256 surfaces scroll | 1.648/1.709/1.746 | .967/1.001/1.046 | 4197->1923 |

B1 had a repeatable regression for 27 properties; B2 uses the <=32 direct path and pointer reuse, removing that regression. Small-list repeats overlap and do not support claiming a stable broad speedup. Physics p99 did not improve. Long-list p95 savings 41-69% and p99 improvement on matched cases. Not FPS.

## Verification
Final app: 99 focused inspector passed, 1 ignored; full suite 2440 passed, 40 ignored, one known pre-existing foliage shader parameter window growth failure. Profiler suite 35 passed and 1 manual benchmark ignored; existing layout regressions were detected in B1 and resolved with the new section below the existing summary. All-target cargo check passed on preceding B1; final B2 Debug and app test compiled and passed targeted and full suite. Real test_terrain scene, .meta, profiler_history.csv, editor_settings.yaml: 4/4 SHA equality (15 saved cameras); all 1790 asset files matched in QA copy. Debug binaries: graphon_app SHA256 935C8119551DAFAA39F5145AD861D662480DD32362EB5D05F1B415D02CC2D342, screenshot SHA256 9F210D1A2D77EC348F6479C7F09578DAE58E474FF08C8A07CF0F19D3F7B4E761.

Raw evidence: inspector-perf QA archive, BENCHMARK.md, B1-B2.md, raw frame logs, fixture and source manifests. No commit/push by implementation.
