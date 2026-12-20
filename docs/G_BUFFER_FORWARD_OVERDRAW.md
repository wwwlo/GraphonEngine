
# G-buffer + Forward Lit overdraw: `test_terrain`

## Result

Forward opaque retains **read-only LessEqual by default**. The optimization
investigated here uses a **Fill-matched Equal** depth test only for certified,
ordinary generated Surface graphs. It shares the actual Fill vertex module and
keeps the original alpha, stochastic phase, fade, textures, lighting and draw
order. It adds no pass, copy, readback, depth write, frame-in-flight slot, or
GPU feature requirement. It remains a restart-only experiment:
`GRAPHON_FORWARD_EXACT_DEPTH=1`. The default does not build the extra
pipeline. See [the frame-pacing follow-up](G_BUFFER_FORWARD_REGRESSION.md).

On RTX 4070 Ti / Vulkan 581.80, camera bookmark 1 in `test_terrain.ges`, the net
**G-buffer + Forward Lit GPU p50 fell by 0.505–0.509 ms** in two reversed
600-frame pairs. The GPU span measured across the frame fell by 0.557–0.591 ms
at p50. This meets the 0.40–0.65 ms GPU target, not a 140 FPS display target.

## Workload and rasterization audit

Native fullscreen 2560×1440, render scale 1, same camera
(94.540215, 3.331926, −41.794415), GI Off, SSR indirect On, focused Windows
Vulkan Immediate, three native images, configured latency 2. Isolated Debug
editor and scene/preferences copies, no driver, OS or user preference changes.
A short headless query run used this camera and renderer, not windowed pacing.
Opaque rendered samples are single-sampled.

| Class / stage | Draw calls | GPU instances | Index refs | VS invocations | FS invocations | Passed samples |
|---|---:|---:|---:|---:|---:|---:|
| PBR sections/fallback · G-buffer | 4 | 4 | 84 | 44 | 4,348 | 2,898 |
| Other generated SG · G-buffer, predominantly terrain | 2 | 2 | 81,702 | 39,638 | 2,762,170 | 1,256,418 |
| Grass SG · G-buffer Forward Fill | 42 | 10,063 | 1,374,912 | 466,917 | 17,128,871 | 2,093,910 |
| Grass SG · Forward Lit | 42 | 10,063 | 1,374,912 | 466,917 | 11,121,115 | 1,554,377 |

The row aggregates are per-frame medians over eight shader-counter samples.
Graphics-side draw arguments were read after the GPU generated them; allocated
bucket capacity was not used as instance count. No raw/free custom material,
tessellation, skinning, or non-grass Forward Lit draw contributed to this view.
Grass uses the actual `Grass_export_Mat.gmat` / `SpeedTree.gsg` with hashed alpha,
0.25 cutoff and 0.14 m fade. Final unique opaque winners from the material
identity mask: 1,554,307 Forward grass, 1,256,417 other SG, and 2,898 PBR.

