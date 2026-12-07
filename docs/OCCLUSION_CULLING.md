# Two-phase GPU occlusion: stages 1–2

The existing single-phase path now reads an independent MAX Hi-Z hierarchy
from opaque depth (not depth_merged). The MIN pyramid remains unchanged for
screen effects. MAX includes sky, folds odd tails into the final mip texel,
and uses a complete covered-cell test. Sphere bounds are projected as an
enclosing AABB; near-plane crossings and off-screen rectangles fail open.
GPU frustum planes use radius times plane-normal length and NDC 0..1 near.
The cull header supplies list capacity from Rust instead of a WGSL literal.

The MAX hierarchy is built in the existing graphics-prefix depth_pyramid
stage only when occlusion is enabled. Resize/scene reset and disabled
occlusion invalidate history. This is still a temporal single-phase
decision: moving occluders, stochastic alpha and stale CPU graph-bucket
readback are not solved until current-frame late recovery and bucket
integration. The new hierarchy can be reused for the early-depth test.
The previous MIN hierarchy is intentionally untouched.

## Stages 3–4: compact ranges and early classification

Standard opaque/transparent/forward slots reserve aligned ranges from actual
frame membership, not MAX_INSTANCES per mesh/LOD. Argument padding stores
range base and capacity. The GPU writes indirect counts and compacted indices.
The phase tail has dense early and candidate lists, current/previous visibility,
late-list storage and GPU-generated dispatch arguments. History is tagged with
object hash and frame epoch. Empty frames reset all phase counts. Final draw
lists are still the early lists: candidates are excluded as in the legacy
single-phase mode until late recovery is integrated. Shader Graph and section
CPU draws still consume legacy readback; classification is available for their
future conversion. LOD and bucket capacity assignment remain CPU-side.

Camera cuts reuse the directional SH thresholds (5 m or 60 degrees) and
clip-plane changes invalidate temporal testing. Skinned instances bypass the
previous-depth test. The smoke test reads actual GPU phase lists to check
partitioning, uniqueness and indirect dispatch size.

## Stages 5 and 9 (incremental)

Opt-in Early Depth + Current Hi-Z extends the existing depth prepass to
standard forward opaque and default sectioned draws. Compatible generated
Deferred Surface graphs use their own vertex and alpha evaluation in a
separate depth-only pipeline. Raw/free, forward SG, non-depth-writing and
late-resource-dependent graphs are deliberately excluded; stochastic SG and
fade coverage do not write early depth. Graph draws still use CPU buckets.
The MAX hierarchy is rebuilt in place after history is consumed, then again
from final depth for next frame. The late consumer is not enabled yet.

World GPU Occlusion Culling settings preserve existing scene defaults;
new settings are serde-defaulted. GPU cell budget coarsens the conservative
MAX test; minimum instance threshold skips history on small scenes. Empty
standard draw buckets skip prepass calls. GPU profiler labels identify current
and history MAX mips. Optional async console stats report early, candidates,
frustum and overflow. No native async queue or GPU-time adaptive switching
is enabled before late integration and measured A/B validation.

## Stages 6–8: opt-in two-phase resolve

Two-Phase uses separate GPU-generated dispatch arguments (copied to an
INDIRECT-only buffer), current MAX Hi-Z retest, recovered-only draw lists
and late depth before fade/shadows/GBuffer. Final standard lists append
recovered indices once. Camera graph buckets compact on GPU into independent
early/final and late lists; original lists remain for planar/probe cameras.
Graph classification fails open for unknown vertex bounds, raw/free graphs,
skinning and independent material pass chains. CPU material membership and LOD
remain; legacy mode retains its old readback. Two-Phase does not use it.
GPU diagnostics distinguish candidates, recovered and final occluded.
The smoke includes a moving occluder and static receiver in both draw paths.

## Integration status and validation (2026-12-07)

Enable World → GPU Occlusion Culling → Enabled + Two-Phase. Old scene defaults
are intentionally unchanged. Two-Phase implies the current-depth prepass.
Compatible generated Forward and Free Surface variants now have depth-only
pipelines derived from the corresponding vertex/alpha shader. Naga entry-point
resource reflection rejects dependencies unavailable before shading. Raw WGSL,
unsupported graphs, fade/stochastic coverage and non-depth-writing materials
are not treated as guaranteed early occluders.

The two-phase GPU smoke on RTX 4070 Ti (Vulkan) passed for sectioned and
standard draws: moving a wall produced one candidate and one recovered object
in the same frame; images in the isolated visibility test matched exactly
(maximum channel delta 0). The test checks list partition, uniqueness and
dispatch size. Legacy gating, hysteresis and CPU bucket regression tests
also passed. In an earlier test with procedural checker and screen effects,
41 pixels differed above 2/255; parity for arbitrary production materials
and temporal effects is not established by the isolated test. Render library
tests: 885 passed, 4 ignored, 0 failed.

### Timestamp A/B benchmark

