# GPU visibility and indirect rendering audit — 2026-12-16

## Scope and status

Audited the existing GraphonEngine `master` pipeline, including `gpu_cull`,
`gpu_cull_late`, procedural Scatter, GPU Scene, foliage hierarchy, camera/Hi-Z
culling, G-Buffer, forward, Shader Graph, CSM/point-shadow culling, and indirect
argument preparation. **This is an audit and verified compatibility/CPU-path
optimization, not a claim that the complete GPU Visibility/LOD/Compaction
milestone is implemented.**

No clone or additional worktree was created. Original uncommitted edits to
`assets/scenes/test_terrain.ges` and its metadata were preserved.

## Existing execution path

1. World/scene extraction emits canonical instance metadata, dirty events, and
   procedural tile descriptors. Persistent GPU Object records are maintained by
   `graphon_render::resources` and `procedural_scatter`.
2. Dirty procedural tiles are regenerated with
   `shaders/scatter_generate.wgsl` into the same canonical Object buffer.
   They do not require per-blade CPU transforms or visibility readback.
3. The pre-existing `foliage_cull.wgsl` traverses
   Region → Parent → Leaf → Instance for resident *legacy foliage* tables.
   This hierarchy does **not** yet traverse the new procedural Scatter tile
   database directly.
4. `cs_cull_early` classifies canonical Object slots using frustum, distance,
   optional Hi-Z and object/LOD history. `cs_cull_late` resolves two-phase
   visibility when enabled. PBR visible indices are compacted into per-mesh/LOD
   indirect lists using bounded atomic/CAS slot reservation. These are **not**
   scan/prefix-sum/scatter compaction passes.
5. Existing draw stages consume GPU indirect argument buffers. The CPU writes
   safe per-mesh/LOD slot templates and geometry ranges; GPU writes visible
   instance counts and indices. The normal PBR path does not require the CPU
   to read back the current GPU visible count.
6. Shadow frusta/volumes are independent of main-camera occlusion; casters
   outside the camera view are not rejected merely due to camera visibility.
   Point faces share mesh geometry/LOD templates, but have independent GPU
   visible-instance lists.
7. Procedural Shader Graph index ranges are GPU-generated, but their bucket
   metadata and current culling integration still differ from the canonical
   PBR indirect path. Some mixed Shader Graph/material paths retain
   CPU-generated buckets and legacy asynchronous occlusion flags.

## Changes in this patch

- The late-pass zero-instance guard and main occlusion activation account for
  `total_instance_slots(snapshot)`, not only `snapshot.instances.len()`.
- `OcclParams.lod.w` identifies the boundary between CPU-extracted and
  GPU-generated Objects. GPU-generated canonical PBR Objects can be
  frustum/Hi-Z tested even though no CPU eligibility row exists. SG, sectioned,
  and disabled candidates remain conservative/fail-open.
- GPU LOD is enabled for canonical base-PBR-only scenes even without two-phase
  Hi-Z. Mixed Shader Graph/material scenes keep the existing gating.
- LOD hysteresis history follows stable per-object identity independently
  from depth-pyramid validity, avoiding repeated hysteresis reset when Hi-Z
  is disabled/reset on camera cuts/resize.
- Identical point-shadow cubemap face geometry/LOD indirect templates are
  copied from the first point face instead of recomputing each mesh/section
  range for every face. Each face retains its own GPU culling.
- Shadow indirect argument uploads stop after the last **active** shadow volume
  rather than zeroing/uploading all 40 reserved volume slots. The GPU buffer
  layout and maximum-volume list-base offsets are unchanged, and the header
  volume count gates reads of the active range.
- `GRAPHON_CULL_PROFILE_DETAIL=1` enables an optional phase-level CPU
  trace `CULL_PARTS`: `args_and_frame`, `shader_setup`,
  `graph_buckets`, `graph_draw_prep`, `forward_shadow_plan`,
  and `shadow_gpu_setup`. This is diagnostic output, not the full
  requested named GPU profiling set.

## Resource ordering and safety

Required execution dependency: dirty Object generation/updates →
hierarchical or canonical visibility → GPU compaction → indirect arguments →
G-Buffer/forward/depth/shadow consumers. Writes and consumers belong to the
same ordered WGPU command-submission path; no synchronous visible-count
readback was introduced. Depth-pyramid history must be invalidated for first
frame, resize or discontinuous camera motion; GPU LOD history and visibility
history have separate validity criteria. The Shader Graph and dynamic-bounds
paths must continue to fail-open where their world bounds are not provably
conservative.

