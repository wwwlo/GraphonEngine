# Cluster Foliage Rendering — GPU residency and camera culling

This implementation extends the existing scatter/grass path and deliberately does not change the scene format, mesh instances used by shadows, reflection probes, raytracing, GI or simulation.

## Resident data layout

FoliageTables (crates/graphon_render/src/foliage.rs) contains:

| Table | Bytes/row | Data |
| --- | ---: | --- |
| FoliageInstance | 16 | Canonical GPU Object slot, species index, stable 64-bit object ID |
| FoliageSpecies | 48 | Mesh, material, Shader Graph/static variant, shadow/transparent flags |
| FoliageCluster leaf | 96 | World AABB/sphere, local integer cell/page, owner ID, instance range |
| FoliageCluster parent | 96 | World AABB/sphere, local integer cell, owner ID, leaf range |
| FoliageRegion | 96 | World AABB/sphere, local integer cell, owner ID, parent range |

Each cluster's [start, count] refers to contiguous rows of the next
table. There is one copy of each actual instance transform in the canonical
GPU instances_buffer; foliage table rows contain indices instead of a
second copy of Object. Stable point serials survive retained-point edits,
reorders and inserts. Unchanged regions, parents and leaves reuse CPU Arc
allocations; unchanged resident tables skip GPU uploads.

Default spatial tuning: leaf 4 m / max 128 points per page, parent 16 m,
region 128 m. Override with GRAPHON_FOLIAGE_LEAF_M,
GRAPHON_FOLIAGE_LEAF_BUDGET, GRAPHON_FOLIAGE_PARENT_M,
GRAPHON_FOLIAGE_REGION_M. Pages are bounded to 64–256 points.

## Fully GPU-driven camera classification (stages 4–5)

shaders/foliage_cull.wgsl runs four ordered compute dispatches:

1. cull_regions: region sphere against six current-camera frustum planes,
   propagating Outside / Intersecting / Inside to parent status rows.
2. cull_parents: skip children of rejected or fully accepted parents;
   classify only intersecting parent spheres; propagate to leaves.
3. cull_leaves: same operation, propagating into instance status rows.
4. cull_instances: intersecting leaves classify Object.bounds; accepted
   leaves skip per-instance tests. The result is a camera-only rejection
   marker Object.params5.x = -1.

Invalid or unbounded bounds fail open. Static-material eligibility (no
skinning, morph, tessellation, deformation or vertex-moving Shader Graph)
is checked at frame preparation and uploaded as a small packed flag stream.
The original params5.x movement marker is uploaded alongside this flag,
and the GPU restores it for visible/ineligible instances every frame,
including after camera movement. CPU never builds the camera visibility
mask in GPU mode.

The existing gpu_cull (shaders/cull.wgsl) consumes the marker, performs
its own conservative culling and GPU visibility compaction, then populates
the existing indirect render arguments. No per-frame CPU visible-instance
readback, CPU draw list rebuild or new per-species indirect ABI is required.
The marker is interpreted only by the main-camera early cull; shadow,
reflection/probe and GI paths retain the complete source scene.

### Controls and limitations

GRAPHON_FOLIAGE_GPU_CULL=0 opts out of GPU hierarchy and restores legacy
CPU camera cluster classification. GRAPHON_SCATTER_CULL=0 disables camera
cluster culling. GRAPHON_FOLIAGE_GPU_STORAGE=0 disables resident foliage
table uploads. Devices without at least seven storage bindings per compute
stage or the required buffer capacity use the existing per-instance GPU
frustum path, failing open rather than dropping geometry.

The GPU compute produces camera-only visibility. Shadow cascades and
other camera views keep their own culling; this implementation does not
attempt to filter those views with the editor camera.

## Regression commands

From the repository root, with the assigned workspace checked out:

