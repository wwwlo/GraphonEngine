# GPU SDF Clipmap P0.3 — acceptance

Core/API: [GPU_SDF_CLIPMAP_CORE](GPU_SDF_CLIPMAP_CORE.md). Renderer lifetime/CLI: [GPU_SDF_CLIPMAP_RENDERER](GPU_SDF_CLIPMAP_RENDERER.md). Scope: the actual **terrain** geometry from P0.2, not a full scene Global SDF or a completed SSRTGI hybrid tracer. Existing ray consumers and all other proxies remain unchanged. The new hot experimental setting `GRAPHON_SDF_CLIPMAP=1` is OFF by default and independent from `GRAPHON_TERRAIN_SDF`.

## Layout and cost

Three physical GPU-resident 128³ `R16Float` textures (voxel spacing 0.25/0.5/1 m; spans 32/64/128 m), each toroidally mapped to an absolute, world-anchored 16³ page grid, brick 8³. Maximum eight pages / 4,096 voxel positions per frame by default (4:2:2 fairness when all levels pending). Full cold fill from first production jobs is 1,536 frames: about 11.0 s at 140 FPS or 25.6 s at 60 FPS, if stationary. No claim of instant convergence under fast continuous motion. A missing/stale/over-budget/ambiguous sample is never treated as free space; future consumers must retain exact geometry fallback. The distance is band-limited to 2 m and occupancy is not inferred from arbitrary interpolated sign.

| Logical GPU allocation (actual terrain) | Bytes |
|---|---:|
| Three R16F fields | 12,582,912 (exactly 12 MiB) |
| Page metadata / parameters | 245,968 |
| Bounded half conversion/copy staging | 131,072 |
| Source XZ index | 65,536 |
| Clipmap-owned cache total | 13,025,488 (~12.42 MiB) |
| Actual P0.2 packed terrain source, if independently owned | 8,449,904 (~8.06 MiB) |
| Standalone clip-only total | 21,475,392 (~20.48 MiB) |
| Additional transient ordered upload per outstanding update (upper bound) | 98,496 |

When typed P0.2 is already active, clipmap borrows the terrain arena rather than allocating another source payload. If source changes, the P0.2 cook is still a whole immutable background source rebuild and one whole source upload in clip-only mode; the **clipmap page** update is incremental. This does not claim a bounded incremental source-cook upload or a hard GPU-millisecond ceiling. New resource/pipeline creation may stall on first enable (~240 ms in core test with driver cache).

## Core QA (physical RTX 4070 Ti / Vulkan 581.80)

Actual read-only world mesh input 14 owners, 78,480 triangles (same source as P0.2 capture). For 1,528 timed default-budget updates, GPU p50/p95/p99 0.086016/0.251904/0.397312 ms including dispatch, metadata upload and copy bracket; first source preparation held separately. In a reference 41,472-point interior grid 41,011 valid samples; 454 hole/multilayer/unknown and 7 work-cap unknown. Among 288 near-surface checks, 172 valid, 107 ambiguous/coverage unknown and 9 cap rejected. Independent exhaustive f64 distance error p50/p95/max 0.000041/0.000321/0.000482 m on accepted lattice samples; no overestimated safe clearance. Other cases explicitly use fallback. Physical synthetic fixture: 1,848 exact signed lattice comparisons, max 0.459 mm; 50 valid transition/blend queries, no unsafe step; 6,160,384 overlap voxels bit-exact. The A→B→source-edit A→return A bug was independently reproduced (old valid sample 1.1181641) and corrected by fresh expected generation for all entering physical slots. Overlap epochs/content retained. Bounded query, invalid tag, left/right returns, teleport alias, negative coordinates, holes, multilayer, cap, device limits and legacy P0.1/P0.2 validation passed. See `target/sdf-clipmap/core-*.log` and `core-terrain-*.csv`.

## Real Renderer tests

Final build bench SHA-256 `38C93021AF3CC15F762FE0D25A27F7A8023E77089DDC749208A4B148DF1DB683`. Actual camera 1 `test_terrain`, unchanged settings copy, typed Terrain SDF OFF. RTX Vulkan 581.80, 2560×1440, SSRTGI YCoCg 1/4 1 ray, TAA OFF. Explicit timestamp markers bracket actual per-frame Clipmap encoding (including ordered uploads, update compute, texture copies). 128 active update samples p50/p95/p99 **0.09984 / 0.26624 / 0.28310 ms**. Two real stationary ON runs filled after exactly 1,536 update frames and 0 encoded updates in all 128 pooled measured stationary samples; OFF allocates zero and encodes zero. ABBA 1800 warm/64 measured each, 128 pooled per setting.

