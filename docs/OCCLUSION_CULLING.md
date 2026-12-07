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