cargo test --locked -p graphon_render --lib foliage
cargo test --locked -p graphon_render --lib foliage_gpu_hierarchy_device -- --ignored --nocapture
cargo test --locked -p graphon_app --lib world::extract::tests
cargo test --locked -p graphon_app --lib thirty_thousand_grass_instances_survive_camera_cluster_culling
cargo run --locked -p graphon_app --bin scatter_camera_smoke

Profile with scatter_perf_smoke; prep counters expose foliage resident
bytes, uploaded bytes and dispatch count.
## Windows GPU validation — 2026-12-12

- cargo check --locked -p graphon_render -p graphon_app --lib: passed.
- Naga WGSL parse and validation of shaders/foliage_cull.wgsl: passed.
- cargo test --locked -p graphon_render --lib foliage: 7 passed.
- foliage_gpu_hierarchy_device run on an actual GPU: passed. Tested
  camera motion, rejection of offscreen leaf groups, rejection recovery,
  and restoration of the previous movement flag.
- cargo test --locked -p graphon_app --lib world::extract::tests:
  6 passed.
- 30,000-grass-instance snapshot/cluster coverage: passed on the
  compiled test executable in GPU and legacy CPU modes.
- scatter_perf_smoke on the Vulkan backend: passed; 20 scenario/camera
  combinations. The full scene contains 11,634 objects, of which 11,606
  are grass/scatter. The results are in
  artifacts/scatter_perf/scatter_perf_gpu_cluster_45.csv and
  artifacts/scatter_perf/scatter_perf_gpu_cluster_45.json.
  This was a smoke run with two measured frames per camera; it is
  insufficient to establish statistically meaningful speedups.

Existing unrelated smoke limitation: scatter_camera_smoke renders the
scene and writes its diagnostic PNGs, but its strict static-flicker
assertion (under 1/255 average change) fails with GPU foliage culling
(1.611/255), legacy CPU cluster culling (1.553/255), and all cluster
culling disabled (1.544/255). Thus it is not a valid unconditional
pass criterion for the cluster migration until the preexisting temporal
rendering jitter/noise is addressed. The assertion has not been weakened.
Diagnostic images for both culling modes are preserved under
artifacts/foliage_gpu_ab/.
## Stage 6 — GPU cluster/density LOD

Mesh LOD is already chosen by the renderer's GPU select_gpu_lod code,
with screen-space thresholds and the existing per-mesh LOD hysteresis.
The foliage extension adds **density LOD** for small, distant instances.

- The extractor writes each leaf's average instance sphere radius into
  FoliageCluster.aabb_min.w. The original XYZ AABB is unchanged.
- The leaf compute pass projects the radius into current-view pixel units
  (using the internal viewport height). A smooth transition from full
  density to a configurable minimum starts when geometry is smaller than
  the pixel threshold. Invalid bounds, near-plane crossings and large
  individual models retain full geometry.
- A per-leaf 16-bit density state persists in the storage buffer across
  frames. A small deadband and bounded slew (default 0.08 density per
  frame) prevent whole-cluster transitions on camera movement.
- An independent stable 64-bit object identity is hashed to a fixed
  uniform random value. Each frame only the retained probability changes;
  membership is nested and does **not** depend on instance order, leaf
  page, camera jitter or frame number. This is stable stochastic density
  thinning, not a random frame-to-frame dissolve.
- Camera-only density rejection reuses the established main-camera
  params5.x negative marker. Shadows, reflection, GI and RT still have
  the complete instance table. Nonstatic/deformed Shader Graph geometry
  never enters this density culling path.
- Reallocation or topology changes reset the persisted leaf density,
  preventing stale state from being applied to a different cell/page.

Configuration (environment variables):

| Variable | Default | Effect |
| --- | --- | --- |
| GRAPHON_FOLIAGE_DENSITY_LOD | 1 | Set to 0 for full foliage density |
| GRAPHON_FOLIAGE_DENSITY_START_PX | 4.0 | Pixel radius at which density reaches 1.0; range 0.5–64 |
| GRAPHON_FOLIAGE_DENSITY_MIN | 0.25 | Far minimum retained proportion, 0.125–1.0 |
| GRAPHON_FOLIAGE_DENSITY_SLEW | 0.08 | Maximum fraction change per frame, 0.005–0.5 |