Vulkan pipeline statistics are **shader invocations, not unique raster
coverage**: fragments can be culled early or run for derivatives; occlusion
reports samples passing tests for each draw (so repeated draws still count).
Precise occlusion was explicitly enabled only in the isolated diagnostic HAL;
this is not a production feature or performance mode. See
[Vulkan query semantics](https://docs.vulkan.org/spec/latest/chapters/queries.html).
CompareAlways/no-depth-write controls changed only the selected measurement
stage; downstream output from those controls was not used:
both grass controls ran 18,081,764 FS invocations and passed 2,692,168 samples
at p50 before considering the real opaque depth test. Existing automatic
depth rejection already removed 5.3% of Fill FS and 38.5% of Forward Lit FS
relative to those controls. Relative to the number of unique winners, FS counts
quantify excess work, not an exact geometric overdraw ratio.

| Candidate (separate GPU probe, stats enabled) | Forward FS invocations | Forward GPU p50 | Raw output |
|---|---:|---:|---|
| Original LessEqual | 11,121,115 | 0.846 ms | Reference |
| Force early fragment tests, still LessEqual | 11,121,115 | 0.847 ms | 43/43 equal |
| Fill vertex module + Equal | 1,554,938 | 0.334 ms | 43/43 equal |
| Same Equal plus forced early tests | 1,554,938 | 0.333 ms | 43/43 equal |

Equal avoids **86.0%** of original Forward FS invocations. Vertex/primitive
counts, draw order, and depth-qualified coverage are unchanged. Moving only
derivative-independent TBN arithmetic behind coverage and stable per-batch
front-to-back ordering each passed 34/34 byte checks, but did not make a
measurable improvement or reduce Forward invocations; neither shipped. No
implicit-derivative texture sample was placed after divergent discard. We did
not re-add a fade coverage prepass or reuse quantized G-buffer material values
in shading.

## Implementation and safety boundary

- In Fill the main depth is written with LessEqual; between Fill and base it
  cannot be replaced by an active writer. If a valid lit fragment could pass
  LessEqual, the identical Fill vertex and coverage offered its same depth.
  It is either equal (including ties) or already behind a nearer value.
  Equal skips the otherwise wasted shader invocation for a hole where
  alpha/fade did not write depth and a farther surface remains. It **does not**
  bypass alpha processing for a depth tie.
- The pipeline uses the actual same invariant `vs_mesh` entry module for
  Fill and lit, identical culling and no depth bias. Same instance page,
  material parameters, global frame state and DepthFade view supply alpha,
  with the main camera's hashed threshold. No ordering change.
- Eligibility is a conservative typed-node allowlist (texture/sampler,
  scalar parameters, Remap/Power/Multiply, SurfaceOutput), numeric finite
  socket defaults, replace/zwrite, and no user imports, custom/free WGSL,
  subgraphs or custom vertex/displacement. This is intentionally not an
  assertion of parity for every SG. A missing/invalid exact pipeline retains
  the original generated Fill + LessEqual variant.
- The actual encoded order/skip plan must contain FadeDepthCopy, main G-buffer
  and Forward Base, in order, and only audited depth-preserving stages between
  Fill and Base. Any active MaterialPass draw with an enabled pre-light stage,
  two-phase camera mode, strict dither/guide replay, alternate debug mode,
  unrecognized stage, skin/morph/tessellation/published deformation or shader
  outside the contract keeps LessEqual. The rule is evaluated on each frame
  and builds the exact variant again when eligible graph identity changes.
  The canonical PBR, raw/free and late Forward/transparent/shadow paths are
  unchanged.

## Live A/B measurement

Two reversed pairs, each 600 stable frames (450–1049), same instrumented
Debug executable for A and B. Raw device GPU timestamps were joined by stream
and frame ID. Extent = last supported timestamp minus first in the same frame;
frame end interval uses adjacent supported GPU markers. GPU timestamps were
enabled only for the dense pass measurements, off for throughput and
PresentMon. These measurements do not treat pass sums as presentation time.

| Dense (GPU ms) | A1 → B1 p50 | A2 → B2 p50 | A1 → B1 p95 | A2 → B2 p95 |
|---|---:|---:|---:|---:|
| G-buffer | 1.507 → 1.506 | 1.510 → 1.508 | 1.598 → 1.658 | 1.600 → 1.660 |
| Forward Lit | 0.779 → 0.279 | 0.782 → 0.279 | 1.018 → 0.288 | 1.022 → 0.288 |
| Same-frame G-buffer + Forward Lit | 2.292 → 1.787 | 2.298 → 1.788 | 2.532 → 2.021 | 2.541 → 2.018 |
| Full measured GPU span | 8.490 → 7.933 | 8.502 → 7.911 | 8.788 → 8.187 | 8.803 → 8.148 |
| Consecutive GPU end markers | 8.769 → 8.245 | 8.804 → 8.231 | 9.921 → 8.840 | 9.781 → 8.740 |

Full measured span p99 A1→B1 9.750→8.288 ms, A2→B2 9.751→8.209 ms.
End-marker interval p99 10.828→9.985 / 10.367→9.806 ms.
All 600 frames per dense case carried the G-buffer, Forward and TAA timestamp
anchors; 599 adjacent pairs per case.

| Timing OFF | App FPS A → B | App p50 / p95 / p99 ms A → B | Displayed FPS | Shown / dropped of 600 | Present→display p50 ms |
|---|---:|---:|---:|---:|---:|
| Parallel 8, AB | 116.17 → 118.94 | 8.48/11.91/12.99 → 8.09/10.81/12.94 | 114.74 → 112.86 | 593/7 → 570/30 | 21.09 → 20.16 |
| Parallel 8, BA | 108.38 → 115.09 | 8.57/11.48/50.21 → 7.92/10.85/49.98 | 106.56 → 110.36 | 590/10 → 575/25 | 21.47 → 20.01 |
| Serial, AB | 103.50 → 116.93 | 8.60/12.45/54.35 → 7.68/10.67/13.75 | 100.27 → 110.25 | 581/19 → 566/34 | 20.03 → 19.13 |
| Serial, BA | 115.33 → 121.52 | 8.61/11.32/13.36 → 7.69/10.76/12.25 | 112.20 → 113.54 | 583/17 → 560/40 | 20.36 → 18.98 |

Every timing-OFF run had 600/600 unique PresentMon QPC matches on the same
swapchain, 144 Hz, actual Composed: Flip and unchanged three native images.
Present→display p95/p99 were lower in both pairs and both encode modes (see
raw analysis); this is ETW delay and **not** click-to-photon latency.
Displayed p95 remained ~13.89 ms, while displayed p99 varied with long stalls
(~13.9–55.6 ms overall). Neither fixed-display cadence nor a universal increase
in displayed FPS was demonstrated. Drops increased during these runs as
submission cadence changed. CPU encode sometimes took 43–58 ms with either
pipeline and in both 1- and 8-range modes; duration alone does not identify a
scheduler or driver cause. The tests did not change present or encode defaults.

## Correctness and repeatability

The exploratory unguarded candidate had 169/169 byte-identical rendered
attachments across static, odd 1553×843, camera cut, and moving camera
sequences. The same candidate **failed intentionally** when the G-buffer
stage was bypassed: 15/42 attachments changed, including HDR, reflect, fog
and final, despite unchanged depth/mask. The production guard uses the
original LessEqual in that case, not an error-path shader.

The guarded Vulkan build independently selected 42 exact-depth draw ranges
per static frame (and repeated the 86% FS reduction). Across nine guarded
pairs: **379/379 byte-identical** attachments. With the same G-buffer
bypass, selection was zero, and valid direct Forward HDR was preserved.
Strict dither/coverage replay and active two-phase also selected zero.
Replacing the same graph in memory with a graph outside the proof switched
42 → 0 → 42 draws as the variant was reloaded and restored.

A separate private copy of Ground.gmat executed a real pre-lighting,
depth-only MaterialPass. GPU timestamps recorded the pass and readback
showed 3,686,400 of 3,686,400 depth pixels reset to 1.0, versus 2,813,622
depth-covered pixels in normal rendering. The guard selected zero Equal
draws, preserving all 42 attachments. Forcing Equal despite the real depth
overwrite changed 15/42 attachments (including HDR and final). This
confirms the hazard and the fallback rather than inferring the result from
an authored pass that the GPU did not run.

Stock Debug compilation from master (no diagnostic HAL or shader overrides)
succeeded. The renderer suite passed **1081 tests, 0 failed, 39 ignored**.
Five stock Vulkan smoke configurations passed: Forward fade, all-Forward
fade, motion vectors with reset, late Forward resolve, and MaterialPass with
material/shader reload. The full application library suite was
**1879 passed, 1 failed, 24 ignored**. The only failure was the pre-existing
headless scatter-window visibility assertion
(`scatter_window_visible_headless_both_variants`, «Залить объект» in docked
mode). The same failure at the same line is in the pre-change baseline
`target/selected-egui/test-scatter-archived.log`; the renderer patch does not
change that editor code or its test.

Raw captures, isolated build/test driver, query counters, original SHA-256
manifest, headless readbacks, ETW and JSON: `target/gbuffer-forward-overdraw/`.
Read `draw-summary.json`, `quality-summary.json`, `summary.json` and
`live-metrics.json`; `accept/` holds phase-by-phase raw blobs and manifests,
`runs/` contains copy-only prefs and captures. The main repo stayed on master,
without commit, push, worktree, preference rewrite, or source CSV replacement.
