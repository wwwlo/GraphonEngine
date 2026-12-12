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