The count of visible instances is an expected fraction of eligible tiny
foliage; no per-cluster CPU count/readback is performed. GPU density
thinning does not replace mesh LOD, and because it only applies to the
main camera it does not yet reduce shadow-pass work.

## Stage 7 — GPU compaction and indirect draw integration

The existing cs_cull_early / cs_cull_late pipeline owns per-mesh/LOD
visibility compaction and indirect args. The foliage compute pipeline is
recorded before cs_cull_early; the negative marker is consumed there and
the accepted instances continue to the existing append_visible path.
Compatible mesh/material/LOD buckets, not individual plants, determine
CPU draw submissions. The existing GPU graph-bucket compaction is
retained for Shader Graph and forward rendering. No separate foliage
draw-call stream is required, avoiding a second source of truth for
instance membership.

The physical-GPU regression foliage_gpu_hierarchy_device includes a
128-instance density test with stable IDs, static camera determinism,
smooth approach transition and full-density opt-out.
## Stage 6–7 regression evidence (Windows/Vulkan, 2026-12-12)

- cargo check --locked -p graphon_app -p graphon_render --lib: PASS.
- cargo check --locked -p graphon_app --bin graphon_app: PASS.
- cargo test --locked -p graphon_render --lib foliage: 7 passed,
  1 opt-in physical-GPU test skipped by the default filter.
- cargo test --locked -p graphon_render --lib foliage_gpu_hierarchy_device
  -- --ignored --nocapture: 1 physical-GPU test passed. This exercises
  region/parent/leaf inheritance, correct rejection, stable hash membership,
  128 distant instances (minimum 25% density), monotonic density recovery
  on camera approach, gradual transitions and density-LOD opt-out.
- cargo test --locked -p graphon_app --lib world::extract::tests:
  6 passed, including 30,000 points and incremental hierarchy reuse.
- The updated compiled graphon_app test executable passed
  thirty_thousand_grass_instances_survive_camera_cluster_culling with both
  GRAPHON_FOLIAGE_GPU_CULL=1 and =0, and passed
  scatter_instances_have_derived_object_ids with the GPU mode enabled.
  The large-scene test checks mean-radius leaf metadata, GPU object slots,
  all 30,000 unique stable IDs and hierarchy range coverage.
- Naga validation of shaders/foliage_cull.wgsl: PASS.
- rustfmt --check and git diff --check for changed sources: PASS.

Vulkan scatter_perf_smoke ran successfully in two independent control
configurations, each with 20 scenario/camera combinations; both returned
exit 0. For the full variant there were 11,634 objects, including 11,606
foliage instances. Raw CSV/JSON:

- artifacts/scatter_perf/scatter_perf_density_stage6_on.{csv,json}
- artifacts/scatter_perf/scatter_perf_density_stage6_off.{csv,json}

Representative CPU *encode* p50 (ms) for full variant; source count stays
unchanged because density selection happens entirely in GPU compute:

| Camera | Density on | Density off |
| --- | ---: | ---: |
| bookmark1 | 14.70 | 15.37 |
| bookmark2 | 11.52 | 15.57 |
| bookmark3 | 10.04 | 12.26 |
| orbit | 10.22 | 11.17 |

These are **smoke measurements with only two sampled frames per camera**,
not statistically reliable performance comparisons; no GPU timing was
captured. They prove code paths and workload integration, not an FPS win.
The existing static-flicker issue in scatter_camera_smoke was established
in stage 5 as also present without cluster culling; its threshold has not
been modified.

