# Terrain SDF (P0.2) — acceptance

Field contract: [TERRAIN_SDF_FIELD](TERRAIN_SDF_FIELD.md). Renderer and asset-role contract: [TERRAIN_SDF_RENDERER](TERRAIN_SDF_RENDERER.md). This is a local, world-anchored tiled terrain field, **not** the future camera-centered Global SDF clipmap.

## Resolved scene and baseline

The read-only `World::from_scene_in` / `extract` manifest for `test_terrain.ges` contains 14 distinct resolved `terrain.blend#_Terrain.004…017` meshes, 78,480 indexed triangles, 82 old terrain OBBs, 11,607 sphere proxies, and 55 other OBBs. The offending legacy proxy ID 11616 was the second OBB of mesh 8, `_Terrain.004`, scene entity 12012244360394882186, 8,938 faces, world bounds [64.59758,-16.840069,-196.97806]..[481.05957,4.159792,-15.64547]. Actual terrain transform is the same translation (52.8972,0.5,20.97213) across source meshes, but distinct topology. Several source meshes genuinely contain overhangs and down-facing triangles, so unique-height sign is verified per column, not assumed per asset. Water (#Water) is not selected by the terrain role.

The 1280×720 camera-1 raw Ambient Cube audit baseline contained 42,957 GI receivers and zero nonzero-weight Ambient Cube contributions. Exact vertical terrain intersection of the old probe centers established 452/325/275 above-terrain probes across the three levels, of which the old OBB falsely rejected 260/133/83 (vertical clearance >11 mm). This is geometry evidence, not a promise of valid illumination donors.

## Regressions and fixes

The first typed terrain build published exactly 1,945 terrain tile-owner leaves and removed precisely 82 old terrain OBBs; GPU raw arena showed 11,607 original spheres and 55 non-terrain OBBs. However the brute-force exact triangle fallback was too expensive. Matched 1440p OFF/ON/ON/OFF (128 samples per mode) showed GI p50/p95 1.662/1.800 → 25.656/26.800 ms, full graph 9.759/10.397 → 47.298/55.771 ms. This build is **not accepted** for default use. Its OFF code also included the terrain shader in inactive scenes.

The final field adds a per-tile micro-BVH and exact any-hit, and separate conservative rejection of an ambiguous interior probe near an external receiver. It stores 8,449,904 logical bytes (8.06 MiB) including the actual triangles, metadata, 295,125 packed FP16 distance values and local BVHs; 1,837 XZ tiles and 1,945 owner leaves. Actual CPU cold cook + validate: 604.0 + 4.4 ms in Debug, separate background job; no claim that GPU shader compilation never stalls. This is not a 3D R16Float texture allocation: distances are packed as binary16 in the existing proxy GPU storage arena, preserving the bind ABI.

On RTX 4070 Ti (Vulkan 581.80), the 1,489 real scene rays/corresponding points were independently compared against all 78,480 original triangles: 275 true misses, zero spurious/missed intersections, max ray t error 6.78e-6 m, max point metric error 2.85e-7 m, min normal dot 0.99999988. Of 2,734 AABB candidate leaves, 64 (2.34%) were certified to miss via the coarse SDF; remaining cases refine against exact triangles. The full before/after micro CSV matched numerically. Synthetic cases (458 queries across independent edit and old/new geometry), seams, holes, overhangs and near-interior probe case passed. Previous P0.1 physical GPU conformance also passed.

## Why Ambient Cube coverage is still not guaranteed on this scene

The original proxy spheres were retained as requested. Independent CPU finite-segment oracle on the first candidate GPU table proved all 105,504 possible usable probe→receiver links inside cascade coverage were blocked by at least one retained sphere, even without normal/weight filtering. The dominating sphere IDs map to actual forward `Grass_export.gem` instances in the runtime manifest. The SDF replaces ground OBBs, but cannot make these spheres transparent. Increasing candidate capacity or bypassing the terrain blocker alone would not restore Ambient Cube coverage on that view; changing grass proxy geometry is a separate task. Water/other proxies were not altered.

Raw artifacts (not part of user scene/settings): `target/terrain-sdf/root/terrain-manifest.txt`, `sphere-manifest.txt`, `actual-terrain.bin`, `baseline-*`, `candidate-terrain-audit/`, `timing-{off-a,on-b,on-c,off-d}/`, `terrain-overflow-upper.txt`, `field-cost-micro.txt`, `field-gpu-micro.txt`, `field-rays-micro.csv`, `foundation-regression.txt`.
## Final scene A/B and release gate

All captures use the same camera 1, 2560×1440, SSRTGI YCoCg 1/4, one ray, world-space fallback and Ambient Cube enabled, TAA off, RTX 4070 Ti Vulkan 581.80. Wait for terrain publication, then warm 208 frames. Normal (not debug coverage) matched OFF/ON/ON/OFF, 64 samples/run, 128 pooled per mode. GPU timestamps, not displayed frame cadence:

| Pass / metric | Old linear typed terrain ON | Final Terrain OFF | Final Terrain ON |
|---|---:|---:|---:|
| GI p50 | 25.6562 ms | 0.9707 ms | 6.6718 ms |
| GI p95 | 26.7996 ms | 1.2053 ms | 6.8930 ms |
| GI p99 | 27.3263 ms | 1.2536 ms | 6.9417 ms |
| GI trace p50 | 25.3 ms | 0.6170 ms | 6.2674 ms |
| Whole graph p50 | 47.2975 ms | 9.1694 ms | 17.2375 ms |
| Whole graph p95 | 55.7714 ms | 11.5749 ms | 18.3962 ms |

Micro-BVH/any-hit reduced the preliminary GI p50 by 74.0%. The scene-specific OFF shader restored the previous GI baseline (0.9687 ms). Final ON still adds 5.70 ms of GI p50; neither a stable 140 FPS claim nor a default-on recommendation is justified. The catalog therefore defaults to **OFF**, exposes a hot experimental Ray setting (`GRAPHON_TERRAIN_SDF=1`), and retains the legacy proxy when inactive/pending/rejected. First shader-variant publication was ~25.2 s in 1440p cold run (~31.7 s in the separate 720p debug-audit program); repeated 1440p invocation ~1.59 s. These include rendering and shader/pipeline compilation, not merely CPU bake. Do not equate them to the background cold-cook test or claim zero first-use hitch.

Final real GPU raw geometry at 720p: 14 published owners, 82 original terrain OBBs removed, 1,945 typed leaves and 55 unchanged non-terrain OBBs; all 11,607 sphere records and the 55 non-terrain OBB records compare **bit-for-bit** to the old raw arena. In all four raw capture frames (0/47/191/211) Ambient Cube still contributes zero of 42,957 receivers in this scene. The donor valid/integrated counts at frame 211 nevertheless improved from 192/192/192 to 362/287/234; remaining receiver visibility is blocked by preserved grass proxies as above. Cornell scene without eligible terrain: ON and OFF produce 20/20 bit-identical raw buffers (probe tables, geometry, depth, GI irradiance, applied GI, four frames). Coverage at frame 211: 31,401/31,665 receivers in both. The normal terrain final 1440p OFF/ON images show no major obvious difference and bit-identical depth, final RGB MAE 1.033/255; a changed direct/indirect estimator is not ground truth or proven visual improvement. Actual comparison: `target/terrain-sdf/root/terrain-sdf-comparison.jpg`.

Final renderer regression: 1,115 passed, 2 previously known `demo_glass.gsg` canonical/round-trip failures, 53 ignored. Targeted renderer Terrain fixtures 5/5, mixed legacy GPU 136/136, Naga and pipeline variant prewarm pass. Final timing and negative controls under `target/terrain-sdf/root/micro-timing-*`, `micro-terrain-audit/`, `micro-cornell-{0,1}/`. Raw renderer test logs `renderer-micro-*.log`. The final default was changed after the explicit ON/OFF test; the typed and legacy shader paths are otherwise unchanged. This is infrastructure/accuracy acceptance with a **performance limitation**, not completion of Global SDF Clipmap or production-speed GI.

## Installed Debug build

Official `cargo build -p graphon_app --bin graphon_app --offline --locked -j 8` succeeded (1m49s). Hidden real-editor smoke runs on `test_terrain` using copied settings opened a responsive main window and closed normally with exit 0 for both default and explicit enabled setting. These are startup checks, not displayed FPS. All original scene/meta files, user editor settings and profiler history CSV retained the exact pre-task SHA-256 values.

- `target/debug/graphon_app.exe`: `F4D87CB9563833CD0CEDB0F2963E1EECA098F2156E6157FA2582BB9D5F160870`
- `target/debug/graphon_app.pdb`: `3C2BD4047B2CFF0B42550F22C5232E40B0894787099742E3ED2CB935A671678A`
- Previous Debug backup verified: `target/terrain-sdf/root/before-install/`.
- Build + smoke logs: `target/terrain-sdf/root/official-build.log`, `editor-smoke-default.log`, `editor-smoke-enabled.log`.
- `master` HEAD remained `10c255af`; no commit or push.
