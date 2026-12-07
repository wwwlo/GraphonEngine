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