Stage 7 reuses the already GPU-populated per-mesh/LOD indirect draw slots
(resources/getters.rs; passes/gbuffer.rs; passes/forward_lit.rs and their
forward/shadow alternatives). As designed, the density stage does not
allocate per-plant draw calls, add CPU-visible membership readback, or
change shadow/probe/RT source geometry.
## Stage 8 — GPU-driven shadow-volume cluster culling

This stage adds multi-volume hierarchy classification without reusing the
editor-camera visibility marker or camera-dependent foliage Density LOD.
The original CSM/point-shadow rendering, per-mesh-section compaction
and draw_indexed_indirect stay authoritative.

- The extractor writes a parent-region index in parent.children.z and
  parent-leaf index in leaf.children.z. They are GPU-resident and preserve
  the contiguous child ranges of the scene hierarchy.
- shaders/foliage_shadow_cull.wgsl classifies each region, parent and leaf
  against exactly the normalized six-plane frusta already uploaded for
  up to 40 shadow volumes (CSM cascades and point-light faces).
  Classification is inherited: once outside/inside, descendants need no
  further plane tests. Intersecting nodes continue recursively.
- Two u32 words encode **outside** bits for volumes 0–39; another two
  encode **inside** bits. A final GPU scatter writes the four-word mask
  directly into the canonical Object slot. It does not duplicate model
  transforms and does not use a CPU-visible list or GPU-to-CPU readback.
- shaders/shadow_cull.wgsl consumes the masks before its existing
  per-instance, per-volume test. Outside clusters skip entirely; inside
  clusters bypass six plane tests. Intersecting clusters run the original
  per-instance tests. The shader continues to perform shadow-caster
  filtering and populate existing indirect command counters/lists.
- Only static, nondeforming meshes have nonzero masks. Skinning, morph
  targets, tessellation, GPU deformation, vertex-displacing Shader Graph
  materials and special geometry passes remain on the conservative
  per-instance fallback. Masking does not depend on camera culling.
- Mask buffers are cleared before each shadow pass, even when hierarchy
  support is unavailable or disabled, so an opt-out cannot reuse a stale
  outside/inside decision from a previous frame. Reallocation rebuilds
  the dedicated bind group. A short/incomplete mask buffer is read only
  within arrayLength; all remaining objects use the original fallback.
- The pipeline uses at most seven storage buffers per compute stage;
  devices with fewer supported bindings keep their original shadow cull.
  The storage cost is 16 bytes per canonical Object, 16 bytes per cluster,
  and 4 bytes per canonical Object for static-eligibility flags. Static
  eligibility uploads use changed 64-element ranges.

Use GRAPHON_FOLIAGE_SHADOW_CULL=0 to disable the new GPU hierarchy while
retaining original per-object shadow filtering and indirect rendering.

The physical-GPU regression
foliage_shadow::tests::foliage_shadow_hierarchy_physical_gpu
checks nested classification, both halves of the 40-volume bitset,
intersecting leaves, deformation eligibility, camera-independent stable
mask membership, and clearing on a disabled subsequent frame.
### Independent physical-GPU integration validation (2026-12-12)

While the shared Cargo target was locked by other builds, an independent
wgpu harness in artifacts/foliage_gpu_logs/shadow_stage8_standalone_gpu.rs
compiled and executed the exact foliage_shadow_cull.wgsl and the production
shadow_cull.wgsl (with objects.wgsl expanded). Both shaders passed Naga
module validation. On a physical GPU:

- Four compute stages produced the expected outside/inside mask for 34
  independent shadow volumes: [0x2, 0x1, 0xfffffffd, 0x2].
- The production cs_shadow_cull used the actual bound hierarchy mask to
  populate its existing per-volume indirect args. All 40 instance counts
  were correct with the hierarchy enabled.
- Repeating the same shadow workload with hierarchy masks zeroed
  produced exactly the same 40 indirect instance counts. This verifies
  that the conservative GPU fallback matches the original culling.

