# Variance-guided Shadow Filtering — stages 1–2

Opt-in in an existing scene's settings.shadows (keep other fields):

```yaml
denoiser:
  enabled: true
  temporal: true
  max_history: 32
```

The existing ShadowSettings -> World -> RenderSnapshot contract carries
these serde-defaulted settings. Disabled is the default, with no resources
or dispatches. The new pass runs inside shadow_taa immediately after
shadow_march, before blur and legacy TAA. CSM/contact lighting is unchanged.

The producer interface accepts raw visibility, opaque depth, receiver mask
and extent. The first producer is the existing directional CSM/PCSS
R8Unorm mask. Two independent ping-pong sets hold RGBA32Float (M1, M2,
estimated variance, sample count) and RG32Uint (device depth bits, mask).
M1 and M2 are accumulated independently in FP32, with a clamped 1..64
history length; after the cap, accumulation uses an exponential window.
Variance is max(M2-M1*M1,0); for fewer than four samples the output uses
the maximum of temporal variance and a tapered same-mask, depth-compatible
3x3 spatial estimate. Spatial estimates are not fed back into moments.
Sky writes (1,1,0,0). Odd dimensions are bounds-checked.
The current moments texture is available via Renderer::readback_source
("shadow_moments"). It has one GPU timestamp: "shadow moments / variance".

History is intentionally same-pixel until stage 3: a changed camera,
scene serial/version, sun direction/size, settings, frame gap, explicit
reset, changed receiver guide, or potentially animated geometry causes
a reset. Shader graph surfaces, morphs, skinning, moving instances and
shadow-casting particles conservatively disable accumulation. Disabled or
skipped stages release the optional resources; resizing reconstructs them.
No additional CPU/GPU waits, dependencies or changes to native async RT.

The full-resolution working set is 48 bytes/pixel (two 16-byte moment and
two 8-byte guide textures): approximately 94.9 MiB at 1920x1080.
This deliberately prioritizes statistical precision at this stage; compact
formats, lower resolution, reprojection, per-light/contact inputs, penumbra
guides and spatial filtering are later stages. No measured GPU speedup or
visual improvement is asserted yet.

Tests: shadow_denoiser unit tests for configuration/defaults and reference
variance; wgsl_shaders_parse validates both shader entrypoints. GPU smoke: set `GRAPHON_VGSF_SMOKE=1`, then run
`cargo run -p graphon_app --bin point_shadow_smoke`. It compares GPU
moments with CPU accumulation of raw visibility, checks sky, odd
resolution reallocation, and disabled resource release.
