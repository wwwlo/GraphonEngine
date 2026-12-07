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