The harness exercises the production shader and GPU indirect buffers,
but is not a substitute for the full crate tests/editor/Vulkan smoke.
### Stage 8 Rust regression results (Windows, 2026-12-12)

- cargo check --locked -p graphon_render -p graphon_app --lib: PASS.
- cargo test --locked -p graphon_render --lib
  foliage_shadow_hierarchy_physical_gpu -- --ignored --nocapture:
  one physical-GPU test passed; zero failures.
- The current graphon_render test executable ran the foliage test filter:
  seven ordinary tests passed; the two opt-in GPU tests were skipped
  by the filter, then run explicitly and each passed.
- The earlier GPU camera-hierarchy test and the new 40-volume shadow
  hierarchy GPU test both passed on the updated renderer.
- cargo test --locked -p graphon_app --lib world::extract::tests:
  six tests passed; zero failures.
- The current graphon_app test executable passed
  thirty_thousand_grass_instances_survive_camera_cluster_culling with
  GRAPHON_FOLIAGE_GPU_CULL=1 and =0, plus
  scatter_instances_have_derived_object_ids. The 30,000-instance test
  checks all leaf->parent and parent->region indices.

Full text logs: artifacts/foliage_gpu_logs/foliage_stage8_check2.log,
foliage_stage8_gpu_test.log, foliage_stage8_extract_tests.log,
and shadow_stage8_standalone_gpu.log (all relative to the project root).
### Stage 8 Vulkan runtime A/B smoke (2026-12-12)

- cargo check --locked -p graphon_app --bin graphon_app: PASS.
- scatter_perf_smoke with GRAPHON_FOLIAGE_SHADOW_CULL=1: PASS,
  exit code 0, 20 scenario/camera combinations.
- The same compiled executable with GRAPHON_FOLIAGE_SHADOW_CULL=0:
  PASS, exit code 0, 20 scenario/camera combinations.
- Both full-scene variants retained 11,606 foliage instances in the
  source snapshot (camera-dependent GPU selection remains unchanged).
- The test generated asset .meta sidecars, which were restored after
  execution. No tracked asset changes remain.
- WGPU/Vulkan reported nonfatal loader, missing texture, UV and
  Equal-depth @invariant warnings that also occur in existing smoke
  scenes. Neither run produced a fatal shader/device error.

Raw data:
- artifacts/scatter_perf/scatter_perf_shadow_stage8_on.csv
- artifacts/scatter_perf/scatter_perf_shadow_stage8_on.json
- artifacts/scatter_perf/scatter_perf_shadow_stage8_off.csv
- artifacts/scatter_perf/scatter_perf_shadow_stage8_off.json
- artifacts/foliage_gpu_logs/foliage_stage8_smoke_on.log
- artifacts/foliage_gpu_logs/foliage_stage8_smoke_off.log

The following full-scene numbers are CPU encode p50 (milliseconds)
for traceability only:

| Camera | Shadow hierarchy ON | Shadow hierarchy OFF |
| --- | ---: | ---: |
| bookmark1 | 63.95 | 16.72 |
| bookmark2 | 14.82 | 60.26 |
| bookmark3 | 15.59 | 17.17 |
| orbit | 17.62 | 63.04 |

The smoke ran GRAPHON_SCATTER_PERF_FRAMES=2,
GRAPHON_SCATTER_PERF_WARMUP=1 and GRAPHON_GPU_TIMING=0. Large
cross-camera CPU timing fluctuations make this an integration check,
**not** a statistically credible FPS or GPU-duration comparison.
Performance claims require a longer A/B run with GPU timestamps,
repeatable warmup, stable background load and equal frame workload.
The standalone 40-volume physical-GPU regression validates output
equivalence of the existing indirect draw counters in ON/OFF modes.

## Stage 9 — GPU timestamp profiling and small-scene fast path (2026-12-13)

