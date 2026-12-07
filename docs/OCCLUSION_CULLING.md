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

- CPU material/LOD assignment and fixed maximum instance/bucket capacities.
- Independent MaterialPass chains, arbitrary raw WGSL, unknown vertex
  deformation bounds and skinned meshes remain conservative fail-open cases.
  The generated SG depth path was compiled with the library; this benchmark
  is not a dedicated Forward/Free SG visual compatibility test.
- No physical async compute queue or automatic GPU-time mode selector.
- No dedicated color-coded occlusion debug overlay; console counters and
  GPU stage timings are available.
- No complete production-scene, multi-adapter, resize, camera-cut, animated
  material, reflection and worst-case stress benchmark matrix.

## Follow-up: live camera bucket dispatch and history regression (2026-12-07)

Camera graph compaction uses the actual number of opaque, forward and
glass graph slots, not the fixed MAX_GRAPH_DRAWS capacity. No graph
compaction pass or camera indirect-record upload is issued when there are
no live camera graph slots. Phase header word 12 holds the exact live slot
count, so the existing shader guard rejects the padded lanes of the last
workgroup, including when the slot count shrinks. Original planar and shadow
lists remain independent. Maximum capacities and CPU bucket/LOD assignment
are unchanged.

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

## Stages 11–12: dynamic bounds and conservative depth (partial)

Stage 11 now uses a shared conservative affine scale bound (including
shear), skin-palette AABB evaluation reused from the RT subsystem and a
world sphere enclosing the current pose, with morph and tessellation
expansion. The current sphere is uploaded to the same instance record
used by GPU culling and CPU frustum tests. Invalid pose/morph bounds,
unknown vertex displacement and independent pass-chain geometry fail
open. Moving instances with confirmed bounds may enter Two-Phase
classification because the late test uses current-frame depth; Legacy
retains the motion bypass. CPU legacy graph readback is not used for
skinned/morphed objects.

This is **CPU bounds computation with GPU visibility testing**, not yet
a GPU reduction of the shared deformed-vertex arena. Remaining stage 11
work: GPU Dynamic AABB/Sphere, incremental bounds updates, confirmed
Vertex Displacement/RT vertex reuse, and animated GPU parity tests.

Stage 12 adds a separate conservative built-in depth fragment for
Two-Phase. It shares the main mesh vertex entries and alpha helpers,
but excludes Alpha Hashed cutout and fade surfaces. The history MAX
hierarchy for Two-Phase now comes from early/late depth before GBuffer,
not final material depth. Legacy retains its prior history behavior.
Generated Surface/Forward depth variants prune non-coverage fragment
outputs while retaining the vertex graph. Free Surface variants retain
their existing full-source reflection checks. Naga validates resource
dependencies of both vertex entries and the depth fragment.

Raw Deferred WGSL may explicitly implement:
```wgsl
fn graphon_occlusion_coverage(in: VsOutGBuffer, ff: bool) -> bool {
    // Must reproduce fs_gbuffer coverage for stable materials.
    return true; // valid only for a genuinely opaque surface
}
```
The generated wrapper rejects hashed cutout and fade materials, uses
the original vertex entries and fixed-function depth, and rejects custom
frag_depth and unsupported resource dependencies. The author is
responsible for matching the real material silhouette; this contract is
not an automatic proof of equivalence. Missing/incompatible contracts
remain non-occluders. Raw vertex bounds remain fail-open.

New CPU tests cover shear and translated skinned bounds with expansion;
the GPU smoke adds a moving receiver and an opaque-to-hashed occluder
transition, checking same-frame recovery and clean history in both
standard and sectioned paths. Final compilation, new tests and GPU
silhouette parity are not confirmed at the time of this update (Desktop
Commander stopped responding). Stages 11–12 are not considered complete.