`INDIRECT_FIRST_INSTANCE` and `MULTI_DRAW_INDIRECT_COUNT` must only be
used when supported on the actual device; safe indirect slots with zero
`instanceCount` are the compatible baseline. This patch does not change
feature negotiation.

## Tests and measurements

Host: Windows, existing `D:\Destop\Проект А12\GraphonEngine` checkout,
Rust stable Windows MSVC, Debug, WGPU hardware adapter.
Verification performed via Local Commander (Desktop Commander itself was
not available in this connected toolset).

- `cargo fmt --all -- --check`: passed before the final point-shadow
  optimization; recheck after all edits.
- `cargo build --locked --workspace --jobs 16`: passed (exit 0) before
  the final point-shadow optimization; recheck after all edits.
- `cargo test --locked -p graphon_render --lib --jobs 8`: 994 passed,
  0 failed, 12 ignored, including WGSL parsing, before final optimization.
- `scatter_perf_smoke`, `GRAPHON_SCATTER_PERF_GPU=1`, `gpu_x1`,
  14 tiles / 11,606 GPU candidates: 0 CPU blade instances, 0 overflows.
- `gpu_x16`: 185,696 GPU candidates, 0 CPU blade instances,
  0 overflows, and a captured framebuffer. Both smoke runs completed without
  observed WGPU validation failures.
- `gpu_x1`: 20 measured frames in each of `bookmark1`, `bookmark2`,
  `bookmark3` and `orbit`, with 4 warmup frames per camera: no observed
  validation failures. These are camera transitions and an orbit, not a
  dedicated teleport- or resize-assertion suite.
- Before point-face template reuse, `Graph Bucket` CPU p50 was
  0.0100–0.0113 ms; `Cull Data` CPU p50 was 2.4922–2.9771 ms
  across those four camera tracks.
- After point-face template reuse, a separate 20-frame
  `gpu_x1/bookmark1` trace recorded `Graph Bucket` p50 0.0098 ms,
  `Cull Data` p50 2.3523 ms. This is a separate short run, not a
  controlled, same-load benchmark pair.
- After trimming inactive shadow arg uploads, another 20-frame trace
  recorded `Graph Bucket` p50 0.0110 ms, `Cull Data` p50 2.7837 ms;
  the previous candidate's 2.3523 ms was not replicated under variable
  system load. Upload belt bytes p50 decreased from 398,548 to 336,340.
- The captured `gpu_x1` A/B images differ slightly (sampled RGB MAE
  ~1.25/255) across different warmup durations; differences may include
  animation/frame-timing variation. **With matched 4-frame warmup and
  20 measured frames, the PNG capture before and after the inactive-volume
  upload optimization is SHA-256 identical** (9534f3436ee974892a0be456594c9434e926bb84551250dabe080445cf81c6a3).
  This is narrow static-frame parity, not exhaustive shadow pixel parity.

Measured CSV/PNG artifacts remain under `artifacts/scatter_perf/` and are
not part of this source commit.

## Unmet milestone acceptance criteria

- The procedural Scatter tile database is not yet a unified
  Region → Tile → Cluster → Instance GPU hierarchy with conservative
  tile/cluster occlusion and independent shadow membership.
- General bounded classification → prefix scan → scatter compaction for all
  PBR/SG/section/LOD material groups, with deterministic overflow handling,
  has not replaced the existing atomic/CAS compaction.
- Fully GPU-built Shader Graph and MaterialPass draw metadata, preserving all
  depth/alpha/forward/motion-vector/shadow variants, is incomplete.
- The complete requested metric set
  (`gpu_cull_tiles_ms`, `gpu_cull_instances_ms`, `gpu_hiz_ms`,
  `gpu_lod_ms`, `gpu_compaction_ms`, `gpu_indirect_build_ms`,
  `gpu_visible_instances`, `gpu_indirect_draws`,
  `cpu_cull_data_ms`, `cpu_graph_bucket_ms`,
  `gpu_culling_overflow_count`) has not been installed end to end.
- `Cull Data ≤2.0 ms p50` is not achieved in the measured test.
- Dedicated empty-list, forced-overflow, first-frame image assertion,
  teleport, resize, exhaustive cross-pass A/B and point-shadow image parity
  acceptance tests still need implementation and hardware verification.
- GPU readback of *current visibility* remains relevant to legacy CPU
  Shader Graph occlusion paths; a fully GPU-only **all-material** path has
  not been demonstrated.

Do not label the complete milestone done until these criteria pass on the
existing hardware and both GPU and CPU metrics are recorded.