The `shadow_cull` stage now has separate GPU timestamp regions for
`foliage shadow hierarchy` (mask clear + four hierarchy dispatches)
and the existing `shadow cull` pass. The original CSM rendering stage
is measured independently. The scatter smoke can isolate a variant and
camera via `GRAPHON_SCATTER_PERF_ONLY_VARIANT` and
`GRAPHON_SCATTER_PERF_ONLY_CAMERA`, and writes
`artifacts/scatter_perf/shadow_gpu_<tag>.csv`.
Missing asynchronous timestamp readbacks are recorded as zero, excluded
from positive-only percentile estimates and counted explicitly.

For reproducible paired A/B sampling, run:

    powershell -NoProfile -File scripts/foliage_shadow_ab.ps1 -Frames 96 -Warmup 24 -Pairs 2 -Tag stage9

The script tests full foliage at bookmark1 with TIMESTAMP_QUERY, runs
ON / OFF / OFF / ON to mitigate monotonic clock/thermal drift, rejects
mismatched scenes and insufficient valid GPU samples, and writes raw
measurements and a per-pair summary to `artifacts/scatter_perf`.

Measured physical-GPU results on the tested full scene, 11,606 foliage
instances, 96 frames + 24 warmup each run (92 valid samples/run):

| Pair | Mode | Hierarchy p50, ms | Main shadow cull p50, ms | Combined p50, ms | CSM render p50, ms |
| --- | --- | ---: | ---: | ---: | ---: |
| 1 | ON | 0.048128 | 0.009632 | 0.057760 | 0.944128 |
| 1 | OFF | 0.007168 | 0.009888 | 0.017056 | 0.943104 |
| 2 | OFF | 0.006144 | 0.009856 | 0.016000 | 0.942080 |
| 2 | ON | 0.047104 | 0.008576 | 0.055680 | 0.940032 |

The hierarchy costs roughly 0.04 ms more than its fallback on this scene;
the CSM drawing stage does not show a matching reduction. These are
GPU pass times, **not an FPS measurement** and not proof of performance
on larger scenes.

**Automatic fast-path policy:** Unless explicitly overridden, enable
hierarchical shadow culling only when at least 32,768 foliage instances
are present. Below that, preserve normal per-instance shadow culling and
clear all hierarchy masks to prevent stale rejection. The threshold is
a conservative heuristic based on the small-scene measurements, not a
claim that 32,768 is universally optimal.

- `GRAPHON_FOLIAGE_SHADOW_CULL=1`: force hierarchy ON regardless of count.
- `GRAPHON_FOLIAGE_SHADOW_CULL=0`: force hierarchy OFF.
- Unset/auto: enable at or above the configured minimum.
- `GRAPHON_FOLIAGE_SHADOW_MIN_INSTANCES`: positive integer overriding the
  automatic threshold (defaults to 32768).

The standalone GPU hierarchy regression tests the low-level compute
implementation regardless of the scene-level policy; policy tests cover
threshold boundaries, explicit ON/OFF and configurable minima.

### Stage 9 implementation verification

- The updated renderer passed `cargo test --locked -p graphon_render
  --lib foliage -- --include-ignored --nocapture`: 10 passed, 0 failed,
  including both physical-GPU tests and the policy-boundary unit test.
- The profiling binary built successfully with the new policy in the
  existing shared Cargo target.
- Physical-GPU smoke on the full 11,606-instance scene with 12 warmup
  frames and 24 measured frames gave 20 valid timestamps per mode:
  automatic mode: hierarchy-span p50 = 0.007168 ms; forced ON:
  hierarchy-span p50 = 0.048128 ms. Auto therefore selected the
  intended per-instance fallback on the tested smaller scene.
- The profiling script passed its PowerShell parser check and executed
  both the short sanity A/B and longer ABBA series successfully.
  Unmodified shader/material paths and existing indirect-draw parity
  regressions were retained.
- Smoke-generated tracked asset metadata sidecars were restored;
  no source assets were changed by these benchmarks.