PowerShell:
```powershell
$env:GRAPHON_OCCLUSION_PERF = '1'
cargo run -p graphon_app --bin occlusion_smoke
```

1280x720, optimized dev build, NVIDIA GeForce RTX 4070 Ti, Vulkan, driver
581.80. 8 warmup + 16 measured frames per configuration. Synthetic standard
draws with 1024 or 4096 additional cubes; wall in view or translated away.
SSR, fog and procedural checker disabled. Values are the median sum of GPU
stage timestamp durations in ms, not editor FPS or complete device latency.

| Added cubes | Wall | Off | Legacy | Two-phase | Two-phase p95 |
|---:|---|---:|---:|---:|---:|
| 1024 | in view | 0.888 | 0.790 | 0.850 | 0.856 |
| 1024 | moved away | 0.883 | 0.944 | 0.985 | 0.988 |
| 4096 | in view | 2.081 | 0.759 | 0.818 | 0.828 |
| 4096 | moved away | 2.061 | 2.107 | 2.178 | 2.194 |

Two-phase improves the heavily occluded synthetic case versus disabled, but
costs more than the legacy path and can regress lightly occluded scenes.
Keep the opt-in and minimum-instance threshold. No claim of universal speedup.

### Remaining limitations

- Material membership/bucket construction is still CPU-side and maximum
  instance/camera-bucket capacities remain fixed. Main-camera Two-Phase LOD
  selection itself is GPU-side for supported standard, graph and MaterialPass
  geometry.
- Arbitrary raw WGSL, unsupported Free/custom vertex deformation and
  independent geometry without a shared deformation/bounds contract remain
  conservative fail-open cases. Supported skin/morph/generated VertexOutput
  and tessellation use current GPU bounds from the shared RT refit arena.
- No physical async compute queue or automatic GPU-time mode selector. The
  early and late cull passes sit on depth-dependent critical paths, so moving
  them to a dedicated queue is not treated as a completion requirement without
  a measured overlap win.
- No dedicated color-coded occlusion debug overlay; console counters and GPU
  stage timings are available.
- No complete production-scene, multi-adapter, resize, camera-cut, animated
  material, reflection and worst-case stress benchmark matrix.

## Follow-up: live camera bucket dispatch and history regression (2026-12-07)

Camera graph compaction uses the actual number of opaque, forward and
glass graph slots, not the fixed MAX_GRAPH_DRAWS capacity. No graph
compaction pass or camera indirect-record upload is issued when there are
no live camera graph slots. Phase header word 12 holds the exact live slot
count, so the existing shader guard rejects the padded lanes of the last
workgroup, including when the slot count shrinks. Original planar and shadow
lists remain independent. Maximum capacities and CPU material-bucket
assignment are unchanged; supported main-camera Two-Phase LOD choice is now
performed by the GPU.

The extended Vulkan smoke asserts the actual camera graph slot count on the
standard and sectioned paths, partition/uniqueness, same-frame recovery,
explicit history reset and large camera cuts. On RTX 4070 Ti / driver 581.80
both paths passed; the isolated recovery image matched the reference
(maximum channel delta 0). Formatting passed; render library tests:
885 passed, 4 ignored, 0 failed. Tested code revision:
`f53400b0fb07e021b26a6ce9f64b9cb09679da4c`.

Repeat of the standard-draw timestamp benchmark under the same smoke
configuration (1280x720, 8 warmup + 16 measured frames, ms):

| Added cubes | Wall | Off p50 | Legacy p50 | Two-phase p50 | Two-phase p95 |
|---:|---|---:|---:|---:|---:|
| 1024 | in view | 0.887 | 0.784 | 0.838 | 0.841 |
| 1024 | moved away | 0.885 | 0.915 | 0.982 | 0.987 |
| 4096 | in view | 2.054 | 0.762 | 0.809 | 0.816 |
| 4096 | moved away | 2.047 | 2.099 | 2.204 | 2.590 |

These measurements compare modes in the new revision, not a controlled
old/new A/B of graph compaction. Open scenes still regress against Off;
a universal speedup, adaptive mode selection and physical async compute
are not established. The production/resize/multi-adapter matrix remains
incomplete.

## Stages 11–13: dynamic bounds, universal depth and MaterialPass

### Stage 11 — dynamic bounds

Two-Phase now consumes the same current deformed geometry as the triangle RT
subsystem. After skinning, morphing, generated Surface/Glass VertexOutput,
tessellation transfer and BLAS refit/build, `triangle_refit.wgsl` reads each
dynamic BLAS root AABB and writes a conservative world-space sphere directly
to the raster `Object.bounds` record. The affine transform uses absolute
matrix columns, so non-uniform scale and shear remain conservative. Invalid
GPU bounds write a huge finite sphere and therefore fail open.

