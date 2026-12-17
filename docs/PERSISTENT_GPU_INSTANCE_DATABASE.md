# Persistent GPU Instance Database

## Canonical GPU storage and identity

All render passes continue to reference the **existing** `FrameResources::instances_buffer`. The 336-byte Object shader ABI, dense draw indices, material and Shader Graph contracts remain unchanged; no second GPU instance storage is created. The existing GPU buffer is retained and grown only when its capacity is insufficient.

`stage::InstanceId {slot, generation}` is a stable logical handle to a physical Object index. The sidecar `InstanceDatabase` keys handles by `(scene_serial, object_id, section, occurrence)`, reconciles dense indices on structural changes, and invalidates a freed handle immediately. Retired slots enter a free-list only after **three render frames**; reuse increments their generation. A different scene serial invalidates all previous handles. The sidecar contains CPU identity metadata, not duplicate GPU records.

## Dirty journal and preparation

`World::extract` emits `InstanceChange` events with flags `CREATED`, `REMOVED`, `TRANSFORM`, `MATERIAL`, `MESH`, `VISIBILITY`, `BOUNDS`. It retains a monotonic revision in `ScatterSnapshotCache` across `std::mem::take`. Large unchanged scatter batches reuse cached immutable snapshots. Each change journal is tied to the exact copy-on-write `InstanceSnapshots` allocation; a clone mutated through `Arc::make_mut` cannot apply stale changes.

The renderer trusts a batch only when its revision follows the previous consumed revision, its IDs match, and it has no unsupported structural changes. A validated frame visits **only** changed Object indices and last frame's moved indices. It keeps untouched normal matrices, CPU records, staging bytes and GPU records resident. The moved-bit follow-up preserves Motion Vectors. A changed mesh/material, asset generation, scene serial, skipped revision, reset history or animation/deformable GPU state takes the original conservative path. A camera change alone does not invalidate immutable Object records: only genuine CPU LOD transitions and camera-dependent tessellation flags are re-uploaded. This preserves editor Undo/Redo, scene load, hot reload, Play/Stop and stream-in/out correctness.

The unjittered camera view-projection is tracked **only to discover view-dependent LOD and tessellation transitions**, not to invalidate the whole Object database. GPU foliage culling receives the current projection, reuses its bind group, and uploads only changed 8-byte restore entries and its changed 112-byte uniform. Structural changes and buffer growth invalidate its bindings.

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

## Camera movement A/B, Debug only (2026-12-17)

Moving the camera must **not** make static model, normal, previous-model or world-space bounding-sphere data dirty. Camera uniforms and GPU culling are updated every frame; CPU LOD changes affect only the slots crossing an LOD threshold, while GPU-supported geometry uses the existing GPU visibility/compaction path. For unsupported deformable and CPU-only paths the conservative fallback remains necessary. The previous static-camera benchmark alone was not a valid camera-motion regression test.

```powershell
$env:GRAPHON_SCATTER_PERF_WARMUP = '12'
$env:GRAPHON_SCATTER_PERF_FRAMES = '36'
$env:GRAPHON_SCATTER_PERF_ONLY_VARIANT = 'full'
$env:GRAPHON_SCATTER_PERF_ONLY_CAMERA = 'orbit'
$env:GRAPHON_SCATTER_PERF_CAPTURE = '1'
$env:GRAPHON_GPU_TIMING = '1'
$env:GRAPHON_SCATTER_PERF_TAG = 'camera_gpu_db_resident_20261217'
cargo run --locked -p graphon_app --bin scatter_perf_smoke

# Diagnostic reference only: force a full Object upload, not for editor use.
$env:GRAPHON_INSTANCE_DIRTY_UPLOAD = '0'
$env:GRAPHON_SCATTER_PERF_TAG = 'camera_gpu_db_reference_20261217'
cargo run --locked -p graphon_app --bin scatter_perf_smoke
```

Hardware GPU, `test_terrain`: **11,628** Object records (**11,607** grass); 12 warmup + 36 measured frames per run, same Debug executable and `orbit` camera.

| CPU metric, p50 | Resident camera path | Conservative reference |
| --- | ---: | ---: |
| `instance_pack_ms` | **0.085 ms** | 2.307 ms |
| `scene_dynamic_ms` | **0.586 ms** | 6.006 ms |
| `prep_ms` | **4.901 ms** | 10.200 ms |
| `encode_ms` | **9.994 ms** | 14.911 ms |

`instance_repacked_records` p50=26 of 11,628: these were actual camera-dependent CPU LOD transitions, **not** full-frame repacks. The GPU culling hierarchy dispatched four kernels per frame; `foliage_gpu_cull_input_bytes` p50=112. The captured 1280×720 BGRA final frames were byte-identical across the two paths: **0 differing channels over 3,686,400 bytes**. This verifies the sampled scene, not all possible Shader Graph and deformable variants.

CSV/JSON and BGRA captures: `artifacts/scatter_perf/scatter_perf_camera_gpu_db_{resident,reference}_20261217.*` and `artifacts/scatter_perf/instance_frame_camera_gpu_db_{resident,reference}_20261217_full_orbit.bgra`.

This change eliminates per-camera **Object repacking**, not all CPU render preparation: `cull_data` and legacy CPU Shader Graph buckets still have independent costs. Camera uniforms and command encoding necessarily use some CPU time.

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
