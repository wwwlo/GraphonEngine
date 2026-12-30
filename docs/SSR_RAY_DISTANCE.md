# SSR ray distance limit

`GRAPHON_SSR_RAY_DISTANCE` (0..10000 metres, default 0) is hot, stored in the runtime settings overrides, and editable in Render Graph (Ctrl+R), SSR pass, or advanced settings / Lighting. 0 retains old behavior. Positive distance caps SSR Hi-Z (legacy horizon 64 m), quadratic screen trace (40.96 m), Proxy BVH and software triangle RT fallback. Neither screen route extends beyond its old horizon. The screen endpoint, refinement and reconstructed hit are bounded; geometry traversal receives the maximum ray interval before traversal and conservatively charges the normal offset (2 cm). Beyond the range, reflection probes and IBL are used with existing BRDF/AO, not black. This is not a Planar Reflection capture-distance, Path Trace or GI setting. SSR accumulation and downstream TAA history are reset when active range changes. The value is validated per RenderSnapshot and conveyed through previously unused camera_pos.w, with no Frame size or binding changes.

## Correctness
- Renderer: 1302 passed, 0 failed, 188 ignored. 3 dedicated actual RTX Vulkan tests, 40 screen (Hi-Z/quadratic, analytical near/far, old horizon and tiny caps) + 20 offscreen geom (Proxy and SoftwareTriangles, 6/16 m targets with sub/above limits, sky fallback); 2 regression GPU tests (SSR indirect and planar bounds) pass. Exact original output at 0 m on both old/new native test_terrain camera 2 and a synthetic near/far scene across Final/Depth/SSR/SSR Miss, 1280x720.
- Native synthetic 6 m: all 169 near red ROI pixels unchanged (2.38 m target). Far green target (14.18 m) becomes IBL, mean absolute RGB8 delta to physically removed geometry 0.314 DN (max 3), versus 120.34 DN old unlimited. No changes to the original scene/editor settings.

## Matched A/B (RTX 4070 Ti Vulkan 581.80)
Fixed-time test_terrain, 2560x1440, saved camera bookmarks, Proxy BVH, SSR temporal on, TAA off, SSRTGI YCoCg, roughness threshold 0.5. Nine runs 60 warmup + 240 measured per run = 2160 measured frames, camera 1 repeated in reversed order, camera 2 once. GPU timestamps from the same source frame. No UI/Present. SSR sum is raw march + clear + miss queue + indirect fallback + SSR temporal, computed per frame before percentiles.

| Camera | Cap (m) | SSR p50/p95/p99 ms | Fallback p50 ms | Whole GPU p50/p95/p99 ms |
|---|---:|---|---:|---|
| 1 | 0 | 0.987/1.419/2.057 | 0.318 | 16.323/19.081/19.609 |
| 1 | 16 | 0.930/1.417/1.871 | 0.263 | 17.636/19.178/20.377 |
| 1 | 32 | 0.987/1.501/1.830 | 0.314 | 17.541/18.968/19.468 |
| 2 | 0 | 0.762/1.153/1.356 | 0.189 | 15.192/16.126/16.438 |
| 2 | 16 | 0.762/1.174/1.476 | 0.189 | 15.055/16.033/16.412 |
| 2 | 32 | 0.763/1.242/1.468 | 0.190 | 15.311/16.269/16.622 |

Camera 1 at 16 m: reproducible isolated fallback p50 reduction ~17% (0.055 ms). Entire SSR p50 drops 0.057 ms, p95 essentially unchanged. Frame median drift across 0 m runs is 17.619 to 15.961 ms; no stable whole-frame/FPS win. At 16/32 m camera 1 RGB8 changes 591/398 of 3686400 pixels, respectively 29/4 over 8 DN, max 27 DN. Camera 2 identical for both caps. Default remains 0; 16 m is an optional performance/quality tradeoff, not a universal recommended setting.

Full raw results under ssr-ray-range QA archive: QA_REPORT.md, pooled.json, frame_pixels.json, oracle_contact.png, renderer logs. Four protected live hashes unchanged, 15 camera bookmarks remain. Screenshot native harness lacks some GrassGA12 feature flags in both versions, while timing harness supports native bindings/compression. Official Debug built successfully. No commit/push performed by implementation.

Editor layout guards: 2/2 pass (SSR pass detail narrow dock/floating and Advanced settings). Runtime config 13/13 pass, app all-target cargo check exit 0. Debug app SHA256 790F0D019369DFBFE46F9059DE2B532283520548E9E571A75FC42163872436DB, screenshot SHA256 BDC1776E3B417E87C186AFED536D3E07B43BD785706CAA0FACA48BE7496C551A.