When ray tracing is otherwise disabled, occlusion uses a **bounds-only** arena:
only dynamic BLAS allocations are prepared; TLAS, ray-material tails and wide
BVH construction are omitted. The cache key contains dynamic geometry/pose/
VertexOutput state rather than unrelated static scene state. On a warm cache
the CPU instance upload may overwrite `Object.bounds`, so a small GPU pass
re-emits only current world bounds from persistent BLAS roots without skin,
refit or rebuild. Model-only motion therefore updates bounds incrementally.

Skinned meshes, morph targets, generated supported VertexOutput and
tessellation can enter Two-Phase only when the matching current BLAS exists.
Normal procedural/runtime `MeshAsset` geometry participates through its asset
`generation`; changing topology/generation invalidates the BLAS. Raw WGSL,
unsupported Free VertexOutput, independent geometry with unknown deformation
and invalid data remain conservative fail-open cases. The older CPU pose bound
is retained as a fallback and for CPU frustum work, but it is no longer the
authoritative Two-Phase bound when a confirmed GPU deformation bound exists.

### Stage 12 — universal conservative depth

Two-Phase uses a dedicated conservative depth path before the final material
passes. Built-in meshes share the real raster vertex entries and coverage
inputs. Generated Deferred Surface and Forward variants derive a depth-only
fragment from the material while retaining the original vertex graph; Free
Surface variants keep their full generated source and are accepted only when
entry-point reflection proves all required pre-shading resources are present.

Ordinary alpha cutout uses its real cutoff. Alpha Hashed no longer has to be
excluded globally: only the phase-invariant fully opaque coverage core may
write the occlusion MAX hierarchy, while stochastic partial coverage is
discarded. Mesh/depth fade remains excluded because its silhouette depends on
scene depth. This keeps the hierarchy conservative without hash-phase flicker.

Raw Deferred WGSL may explicitly implement:
```wgsl
fn graphon_occlusion_coverage(in: VsOutGBuffer, ff: bool) -> bool {
    // Must reproduce a stable conservative subset of fs_gbuffer coverage.
    return true; // valid only for a genuinely opaque surface
}
```
The wrapper keeps the original vertex entries, uses fixed-function depth and
rejects custom `frag_depth` or unavailable dependencies. The author remains
responsible for the raw coverage contract; missing/incompatible contracts and
raw vertex programs remain non-occluders/fail-open.

The Two-Phase history MAX hierarchy is generated from conservative early/late
depth, not from arbitrary final GBuffer/material depth. Legacy mode keeps its
previous history behavior.

### Stage 13 — MaterialPass visibility

Geometry `MaterialPass` draws now share the camera Two-Phase GPU compactor
with Surface/Forward/Glass draws. Their source object lists are compacted into
independent early/final camera lists, final `instanceCount` is GPU-generated,
and the final list includes same-frame recovered candidates. The original
MaterialPass source lists remain intact for other consumers.

`PreLighting`/`PostLighting` order, dependency ordering, custom targets and
pass parameter pages are unchanged. `execution: fullscreen` remains
visibility-independent and never consumes a camera visibility slot. Geometry
passes with unproven custom vertex deformation keep the owning object
fail-open rather than using an unsafe base-mesh bound.

The camera compaction arena now reserves the combined
`MAX_GRAPH_DRAWS + MAX_MATERIAL_PASS_DRAWS` capacity and has a unit regression
checking that early/late indirect and list regions do not overlap.

### Stage 14 — GPU LOD selection and cull-history ABI

Supported main-camera Two-Phase draws select LOD in `cull.wgsl` from the
current conservative world bound and camera projection. The selected level is
persistent beside the occlusion history and uses the same 1.15 return
hysteresis as the CPU fallback. Forced LOD and skin/morph geometry keep their
existing conservative CPU-selected level. Planar/probe capture paths remain
independent from the main-camera GPU choice.

The persistent history ABI is five `u32` words per instance: object hash,
occlusion hysteresis, final visibility state, frame epoch and selected GPU
LOD. Rust allocates this through `OCCLUSION_HISTORY_WORDS` /
`OCCLUSION_HISTORY_SIZE`; a regression test checks the WGSL five-word stride.

Tessellated meshes keep the established draw-slot contract: slot 0 replaces
the first baked slot with tessellated geometry, following slots address baked
levels shifted by one, and the total number of drawable slots remains
`asset.lod_count()` (clamped by `CULL_LOD_MAX`). Indirect argument generation
now writes zero counts outside that drawable range so shader-side LOD discovery
cannot select a slot that no render pass submits. Camera graph and MaterialPass
bucket expansion use the same drawable slot count.

### Validation status

The existing GPU smoke still covers standard and sectioned paths, list
partition/uniqueness, same-frame recovery, reset and camera cuts. Its Alpha
Hashed case now expects a fully opaque hashed wall to remain a stable
conservative occluder. CPU/WGSL/Debug CI is run on every `master` push.

A new physical GPU run is still required for the new dynamic-BLAS bounds,
hashed silhouette and MaterialPass paths before claiming production validation.
Unsupported deformation remains fail-open until such a path has an explicit
shared-deformation/bounds contract.
