# GPU-resident procedural Scatter: conservative camera-tile visibility (2026-12-16)

## Status and scope

This change adds a **scoped GPU PBR tile-frustum rejection path**, using the
existing canonical GPU Object database and the existing `gpu_cull` /
`gpu_cull_late` indirect renderer. It is **not** completion of the wider
GPU Visibility, LOD, Prefix-Scan Compaction & Indirect Draw milestone.
No secondary renderer or parallel indirect argument ownership was created.

The existing GPU Scene, persistent instance database, procedural generation,
PBR indirect draw slots, late visibility, Shader Graph graph slots, foliage
Region → Parent → Leaf → Instance culler, and independent CSM/point-shadow
visibility continue to be the authoritative paths for their respective data.

## GPU pipeline and resource lifetime

On a dirty scene, `GpuScatter::encode` updates only affected tile candidate
ranges in the canonical Object storage buffer. Generator binding 9 records
the *unmodified* movement flag for every candidate in a resident 4-byte
per-candidate GPU buffer. No CPU array of Grass transforms or visible-index
readback is produced.

For PBR scatter tiles with provable static bounds:

1. `scatter_visibility.wgsl::cs_classify_tiles` performs current-camera
   six-plane frustum classification of a conservative sphere covering the
   entire tile plus its maximum template local bound and scale.
2. `cs_apply_tile_visibility` finds each candidate's tile via bounded binary
   search of sorted, contiguous tile ranges, then either sets the canonical
   Object camera-only flag `params5.x = -1` or restores its original flag.
3. The **existing** `cs_cull_early` classifies candidates; existing PBR
   compaction writes indirect visible indices and instance counts. Existing
   G-Buffer, forward, depth, cutout and shadow passes retain their regular
   draw contracts.

The actual command-buffer ordering on the graphics queue is:

```text
CPU writes / upload belt
    -> dirty GPU object generation (only on changed tiles; ordered submit)
    -> FrameCommands.upload
    -> FrameCommands.before_scene [GPU Scatter tile + candidate classification]
    -> existing gpu_cull / shadow_cull / depth / material stages
    -> render consumers
```

`FrameCommands.before_scene` is part of the central submit, *not* an extra
per-camera `queue.submit`. The native async path places it in D0 ahead of
`graphics_prefix`; compute work waits for that prefix using the pre-existing
fence and queue-resource tracking. The legacy single-CB API explicitly submits
its preparation commands before returning the scene command buffer. The
ordinary frame never maps visibility results back to the CPU.

The tile camera flag is not an input to CSM/point shadow membership. Casters
outside the main camera frustum remain candidates for their independent shadow
frusta. Camera teleport, resize, first frame and invalid Hi-Z do not affect
the new tile-frustum test: it uses the **current** camera transform and never
samples a previous-frame Depth Pyramid. Existing per-object Hi-Z gating remains
unchanged.

## Fail-open conditions

The new tile check **does not reject** unbounded or invalid geometry, moving
prototype templates, wind-deformed tiles, mesh-surface Scatter, Shader Graph
tiles, sectioned/pass-only candidates, invalid scale/extents, or tiles with
unproven variant bounds. If every tile is in one of these categories, the
extra GPU camera visibility command buffer is **not created or dispatched**.
This is important for `test_terrain`, whose GPU Scatter test instances use
Shader Graph variants. The optimization never turns a conservative tile into
an incorrectly rejected shadow caster.

The current candidate pass still dispatches one thread per candidate when
at least one tile is eligible; it is **not** the requested full
Region → Tile → Cluster → Instance hierarchical traversal or a hierarchical
work-queue compaction.

## Hardware verification

Windows MSVC Debug, real Vulkan GPU, same `test_terrain` scene and build.
Completed in this working tree, via Local Commander:

- `cargo test --locked -p graphon_render --lib --jobs 8`:
  **995 passed, 0 failed, 12 ignored**, including WGSL validation and the
  conservative tile-eligibility regression test.
- `cargo test --locked -p graphon_render --lib
  scatter_generation_physical_gpu -- --ignored --nocapture`:
  **1 passed** on a non-CPU adapter. Generated 512, 2,048 and 8,192
  candidates; each run confirmed GPU tile rejection under an abrupt camera
  translation and restoration after returning the camera, with no observed
  wgpu validation error.
- `scatter_perf_smoke`, `gpu_x1/bookmark1`, 4 warmup + 20 measured frames,
  `GRAPHON_SCATTER_TILE_CULL=0` versus `1`:

  | Metric | Off | On |
  |---|---:|---:|
  | GPU candidates | 11,606 | 11,606 |
  | Encode CPU p50 (ms) | 6.323 | 6.127 |
  | Prep CPU p50 (ms) | 2.131 | 2.056 |
  | Cull Data CPU p50 (ms) | 1.693 | 1.667 |
  | Graph Bucket CPU p50 (ms) | 0.0094 | 0.0087 |

  The two captured BGRA outputs have the **same SHA-256**:
  `13C7035C42B08227C16D2AE09C003044AEB48A508F4FD5B4943BDCB56588AC29`.
  These times are short separate runs, not a statistically reliable speedup;
  they show that the earlier extra-submit regression was eliminated.
- `gpu_x16/bookmark1`, 4 warmup + 20 measured frames:
  **185,696 GPU candidates**, successful capture and no observed wgpu
  validation failures. `Cull Data` CPU p50 is **5.157 ms**, above the
  2.0 ms acceptance limit. `Graph Bucket` p50 is 0.0087 ms.
- The opt-in `GRAPHON_CULL_PROFILE_DETAIL=1` heavy-scene trace locates the
  principal CPU cost in `shadow_gpu_setup` (~3.7–4.3 ms per frame) and
  `forward_shadow_plan` (~0.85–1.12 ms), with
  `graph_draw_prep` (~0.5–1.2 ms). This is a diagnostic sample, not a
  causal proof or final optimized implementation.
- Direct `rustfmt.exe --edition 2021` completed for touched Rust files.
  The toolchain's `cargo fmt` subcommand is not installed on this host,
  so `cargo fmt --all -- --check` could not run.

Artifacts, uncommitted source audit and unrelated `test_terrain.ges` changes
were not included in the scope of this patch.

## Outstanding milestone requirements

This release does **not** meet the user's full GPU Visibility milestone:

- The new procedural tile database is not yet unified with the existing
  foliage Region → Parent → Leaf → Instance hierarchy or shadow-cluster queues.
- General deterministic classification → prefix sum / scan → scatter for
  every PBR, sectioned, SG, MaterialPass and LOD bucket is still absent;
  the existing bounded PBR atomic/CAS approach remains in use.
- GPU-only Shader Graph and MaterialPass draw metadata and all requested
  cross-pass alpha/depth/forward/motion-vector parity are not demonstrated.
- Named GPU timing metrics and the complete GPU visible/indirect/overflow
  counter telemetry have not been integrated into the normal profiler.
- The heavy-scene `Cull Data ≤ 2.0 ms p50` budget has **not** been met.
  No forced-overflow, first-frame framebuffer assertion, dedicated resize,
  exhaustive cross-pass, or point-shadow image parity matrix has passed.
- The hardware tests prove frustum tile rejection and restoration only;
  conservative hierarchical Hi-Z tile occlusion and independent procedural
  shadow hierarchy are not implemented here.

Do not mark the entire milestone accepted based on the verified scoped tile
path or on legacy indirect draws alone.
