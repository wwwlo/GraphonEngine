# Persistent GPU Instance Database

## Canonical GPU storage and identity

All render passes continue to reference the **existing** `FrameResources::instances_buffer`. The 336-byte Object shader ABI, dense draw indices, material and Shader Graph contracts remain unchanged; no second GPU instance storage is created. The existing GPU buffer is retained and grown only when its capacity is insufficient.

`stage::InstanceId {slot, generation}` is a stable logical handle to a physical Object index. The sidecar `InstanceDatabase` keys handles by `(scene_serial, object_id, section, occurrence)`, reconciles dense indices on structural changes, and invalidates a freed handle immediately. Retired slots enter a free-list only after **three render frames**; reuse increments their generation. A different scene serial invalidates all previous handles. The sidecar contains CPU identity metadata, not duplicate GPU records.

## Dirty journal and preparation

`World::extract` emits `InstanceChange` events with flags `CREATED`, `REMOVED`, `TRANSFORM`, `MATERIAL`, `MESH`, `VISIBILITY`, `BOUNDS`. It retains a monotonic revision in `ScatterSnapshotCache` across `std::mem::take`. Large unchanged scatter batches reuse cached immutable snapshots. Each change journal is tied to the exact copy-on-write `InstanceSnapshots` allocation; a clone mutated through `Arc::make_mut` cannot apply stale changes.

The renderer trusts a batch only when its revision follows the previous consumed revision, its IDs match, and it has no unsupported structural changes. A validated frame visits **only** changed Object indices and last frame's moved indices. It keeps untouched normal matrices, CPU records, staging bytes and GPU records resident. The moved-bit follow-up preserves Motion Vectors. A changed mesh/material, asset generation, scene serial, skipped revision, LOD/camera change, reset history or animation/deformable GPU state takes the original conservative path. This preserves editor Undo/Redo, scene load, hot reload, Play/Stop and stream-in/out correctness.

The cache compares the **unjittered** scene view-projection, avoiding spurious TAA jitter invalidations. GPU foliage culling receives the current projection, reuses its bind group, and uploads only changed 8-byte restore entries and its changed 112-byte uniform. Structural changes and buffer growth invalidate its bindings.

The legacy non-scatter `World.instances` extraction comparison remains necessary for older mutation paths that directly modify the public vector without journal notifications. Shader Graph compilation, pass command recording and non-instance Scene Assets uploads are independently managed and are not represented by these metrics.

## Profile counters

| Counter | Definition |
| --- | --- |
| `instance_total_records` | Physical GPU Object record count |
| `instance_dirty_records` | Considered dirty indices |
| `instance_repacked_records` | CPU-serialized Object records |
| `instance_upload_bytes` | Canonical Object buffer upload bytes |
| `instance_upload_ranges` | Canonical Object buffer upload regions |
| `instance_resident_bytes` | Canonical Object capacity bytes |
| `instance_cpu_update_ms` | Wall time of CPU instance preparation |
| `instance_gpu_memory_bytes` | Canonical Object memory footprint |

The foliage culling input upload is tracked separately.

## Reproducible A/B, Debug only

```powershell
$env:GRAPHON_SCATTER_PERF_WARMUP = '25'
$env:GRAPHON_SCATTER_PERF_FRAMES = '60'
$env:GRAPHON_SCATTER_PERF_ONLY_VARIANT = 'full'
$env:GRAPHON_SCATTER_PERF_ONLY_CAMERA = 'bookmark1'
$env:GRAPHON_GPU_TIMING = '1'
$env:GRAPHON_SCATTER_PERF_TAG = 'persistent_ab_on'
cargo run --locked -p graphon_app --bin scatter_perf_smoke

# Same binary, conservative full CPU-record comparison:
$env:GRAPHON_INSTANCE_CHANGE_CACHE = '0'
$env:GRAPHON_SCATTER_PERF_TAG = 'persistent_ab_off'
cargo run --locked -p graphon_app --bin scatter_perf_smoke

# Moving ordinary instance, static scatter majority:
$env:GRAPHON_INSTANCE_CHANGE_CACHE = '1'
$env:GRAPHON_SCATTER_PERF_DYNAMIC = '1'
$env:GRAPHON_SCATTER_PERF_TAG = 'persistent_dynamic'
cargo run --locked -p graphon_app --bin scatter_perf_smoke
```

Measured on `test_terrain` (11,628 Object records, 11,607 grass; 25 warmup + 60 measured frames):

| Metric | Before p50/p95 | After p50/p95 |
| --- | --- | --- |
| Instance Pack | 2.248 / 2.563 ms | **0.025 / 0.026 ms** |
| CPU Encode | 10.936 / 12.245 ms | **8.074 / 8.546 ms** |
| CPU Prepare | 6.830 / 7.678 ms | **4.296 / 4.693 ms** |

In all 60 static measured frames `instance_dirty_records=0`, `instance_repacked_records=0`, `instance_upload_bytes=0` and `instance_upload_ranges=0`. The Object GPU buffer occupies 5,505,024 bytes. `GRAPHON_INSTANCE_CHANGE_CACHE=0` measured 2.132 / 2.503 ms p50/p95 for Instance Pack on the same binary.

CSV/JSON: `artifacts/scatter_perf/scatter_perf_persistent_before.*`, `artifacts/scatter_perf/scatter_perf_persistent_after_3.*`, and `artifacts/scatter_perf/scatter_perf_persistent_ab_off.*`.

## Debug and GPU validation (2026-12-16)

- `cargo fmt --all` and `cargo check --locked -p graphon_render -p graphon_app --jobs 16`: passed.
- `cargo build --locked -p graphon_app --bin scatter_perf_smoke --jobs 16`: passed (Debug).
- `cargo build --locked -p graphon_app --bin graphon_app --jobs 16`: passed (Debug, final build on restored Local Commander connection).
- `cargo test --locked -p graphon_render --lib --jobs 16`: 989 passed, 0 failed, 11 ignored.
- `cargo test --locked -p graphon_app --lib --jobs 16`: 1832 passed, 0 failed, 12 ignored.
- Ignored hardware GPU smoke `foliage::tests::foliage_gpu_hierarchy_device`: passed.
- Same Debug executable, moving one ordinary object per frame: dirty cache `Instance Pack` p50/p95 0.027/0.029 ms versus legacy full CPU path 2.318/2.628 ms; one instead of two repacks, 21,504 versus 36,288 bytes uploaded; GPU frame p50 62.02 vs 62.29 ms.
- The smoke test can perform GPU offscreen framebuffer readback using `GRAPHON_SCATTER_PERF_CAPTURE=1`. After 25 warmup + 10 measured frames, cache on/off 1280x720 BGRA screenshots were byte-for-byte identical for both static and moving-object test scenarios: 0 differing pixels, 0 maximal channel error across 3,686,400 bytes per comparison. The static image contained 165,576 distinct pixel colors (not a solid-color clear). Corresponding `.png` and `.bgra` files are written to `artifacts/scatter_perf/instance_frame_pixel_*.{png,bgra}`.

Known input asset warnings: some terrain meshes have no UV, and two referenced normal maps are absent. They are existing scene content diagnostics, not GPU validation failures. These A/B captures verify the sampled scene and camera; they do not prove every possible alpha/deformable edge case.