## Stage 10 — fused shadow leaf classification and parallel scatter (2026-12-13)

The original four-pass GPU shadow hierarchy classified regions, parents,
and leaves in separate dispatches and then launched a fourth dispatch where
**one invocation processed every object slot in one leaf sequentially**.
This left most lanes idle and introduced another GPU dispatch/barrier.

The default hierarchy path now performs **three** passes:
1. `shadow_regions`: per-region inherited shadow-frustum masks.
2. `shadow_parents`: per-parent inherited masks.
3. `shadow_leaves_scatter`: one workgroup per leaf. Lane 0 classifies the
   leaf against the still-intersecting shadow volumes, shares its mask via
   workgroup memory and `workgroupBarrier`, and all 64 lanes write distinct
   object slots with a 64-wide strided loop. The per-leaf hierarchy state
   remains written for parity/debug. Canonical mask clearing, static
   eligibility, 40-volume bit assignment, and the original indirect shadow
   culler remain unchanged.

`GRAPHON_FOLIAGE_SHADOW_FUSED=0` explicitly enables the original
four-pass implementation. Unset or `=1` selects fused for supported
workloads. When `leaf_count` exceeds
`max_compute_workgroups_per_dimension`, the renderer automatically uses
the original four-pass implementation; the GPU hierarchy itself is still
gated by the stage 9 minimum-instance policy. No changes were made to
`master`, CPU-visible shadow lists, or the material/shadow pipelines.

**Validation:** `cargo test --locked -p graphon_render --lib foliage --
--include-ignored --nocapture` passed **10/10 tests**, including the
physical-GPU hierarchy regression. That test now has a 256-member leaf
plus three distinct single-member leaves (259 canonical objects),
covering all 64 scatter lanes, strides beyond the first 64 elements,
invalid static eligibility, 40 shadow volumes, inside/outside propagation,
conservative intersecting bounds, disabled-frame clearing, and exact
fused-versus-four-pass GPU mask equivalence. CPU policy tests verify
workgroup-limit fallback and the explicit opt-out.

**GPU timestamp A/B** on the existing full terrain scene, camera
`bookmark1`, 11,606 foliage instances, 24 warmup + 96 measured frames,
92 valid samples/run, with pairs ON/OFF/OFF/ON. Both A/B modes forced
`GRAPHON_FOLIAGE_SHADOW_CULL=1`; ON means fused and OFF means legacy.

| Pair | Implementation | Hierarchy p50, ms | Main shadow cull p50, ms | Combined p50, ms | CSM p50, ms |
| --- | --- | ---: | ---: | ---: | ---: |
| 1 | Fused | 0.027648 | 0.008512 | 0.036160 | 0.936960 |
| 1 | Legacy | 0.047104 | 0.009024 | 0.056128 | 0.948224 |
| 2 | Legacy | 0.047104 | 0.009280 | 0.056384 | 0.944128 |
| 2 | Fused | 0.026624 | 0.008928 | 0.035552 | 0.943104 |

Fusing lowers the combined GPU selection stage by approximately **36%**
compared with the original hierarchy in this scene. The ordinary
per-object shadow fast path from stage 9 (about 0.016–0.017 ms)
remains cheaper at this foliage count, hence its automatic threshold
is preserved. CSM render time does not show a significant improvement;
these measurements are **not** an FPS speedup claim.

The reproducible test is:

    powershell -NoProfile -File scripts/foliage_shadow_ab.ps1 -Compare fused -Frames 96 -Warmup 24 -Pairs 2 -Tag stage10_fused

It produces `artifacts/scatter_perf/shadow_ab_stage10_fused_summary.csv`,
`shadow_gpu_stage10_fused_{1,2}_{on,off}.csv` and corresponding smoke
logs/JSON. The same script's default `-Compare hierarchy` retains
the original stage-9 hierarchy ON/OFF A/B behavior.
