# Material face culling

## Authoring

- Stock opaque PBR (including alpha clip): inspect the material or surface and choose `Отсечение граней → Задние` (`Back`), `Передние` (`Front`), or `Off`. The `.gmat` and inline `.ges`/prefab field is `cull: back|front|off`. If absent, the old two-sided behavior is retained. The selection is material-scoped, not a per-frame camera heuristic.
- Surface/Glass Shader Graph keeps its authored `render_state.cull` in Graph Details. MaterialPass owns its independent render state. Stock transparent/refraction and GPU-created stock scatter are deliberately kept `Off` (their editor PBR cull control is not offered for glass). Do not apply Back indiscriminately to thin cards, grass, leaf surfaces or cloth.
- Existing project materials and their UIDs are not migrated automatically. glTF import/reimport keeps its existing asset assignment and does not automatically promote materials to Back: a material may later be shared or bound to open geometry. A new built-in cube/sphere can choose the safe stock default only where doing so does not replace an authored Default.gmat; cylinder and cone are excluded because their historical built-in side winding is inconsistent. Linked prefab inline surface cull overrides persist separately from other inherited material values. Bulk legacy multi-selection intentionally does not expose a cull editor.

## Raster routing

Stock PBR has persistent camera/shadow membership keyed by cull state and model handedness: camera depth, G-buffer, Forward fill/lit, override/overdraw, cascade and local light shadows, planar and reflection-probe captures select a matching PSO. Off retains the ordinary canonical route when eligible. Positive/negative winding and mirrored view orientation compose using fixed-function front-face selection; singular/invalid determinant uses Off. Graph-authored cull remains historically winding-based (negative scale may reverse which graph-authored side is visible). No per-camera rebuilding of membership; a determinant class transition is structural, not an ordinary translation or rotation. One-sided PBR fragment specializations know the surviving face and need no dynamic backside normal flip. Only first use of a given PSO may create it; exclude cold first use from steady-state FPS.

Grouped stock/graph draws share fixed-size slot budgets. A conservative scene-level upper bound includes LOD, handedness splits and procedural reservations. If additional stock sidedness cannot fit, temporarily use legacy Off with consistent canonical flags, camera and shadow membership, then re-enable when the budget fits. This is not a new unlimited SG capacity guarantee. Planar/probe capture lists are independent of main-camera occlusion; whole-mesh PBR cubemap capture preserves the independent LOD0 path; stock Off now means two-sided there too (formerly a hardcoded Front cull). Standalone planar mini-CSM retains its historical approximations and 128-member per-mesh cap, while honoring stock sidedness and current fallback. Wireframe deliberately shows all edges.

## GPU range-cone culling

The existing two-phase camera compactor can reject a complete rigid, ordinary PBR Back draw range before indexed rasterization using a conservative geometric cone proof. No added GPU binding or meshlet draw backend. Immutable per-LOD range proofs are bounded, cached and invalidated on scene/asset generation; unsupported/deformed, tessellated, skinned, mirrored, nonuniform transforms or ambiguous geometry fail open. Shadows and independent capture lists are not camera-cone-culled. Closed volumetric meshes typically do not have a useful whole-range cone. See `GPU_PROCEDURAL_GEOMETRY.md` for exact budget and test contract. Per-meshlet subdivision and compact indirect draw consumption remain separate future work: contiguous ranges of ≤64 unique vertices/≤124 triangles can reuse original indices, but require distinct camera slots independent of source membership. Reserve extra slots only after all existing base groups, keep original shadow/capture draws, and fail open as an entire range on overflow. Compare added per-range compaction/draw costs against vertex savings before enabling; current engine has no actual multi-draw-indirect path for these meshlets.

## Acceptance

The original project scene, material files and editor settings are not modified by QA; all comparison modes run on private copies. Actual device: NVIDIA RTX 4070 Ti, Vulkan driver 581.80. Final Debug executable SHA256 `6E1A48BDAED920035DE61E949F80ADF3BBD73B8AA2CDB59851EF92FC7874880A`; screenshot SHA256 `345F5CF6ABEE89FF549236CB082C5B7906CD6ED00AAB642531C847BCABAFB467`. Renderer library suite: 1268 passed, 0 failed, 154 ignored; separate hardware `draw_cone_compact_graph_gpu` passed with exact early/final indirect args and lists. 21 final Debug offscreen runs at 1280×720 passed: 13 raster (each ordinary plane 26569 pixels; rejected side 0; exact depth for Forward/Deferred, prepass on/off and sections; all four legacy SG cases matched baseline depth), 4 shadow and 4 planar/probe/local-light smoke runs. CSM on 196568 common receiver pixels: Off 77326 shadowed, Back 45382, Front 47156, no-casters 0. Off shadow readback matched the old binary exactly. Planar reflect and mini-CSM readbacks finite, with 35607/35223 changed planar RGBA16F components and 90125/107969 changed mini-CSM depth values for Back/Front vs Off. Cubemap capture and point-light rendering ran without GPU validation errors; cubemap content was not directly compared. Performance A/B follows below.