| GPU / CPU timing (ms) | OFF p50 / p95 / p99 | ON, fully warm p50 / p95 / p99 |
|---|---:|---:|
| GI GPU | 0.9686 / 1.0391 / 1.1835 | 0.9651 / 1.0255 / 1.3175 |
| Whole render graph GPU | 8.6676 / 9.5442 / 9.9933 | 8.4536 / 9.1877 / 9.2508 |
| CPU encode | 5.0328 / 6.2991 / 6.5737 | 4.9956 / 5.2992 / 5.3909 |

Whole-graph variability is not a claimed speedup. Final image, depth, GI irradiance and applied GI are bitwise identical across all four runs at the same measured source frame. No GI consumer reads this new cache yet; it is infrastructure for P0.4. No Display/Presented FPS measurement or stable 140 FPS claim.

Readback of all actual GPU page tags, expectations and all 6,291,456 binary16 texels independently checked against the CPU scheduler, not just its predicted counters:

- Warm camera 1: 4,096 current pages per level. 6,249,671 finite/usable voxels under the narrow-band contract; 41,785 unknown. Query itself requires all eight valid footprints, so this is not per-ray coverage.
- Pan −2 m, L0 only: 256 new pages, eight generated this frame, L0 3,848 current. Exactly 3,840 L0 + 4,096 L1 + 4,096 L2 = 12,032 preserved pages (6,160,384 voxels) bitwise unchanged; return pan same result. Teleport +192 m: no old page accepted, only 4/2/2 new pages; immediate return also zero old accepted.
- Real mesh `_Terrain.008` temporarily moved +2 m vertically in snapshot only. At first invalidation 672 pages (L0=0, L1=192, L2=480) were hidden from GPU readers same frame, and the 11,616 unaffected pages stayed bitwise identical. While async source pending, no dirty pages built from stale geometry. All 672 recovered under budget, 26 far-level voxels actually changed. Return to original transform invalidated the same 672 and fully restored all three textures bitwise (sample 439). OFF released all 12 MiB fields + cache/source resources; ON again created a new lifetime, after 256 sample intervals 1,768 of 12,288 pages current (the rest pending due budget/source cook).
- Cornell with no eligible terrain: ON phase NoTerrain, OFF Disabled, both allocated zero; final depth, irradiance, applied GI and PNG bitwise identical.
- Physical renderer fixture with all ray consumers disabled: still allocates/updates clipmap when explicitly enabled. Discarded frame/abort does not publish predicted 16 pages, before submit only 8 from prior frame; next valid submit 8. Toggle shared typed ↔ independently owned source retains valid pages; OFF/remove terrain releases cache. Renderer 1118 tests passed, two known demo_glass failures and 54 ignored; runtime config audit 94 keys / 0 errors.

## Sparse decision after measurement

Actual fully warm raw field: 5,267 pages uniform +2 m clamp, 4,495 uniform −2 m clamp, 2,526 mixed. A future virtual sparse/constant-page layout can encode the 9,762 uniform pages without storing 512 half distances each. If only mixed pages need texels, theoretical distance payload 2,586,624 bytes (~2.47 MiB), about 79.4% less than current 12 MiB, **before** page descriptors, atlas packing/halos, allocator and temporary updates. Not implemented here; retain the proven dense baseline for the next hybrid query stage and measure sparse overhead before adopting it.

## Artifacts

`target/sdf-clipmap/root/`: `update-1440`, `steady-{off-a,on-b,on-c,off-d}`, `pan-teleport-qa`, `edit-complete-qa`, `cornell-{off,on}`, `page-validation.json`, `validate-pages.py`, `run.ps1`, raw page buffers and timing logs. Renderer logs `target/clipmap-renderer-{hardware-final,full-final,build-final}.log`. Core source `target/terrain-sdf/root/actual-terrain.bin` (from real World extraction, not authored scene mutation). No sparse allocation or final ray hybrid integration in this phase.
## Installed Debug build

Official `cargo build -p graphon_app --bin graphon_app --offline --locked -j 8` succeeded (6.56 s, dependencies already built for bench). Hidden real-editor smoke runs on `test_terrain` with copies of settings opened responsive windows and closed normally (exit 0) in default and explicit Clipmap ON modes, with typed terrain OFF. These are startup checks, not displayed FPS. Both original scenes/meta files, original editor settings, and original profiler history retained their exact pre-task SHA-256 values.

- `target/debug/graphon_app.exe`: `B487900907EEE294880091D68A46925236F816FF0463267E3E4523A448C576EF`
- `target/debug/graphon_app.pdb`: `42BB22BCE09818D5C817518AF50F83FC6765AD20C9381445FAAD77A46AC6579B`
- Previous Debug backup verified: `target/sdf-clipmap/root/before-install/`.
- Build + smoke logs: `target/sdf-clipmap/root/official-build.log`, `editor-smoke-default.log`, `editor-smoke-enabled.log`.
- Master HEAD remained `10c255af`; no commit or push.