### `test_terrain`, 2560×1440, saved camera 1

Verified six opaque PBR material slots against every GEM LOD (closed manifold, outward winding); all six are behind camera 1. Ground, grass and transparent surfaces intentionally unchanged. Original vs final legacy Off and final Off vs Back were bitwise equal for 24 readback buffers per pair (4 frames, depth/Gbuffer0,1,2/fogged/final). No budget fallback warning. Camera 1 settings retain `two_phase=false`, so no range-cone acceleration is active there.

GPU markers, 120 warm + 600 measured, ABBA:

| Mode / repeat | total GPU p50 | p95 | p99 | G-buffer p50 | CSM p50 |
|---|---:|---:|---:|---:|---:|
| Off 1 | 15.925 | 17.084 | 17.805 | 2.168 | .678 |
| Back 1 | 15.869 | 17.054 | 17.597 | 2.163 | .682 |
| Back 2 | 15.804 | 17.027 | 17.657 | 2.159 | .681 |
| Off 2 | 15.946 | 17.399 | 18.142 | 2.158 | .675 |

Native editor PresentMon, same resolution and camera, 120 warm + 600 measured per process, VSync off and max FPS limit removed identically in private editor preferences:

| Mode / repeat | FPS | frame p95 ms | frame p99 ms |
|---|---:|---:|---:|
| Off 1 | 64.94 | 17.227 | 18.526 |
| Back 1 | 64.74 | 17.210 | 18.452 |
| Back 2 | 59.37 | 19.504 | 23.564 |
| Off 2 | 63.74 | 17.929 | 20.142 |

No measurable camera-1 gain. The native reverse pair is noisier and cannot establish a causal regression. Original binary repeat baseline varied 64.60/59.61 FPS; displayed p95 interval was about 20.84 ms in the candidate ABBA. Do not equate GPU marker p95 with displayed interval p95.

### `test_terrain`, saved camera 5

Same six audited PBR slots occupy 9286/3686400 G-buffer pixels (0.252%), verified by private albedo-only marker and exact unmarked repeat. Original vs final legacy 24 buffers bit-exact. Off vs Back: four sampled RGBA8 final, Depth32Float and three G-buffer outputs exact; only one packed fogged HDR pixel per sample differed (4/14745600). Camera 5 GPU ABBA: Off total p95/p99 12.747/13.334 and 13.051/13.716 ms; Back 13.414/13.931 and 13.022/13.538 ms. G-buffer p50 Off .938/.943 → Back .937/.940 ms, Forward .002048 and Depth .075776 unchanged, CSM .354/.355 → .351/.352 ms. No reproducible speedup at this coverage.

### Controlled closed-geometry fixture (diagnostic, not a steady-state benchmark)

576 rigid procedural cubes, 6912 triangles, 12×8×6 layers at 2560×1440, with GI/AO/shadows/post disabled. Separate non-overlapping deferred/forward fixtures; four readback samples, not 600-frame repetitions. Combined Depth+G-buffer median ~.510→.354 ms (deferred); G-buffer+Forward ~.737→.565 ms (forward, depth absent). This suggests potential raster savings when the scene contains actual relevant geometry, but is not a robust throughput measurement. Off vs Back depth, albedo and G-buffer2 exact on the separated fixture; 65/3686400 final pixels (0.00176%) differed in each frame, all 65 in G-buffer normals, maximum 154 RGB8 DN. This residual sharp-edge/coverage tie must not be described as bitwise visual equivalence; the initial overlapping fixture is archived separately. No global migration of existing materials is justified by these data.

Raw logs, exact manifests, readbacks and timing traces: `C:\Users\Lis\GraphonEngine-QA-archive\2026-12-29\one-sided-culling`.

### Final editor verification

Full app run: 2343 passed, 1 obsolete expectation failed (fresh closed primitive previously expected `Default.gmat`), 37 ignored, 1 filtered (Release subprocess). Production code remained unchanged; updated that test to assert the separate closed Back material, repeated UID, open Off material, and preserved custom default. The corrected test passed; all 5 `pbr_cull` tests passed again on the final test binary. The original corresponding app executable remains the same final Debug SHA. Seven protected source/settings/profiler hashes matched; no project material/scene migration, no commit/push.
