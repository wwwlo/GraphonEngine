# Variance-guided Shadow Filtering — stages 1–8

Opt-in in an existing scene's settings.shadows (keep other fields):

```yaml
denoiser:
  enabled: true
  temporal: true
  max_history: 32
  spatial: true
  atrous_iterations: 3
  variance_sensitivity: 2.0
  normal_sharpness: 32.0
  penumbra_aware: true
  local_source_radius: 0.05
  local_shadows: true
  contact_shadows: true
  adaptive_tiles: true
  adaptive_rays: true
  async_compute: true
  local_resolution_divisor: 2
```

The existing ShadowSettings -> World -> RenderSnapshot contract carries
these serde-defaulted settings. Disabled is the default, with no resources
or dispatches. VGSF runs inside shadow_taa immediately after shadow_march,
replacing legacy blur/TAA when enabled. The R8 csm_hist consumer ABI and
independent contact combine are unchanged. Raw shadow_vis stays raw.

Two independent ping-pong sets hold RGBA32Float (M1, M2, variance,
effective sample count) and RGBA32Uint (device depth bits, octahedral
world normal, receiver mask, packed UNORM16 temporal visibility/confidence).
M1 and M2 are accumulated independently in FP32, with a clamped 1..64
history length; after the cap, accumulation uses an exponential window.
Variance is max(M2-M1*M1,0); for fewer than four samples the output uses
the maximum of temporal variance and a tapered geometry-compatible
3x3 spatial estimate. Neither clipped nor spatial visibility is fed
back into raw moments. Sky is neutral. Odd dimensions are bounds-checked.

Stage 3: NDC motion vectors map receivers into the previous frame.
A nearest valid 2x2 history tap is selected by spatial weight and
geometry confidence; depth is predicted with previous view-projection,
normal and exact mask must agree. Disocclusion, frame gaps, camera cuts,
projection/near/far changes, scene serial/version, sun direction/size,
backend or settings changes reset history. Moving casters, skin/morph,
SG surfaces and shadow-casting particles use a conservative global
reactive mode (short history, higher current-frame weight, contradictory
uniform neighborhoods reset). Depth-changing object motion can
conservatively reject history because velocity carries XY only.
The temporal displayed visibility uses local mean/variance and min/max
clipping, without modifying statistical moments.

Stage 4: optional 0..5 full-resolution 5x5 B-spline à-trous passes use
strides 1/2/4/8/16. Exact mask, world normal, symmetric tangent-plane
distance and variance-scaled visibility weights reject incompatible
samples. Variance propagates as sum(w*w*variance)/sum(w)^2 (independence
approximation); it is not accumulated into next-frame history. Two
RGBA16Float scratch textures store filtered visibility and variance;
they are omitted with spatial off/zero iterations. The final fullscreen
resolve writes existing csm_hist, and ContactShadows::combine runs as before.
Per-pass GPU timestamps report temporal/variance, each atrous, and resolve.

Readback: shadow_moments, shadow_guide (packed confidence in W high 16 bits),
shadow_filtered (when spatial active). All are lazy and released on disable,
resize, or skipped shadow stage; normal-format changes rebuild bindings.
Full-resolution working set: 64 bytes/pixel temporal + 16 spatial, about
158.2 MiB at 1920x1080 with spatial enabled. No CPU readback or new waits
in the normal render path. CSM stays on graphics queue in native async RT.

Remaining stages: editor controls, full performance and quality validation.
See stage 7/8 below for current limits. No performance
gain is claimed until measured on target hardware.

GPU smoke: set `GRAPHON_VGSF_SMOKE=1` and run
`cargo run -p graphon_app --bin point_shadow_smoke`.
Checks FP32 moments against raw samples, confidence, actual R8 CSM
resolve, camera movement/disocclusion, odd resize and lazy release.

### Stage 3–4 validation

2026-12-07, RTX 4070 Ti / Vulkan, NVIDIA 581.80, 1280x720 smoke:
- Debug build of point_shadow_smoke and GPU smoke passed (exit 0).
- 608,801 pixels reached four samples; 20,937 of those were shadowed.
  312,799 sky pixels stayed neutral. FP32 moments and variance were
  checked against CPU accumulation of raw R8 visibility.
- Small camera translation: 616,074 retained history; 2,581 receiver
  pixels rejected history. Filtered FP16 values and actual R8 CSM output
  matched to one quantization unit. Confidence, odd resize, spatial-off
  and disabled resource-release checks passed.
- Render graph: 12 passed. VGSF unit tests: 2 passed. WGSL parse/validation
  passed for temporal, atrous and resolve. Final rustfmt check passed.

These are functional checks, not a measured performance/quality comparison.

## Stage 5: directional penumbra guidance

With VGSF enabled, the CSM march produces R8 visibility and RG16Float
`shadow_penumbra` in one MRT draw. The latter stores receiver-to-blocker
separation in metres (-1 = unknown/miss), and projected radius in working
pixels (0..32). PCSS already computes the blocker estimate: convert the
orthographic NDC gap using the length of the VP Z row, multiply by tan(sun
angular radius), and project with perspective/orthographic camera height.
Cascade transitions blend radius and valid gaps; no blockers never imply a
wide radius. The scalar CSM API remains available for legacy/mirror paths.
`penumbra_aware: true` (default) limits each à-trous tap to the minimum
of the two physical supports, with a blocker-distance weight. Hard/missing
support preserves the temporal signal. Set false for the stage 4 filter.
Extra directional allocation: 4 bytes/pixel (7.91 MiB at 1080p).

## Stage 6: point and spot atlas channels

With `local_shadows: true`, each of the existing six selected cube-atlas
lights owns an independent half-resolution VGSF channel. A local PCSS
producer searches linear radial depth across cube faces and uses
`local_source_radius` (metres, default 0.05, 0..10) as emitter radius, not
attenuation range. Radius R*(receiver distance - blocker distance)/blocker
distance projects to working pixels; radius zero uses the old hard PCF.
The channel uses the same FP32 temporal moments, motion-vector reprojection,
penumbra-aware à-trous and R8 resolve as CSM. Histories reset on stable light
ID/slot remaps and changes of position, range, cone or settings. Atlas selection
still follows the renderer's existing six-light limit.
The half-resolution packed mask stores six visibility bytes, valid bits,
representative depth and oct normal. Deferred, opaque forward and SSS use
geometry-validated lookup and fall back to atlas PCF when no matching receiver
exists. Contact masks are still combined independently with min(). Captures
bind a neutral dummy, retaining direct atlas sampling. Shader Graph's legacy
point-shadow node and volumetrics still use direct atlas PCF; editor/node
integration belongs to stage 9. The packed output is a fixed half-resolution
RGBA32Uint allocation (7.91 MiB at 1080p); independent channel resources are
lazy. `shadow_local_0_moments`, `shadow_local_0_penumbra` and
`local shadow mask` are available for readback. Local penumbra is an
approximate PCSS estimate, not a path-traced finite-emitter integral.

## Stage 6: screen/RT contacts

With contact shadows and VGSF enabled, screen rays and RT fallback use the
same deterministic finite emitter sample per receiver/light/frame. Raw R32U
sun and RGBA32U local entries carry FP16 receiver-to-hit distance in the high
word; the low word retains the existing visibility/ID/miss encoding. The RT
fallback uses closest-hit queries in VGSF mode (legacy mode remains any-hit).
After merging screen and RT results, a lazy texture-array pipeline accumulates
FP32 moments and reprojects by depth, normal, mask and light ID, not rank. CPU
history resets on light reorder, transform changes, scene/backend/settings
changes; frame stamps reject stale samples. A-trous runs at contact trace
resolution (1/1, 1/2 or 1/4) using the physical penumbra, variance and matching
light IDs. Missing blocker distances do not invent spatial support. The final
pack feeds existing bilateral reconstruction, with legacy temporal blending
bypassed to avoid double accumulation. Screen-only and software/hardware RT
share this filter; existing lighting consumer ABI stays unchanged. Native
async RT can now run the contact filter in C0 (stage 8). At half resolution and five
layers, history + spatial scratch may require roughly 198 MiB at 1080p,
excluding packed outputs. Area-light transport is not implemented. No
performance claim until measured.

## Stage 7: adaptive GPU tile classification

8x8 workgroups classify temporal moments into iteration budgets 0..5.
All-lit/all-shadow stable tiles (near endpoints, low variance) are zero;
mixed or fractional tiles get at least one, short history/high variance
increase the budget. CSM and point/spot use a fused adaptive dispatch:
one lane per workgroup reads the halo-expanded budget, then all lanes
either filter or copy their pixels. Each output is written once. Contact
retains a per-iteration compact list expanding the budget by the current
kernel halo, conservatively across contact ranks. Indirect
dispatch uses a two-dimensional grid of up to 256 groups in X to avoid
the 65535 group limit at 4K. Inactive texels are copied from the preceding
signal before sparse filtering so downstream taps never read stale data.
The list and indirect args are reused across iterations, with GPU
counter clear and no CPU readback. `adaptive_tiles: false` keeps the dense
path for A/B comparison. `shadow_tiles` and `shadow_local_0_tiles` expose
pre-halo budgets. Hybrid contact tracing also reads the previous budget: noisy tiles with
budget >= 3 request two extra independent RT samples (three samples total)
for finite emitters. A raw-only flag enqueues both primary screen hits and
misses, retaining the primary hybrid sample and averaging two additional RT
queries. The hit guide averages only valid hit distances. Stable tiles keep
one sample, never skip the current trace. The flag is stripped before
filtering; existing queue capacity remains one entry per pixel/light. Set
`adaptive_rays: false` for one sample everywhere. Screen-only contact and
atlas PCSS tap counts are unchanged.

## Stage 8: memory and physical async compute

VGSF contact mode resolves directly into the persistent consumer masks.
Legacy history textures are 1x1 placeholders, since the VGSF pass owns
temporal accumulation. Removing two full-resolution R8 + RGBA16U +
RGBA32U sets saves 50 bytes per internal pixel, approximately 98.9 MiB
at 1920x1080, and removes two full-resolution texture copies per frame.
Tile list/args are reused rather than allocated per iteration. FP32
statistical moments are preserved; contact trace retains 1/2/4 divisors
and local atlas channels use half (default) or quarter resolution.
Local atlas producers also share one raw R8 texture and one spatial
ping-pong pair across their sequential light passes; per-light moments,
geometry guides, penumbra and resolved R8 remain independent. Six half-
resolution lights save another 42.0 MiB at 1080p (five redundant 17-byte
scratch sets removed). `shadow_local_0_resolved` replaces per-light
filtered scratch readback; shared scratch cannot represent every light.

With native Vulkan async compute and `GRAPHON_CONTACT_ASYNC=1`, hybrid
contact filtering runs after the RT queue in C0, overlapping D1 CSM and
independent graphics work. `async_compute: false` selects graphics
filtering. Shared mask/velocity, texture arrays, parameters, compact
buffers and outputs use concurrent sharing. Initialization is encoded
on graphics before the first native submission; D0 transitions the
shared receiver inputs to RESOURCE. D2 resolves after C0 completes.
Existing GPU semaphore dependencies preserve history across frames.
No CPU wait is inserted in the frame path. Screen-only, CSM and
point/spot filtering stay on graphics. Physical C0 passes are named in
the frame report. Stage 10 adds supported native compute timestamps;
actual queue overlap remains unmeasured.

GPU smoke: `GRAPHON_VGSF_SMOKE=1` (optionally `GRAPHON_VGSF_DENSE=1`).
For physical queue parity, use `GRAPHON_CONTACT_ASYNC_SMOKE=1`,
`GRAPHON_VGSF_ASYNC_SMOKE=1`, `GRAPHON_CONTACT_HYBRID=1`, and optionally
`GRAPHON_CONTACT_HARDWARE=1`. Run point_shadow_smoke on Vulkan.

### Stage 7–8 initial validation

RTX 4070 Ti / Vulkan, 1280x720, commit `57ee992`: 14,052 of 14,400 CSM tiles
were classified as stable before halo expansion. Native C0 contact VGSF
was verified in the frame report; software and hardware triangle paths
produced byte-identical contact masks on graphics and compute queues for
trace divisors 1/2/4/2. Hardware TLAS was populated. Eight wall-time frame
samples (including GPU completion) gave median graphics/async times of
39.59/42.63 ms (software) and 25.35/28.23 ms (hardware). These are not
per-pass timestamps or proof of overlap; async was slower on this fixture.
Measurements precede the local scratch sharing and extra-ray feedback changes.
Quarter-resolution local testing: `GRAPHON_VGSF_QUARTER=1`.

## Stage 9: editor and shader graphs

World → Shadows exposes the opt-in VGSF settings, Low/Medium/High/Ultra
presets (1/2/3/5 iterations, 8/16/32/64 history, local divisor 4/2/2/2),
individual temporal/spatial/geometry/penumbra/adaptive/async controls, and
local/contact options. The normal scene settings round-trip applies.
Debug modes 69–77 are append-only and show directional raw visibility,
variance (sqrt(4v)), history/max_history, confidence, reset pixels,
penumbra/32, active tiles, executed iteration count/5, and hit distance
mapped as d/(1+d). The reset view includes explicit resets and initial
history, not only disocclusion. Existing ShadowVis is the combined final mask.

Five new Shader Graph nodes take world position: Raw Shadow Attenuation,
Shadow Variance, Shadow Penumbra (pixels), Shadow Hit Distance (world units,
-1 for no hit), Shadow History Confidence. They read the current directional
CSM history in the late deferred and main-camera opaque Forward passes,
depth-validated at the receiver. Early/caster variants use neutral defaults.
Existing Shadow Attenuation keeps its atlas path when history is unavailable,
and reads the combined mask in compatible late and opaque Forward graphs
with VGSF enabled. No additional full-size copies.

## Stage 10: validation and profiling

Run on Windows from the repository root:

```powershell
.\scripts\validate_vgsf.ps1 -Hardware
```

Without -Hardware the script runs screen, quarter/dense, software hybrid,
physical async software, and quality tests. Hardware mode additionally
requires ray queries and a dedicated Vulkan compute family. It saves logs
in artifacts/vgsf-validation and fails on a nonzero exit or missing marker.
CI has CPU/WGSL/scene/editor checks and a manual vgsf_gpu job for a configured
self-hosted Windows runner labelled vgsf-gpu. No hosted GPU is assumed.

Quality mode (GRAPHON_VGSF_QUALITY=1) compares raw, dense temporal-spatial,
and adaptive temporal-spatial modes against the average of 64 raw PCSS
frames on a static scene, advancing sample time at 60 Hz and rejecting an
identical-frame reference, with valid receiver pixels only. Evaluation uses
a later, non-overlapping sample sequence. Reports RMSE,
8x8 window SSIM, edge-gradient MAE (reference gradients > .05), consecutive
frame temporal RMS, wall frame p50/p95, and available VGSF pass medians.
The reference is a sampled PCSS estimator, not a path-traced ground truth.
The smoke also exercises light movement, thin caster, camera disocclusion,
odd resize, debug modes, enable/disable, and local/contact producers.

Profiling reports classification and per-iteration filter timestamps.
Contact also reports tile compaction, indirect arguments and copy. Native Vulkan C0 passes use disjoint query slots when
TIMESTAMP_QUERY and both queue families' 64-bit counters are supported;
D2 resolves after the semaphore join. Unsupported devices keep CPU timing
only for C0. Queue overlap and semaphore stall time are not directly measured.
Dedicated alpha-hash/displacement and multi-light/CSM seam quality fixtures
remain outside this validation matrix.

### Stage 9–10 validation on RTX 4070 Ti / Vulkan 581.80

2026-12-07, 1280x720. Build and rustfmt passed. New WGSL and binding tests
passed (2/2), shader parse (1/1), dock/floating inspector (1/1), and scene
shadow round-trip (2/2). GPU smoke on 61717f0 passed nine debug draws,
light reset, camera motion/disocclusion, variance, resolve, resize and
resource release. Physical software and hardware compute paths passed
byte parity for all tested resolutions and dynamic transforms; hardware
TLAS was populated. Native temporal pass median was 0.1529 ms (software)
and 0.1553 ms (hardware). Eight wall-time frame samples gave software
29.6366/30.3134 ms and hardware 18.3763/16.8836 ms (graphics/async).
These are small, scene-specific measurements, not isolated semaphore waits.

Quality run on 850a7c9 (64 varying PCSS frames, 32 timing samples):

| Mode | RMSE | SSIM | Edge MAE | Temporal RMS | Frame p50 ms | Frame p95 ms |
|---|---:|---:|---:|---:|---:|---:|
| Raw | 0.006950 | 0.995785 | 0.049046 | 0.009696 | 5.4591 | 6.1362 |
| Dense | 0.002900 | 0.999118 | 0.024946 | 0.000208 | 5.8265 | 6.9425 |
| Adaptive | 0.002568 | 0.999368 | 0.022338 | 0.000209 | 6.7285 | 8.1290 |

Adaptive reduced error on this fixture, but classification/compaction/copy
costs offset reduced filter work; wall-time speedup was not demonstrated.
GPU late Shader Graph node output was not separately A/B-tested; WGSL
and binding contract tests passed. CI physical GPU workflow requires a
configured self-hosted runner; its execution has not been verified.

### Fused adaptive spatial filtering

CSM and local-light filtering now fuse inactive copying and active filtering
into one compute dispatch per iteration (same tile budget and kernel halo).
Contact VGSF retains its independent sparse path. The earlier quality and
performance table predates this change; rerun the GPU quality test before
claiming a speedup or quality parity.

Validation of 5258e10 on RTX 4070 Ti / Vulkan 581.80, 1280x720:
WGSL parse, debug point_shadow_smoke build, VGSF quality and VGSF smoke
passed; fmt check passed after 8cfa269. Smoke includes local/contact output,
motion, light reset, nine debug views, odd resize and disable.

| Mode | RMSE | SSIM | Edge MAE | Temporal RMS | Frame p50 ms | Frame p95 ms |
|---|---:|---:|---:|---:|---:|---:|
| Raw | 0.006950 | 0.995785 | 0.049046 | 0.009696 | 33.9965 | 56.1354 |
| Dense | 0.002900 | 0.999118 | 0.024946 | 0.000208 | 35.7692 | 57.6350 |
| Adaptive | 0.002568 | 0.999368 | 0.022338 | 0.000209 | 33.5124 | 38.1718 |

Quality metrics match the earlier run to printed precision. Summed medians
of the three atrous passes were 0.1192 ms dense and 0.1028 ms adaptive;
adaptive classification was 0.0163 ms. This is a sum of pass medians,
not the median of a summed per-frame measurement. Total spatial costs are
nearly equal including classification. Frame timing was unusually high and
variable compared with the earlier run; the within-run 6.3% median frame
improvement is not evidence of a stable end-to-end speedup. Separate
forward-node, alpha-hash, displacement, multi-light, CSM seam and native
semaphore-wait tests remain open. Local logs: logs/vgsf_fused_quality.log
and logs/vgsf_fused_smoke.log.

### Main-camera opaque Forward VGSF

The main `forward_lit` Shader Graph pipeline binds a narrow group 3 (b12–16)
with current directional VGSF moments, guide, penumbra, raw and combined
visibility. Opaque Forward receivers already participate in the depth/normal
fill before VGSF. The same receiver depth rejection as late deferred applies.
Disabled VGSF and reflection-probe captures bind neutral inputs; planar and
fill/caster variants keep stubs. Glass and other multi-layer transparent
surfaces do not own a VGSF history; independent transparent receiver history
and diagnostic-driven opacity/displacement are not implemented.

GPU A/B on RTX 4070 Ti / Vulkan 581.80, 1280x720, 131beab: all five
nodes matched direct HDR readback against their input textures within the
configured tolerance. Raw 577879/577879, variance 467/467, confidence
579995/579995, penumbra 26316/26316, hit distance 579973/579973.
Run `GRAPHON_VGSF_FORWARD=1` or the validation script. The fixture now
requires non-neutral raw and hit-distance signals to reject fallback stubs;
alpha hash, displacement, multi-light, and CSM seam fixtures remain separate
open work.

### Graphics join gap and adaptive tile early exit

`FrameReport::async_graphics_join_gap_ms` uses two graphics queue timestamps
at the end of D1 and beginning of D2, with no CPU wait or new submission.
It is an optional previous-readback interval, not a pure semaphore wait or
compute execution time: barriers, scheduling and submission latency can
contribute. It is not included in per-pass GPU totals. The native async smoke
prints p50/p95 for both RT queue selections. The adaptive CSM/local filter
checks the center budget first and short-circuits the halo scan as soon as
any tile requires the current iteration; the original maximum-budget
predicate and filter kernel are preserved. No new speedup is claimed without
GPU measurements.

Validation on df1221b (RTX 4070 Ti / Vulkan 581.80, 1280x720): debug
build passed; fmt passed on abe9373. Strengthened Forward A/B passed with
raw 10544/10544 and hit distance 26294/26294 non-neutral pixels; variance,
confidence and penumbra counts unchanged. Native async byte parity passed
for all four divisor/transform cases on both software and hardware RT;
hardware TLAS was populated.

| RT mode | Physical RT queue | Graphics join p50 ms | Join p95 ms | Frame p50 ms | Frame p95 ms |
|---|---|---:|---:|---:|---:|
| Software | Graphics | 0.0051 | 0.0051 | 27.2416 | 27.4678 |
| Software | Compute | 1.2288 | 1.2319 | 28.4660 | 28.5931 |
| Hardware | Graphics | 0.0051 | 0.0061 | 16.7844 | 17.2546 |
| Hardware | Compute | 0.7926 | 0.7956 | 16.0547 | 16.2390 |

Eight samples per mode. Quality run: 64 PCSS reference frames, 32 timing
samples per mode. Quality metrics equal the previous run to printed precision.

| Mode | RMSE | SSIM | Edge MAE | Temporal RMS | Frame p50 ms | Frame p95 ms |
|---|---:|---:|---:|---:|---:|---:|
| Raw | 0.006950 | 0.995785 | 0.049046 | 0.009696 | 5.5123 | 5.7098 |
| Dense | 0.002900 | 0.999118 | 0.024946 | 0.000208 | 5.8650 | 7.3266 |
| Adaptive | 0.002568 | 0.999368 | 0.022338 | 0.000209 | 5.4986 | 5.6807 |

Adaptive spatial pass median sum 0.1012 ms plus classification 0.0174 ms,
versus 0.1169 ms dense (sums of medians, not combined per-frame measurements).
The 6.25% frame-median advantage is fixture-specific and does not establish
an isolated early-exit speedup. Local logs: logs/vgsf_forward_ab.log,
logs/vgsf_join_smoke.log, logs/vgsf_join_hardware.log,
logs/vgsf_early_exit_quality.log.

## Strict two-frame dithering reconstruction

Set the existing shadow denoiser to `enabled: true`, `temporal: true`,
`max_history: 2`, `spatial: true`, `adaptive_tiles: true`, and initially
`atrous_iterations: 2`. Other history caps retain the existing EMA.
For the stochastic shadow alpha-cutoff/transmission branch (built-in and
Shader Graph), two consecutive atlas frames use complementary R8 rank
midpoints u and 1-u. Stable 50% coverage is exactly complementary at a
fixed atlas texel; PCSS, multiple occluders, motion, and other coverage
values do not guarantee exact visibility cancellation. World-space hashed
alpha, final color dithering and the main camera TAA are unchanged.

CSM, local atlas channels, and contact VGSF use exactly current and
geometry-validated previous raw visibility. For max_history=2 the existing
RGBA32Float layout is (resolved raw mean, **current raw visibility**,
spatial variance estimate / valid sample count, count or contact stamp).
The second lane is deliberately not M2 in this mode. Resolved visibility,
old variance and spatial results never enter the next pair. A history reset
or rejected reprojection uses current raw only. The contact blocker guide
is current-only. The 8x8 adaptive classifier uses the variance estimate,
not the legacy four-sample warmup rule. The estimate is a conservative
heuristic for complementary noise, not an exact covariance measurement.
Physical penumbra limits remain enabled by default; disable penumbra_aware
for purely stochastic hard-shadow noise that needs spatial support.
The ordinary camera TAA can still blend older shaded frames; disable it
when testing the strict bound on final screen output.

Validation: `blue_noise_complementary` (test name:
`complementary_blue_noise_has_exact_half_coverage`) and the existing
`GRAPHON_VGSF_SMOKE=1` point-shadow smoke now include a five-frame raw-pair
readback check. No performance gain is asserted without GPU measurements.

## Complementary alpha coverage, stages 1–2

Opt in with `settings.shadows.dithering.complementary_alpha: true` (defaults
false). This switch is independent of the VGSF history length; existing
scenes retain their Wyman/IGN hashed-alpha and golden-ratio shadow patterns.
The ordinary shadow transmission branch still uses strict complementary
atlas texels when VGSF history is two. Both paths use the shared pure
`alpha_hash.wgsl` rank/phase functions. The atlas and packed Frame uniform
are supplied from the same cached 64x64 R8 tile. No extra texture binding
is required. The Frame ABI appends 16 bytes of dither configuration and
4096 bytes of packed ranks; existing offsets remain unchanged.

The position API accepts world or object-space coordinates and a scale;
the screen API accepts integer pixels; stable channel offsets allow separate
patterns (shifted tiles, not statistically independent 3D noise). Current
hashed-alpha call sites use the same fixed world grid (32 cells/metre),
channel zero and exact parity from the renderer, including mirror/probe
frames. Shadow texture and camera/RT uniform read the identical rank.
Raster derivatives remain in the legacy mode and in the alpha texture
LOD floor; RT uses explicit ray-footprint LOD. Exact agreement is defined
for equal world positions and alpha values, not different raster/ray
samples, different LODs, camera-depth fade, or different particle coverage
inputs. Native hardware RT candidates share rt_shade_candidate with software.

This stage only changes binary coverage generation. Object-space motion
locking, layered coverage buffers, camera resolve and strict final-frame
history are not implemented here. The opt-in mode can flicker without
subsequent reconstruction. Final output quantization dithering is unchanged.

GPU coverage smoke: set `GRAPHON_COMPLEMENTARY_ALPHA_SMOKE=1` and run
`cargo run -p graphon_app --bin hashed_alpha_smoke`. It reads the raw
hashed material mask for six static frames per render path, checking
alternating coverage, phase repeatability and depth-prepass parity.

## Camera coverage reconstruction, stages 3–4

Set both `complementary_alpha: true` and `camera_two_frame: true` in
`settings.shadows.dithering`. The latter defaults false. The existing GBuffer
stage replays mesh/section/SG/forward geometry twice into lazy guide targets:
nearest potential surface (before hashed discard) and opaque background
(excluding partially hashed coverage). Both use the same material graph and
vertex deformation as the regular GBuffer. The front mask packs object ID,
render path, 5-bit coverage and the raw binary decision. World normals,
foreground/background depth, and foreground velocity are separate textures.
The TAA stage switches to a strict resolve and copies the input fogged HDR
into a dedicated history texture. No filtered result feeds that history.
History resets on enable, skipped stages, resize, camera/scene reset or clip
range change; jitter is disabled in this mode. The resolve rejects mismatched
IDs, depth, normals, coverage, visible layer, decal flags and background
parallax; diagnostic RGBA16F contains residual estimate, confidence,
reactive flag and coverage. Readback labels: dither foreground mask/depth/
normal/motion, dither background mask/depth, dither raw history, dither diagnostics.

This is a two-layer mesh reconstruction, not multilayer OIT. Unrepresented
visible hashed layers are rejected, but fully hidden layers are not detected.
Particle/transparent guides and exact background object motion are not yet
available. Background color is sampled only when actually visible. Before stage 7, the raw camera input could contain older lighting or
volumetric history. The strict upstream policy described below now bypasses
those built-in recursive histories.
The guide replay intentionally prioritizes correctness over bandwidth; no
performance claim until measured. Variance is preliminary (stage 5).

## Coverage statistics and adaptive spatial reconstruction (stages 5–6)

The camera stores reprojected raw luminance and binary coverage decisions
in a transient pair target. A geometry-gated 3x3 estimator measures first,
second and cross moments; the pair variance includes covariance. The
analytic antithetic Bernoulli formula is used when observed coverage pairs
support it; a quantization-aware balanced-pair check handles 50% coverage.
The foreground/background luminance contrast maps coverage variance to HDR
variance. Rejected history uses current-frame samples only. The estimator
is local and approximate, not an exact noise/lighting decomposition.
The statistics target stores (HDR variance, coverage variance, normalized
variance, valid count). The existing VGSF 8x8 classifier consumes normalized
variance. Camera spatial filtering uses the same B-spline, normal and
variance weighting helpers as scalar shadow filtering, with geometry and
coverage checks for both layers and a per-pixel early out. Zero to five
iterations use existing settings; only the raw HDR input is copied to
history. Debug readbacks: dither resolved HDR, dither paired raw luminance,
dither variance stats, dither tile budget. The producer adapters described below extend this shared math to GI, SSR,
GTAO and froxel fog. HDR variance is scalar luminance,
not full RGB covariance. Camera HDR first-pass variance initialization remains fullscreen; later HDR
and all coverage iterations can use GPU compacted 8x8 tiles and indirect
compute dispatch. Adaptive-off uses the dense path without variance early-out.

Strict CSM/local and contact visibility now also estimate covariance from
geometry-validated raw pairs; fewer than four valid taps fall back to the
single-frame local variance divided by the valid sample count. Contact
matches the previous light rank and frame stamp. This does not assume
antithetic binary samples for PCSS or RT visibility.

Opt-in camera reconstruction also enables the shared screen-signal spatial
adapter for GTAO, RGB GI and SSR delta. It estimates local RGB-channel
variance, classifies 8x8 tiles and executes 1–5 ping-pong passes. GI copies
its original irradiance before spatial filtering; SSR filters its delta
into the consumer composite without rewriting its history. GTAO writes
its ordinary visibility target. The legacy temporal policies are unchanged outside the strict camera mode.

Froxel fog now filters scattering RGB and extinction independently in a
3D ping-pong allocation (XY a-trous at each Z slice), with a 4x4x4
variance tile classifier. The integration pass reads the filtered volume;
scatter's previous-frame volume is never overwritten by the spatial result.
Empty/dense boundaries stop the kernel. Shader Graph Volume rendering is
unchanged.

Independent scalar coverage is now resolved and spatially filtered using
its own variance-driven tile budget. Readbacks: dither coverage resolved,
dither coverage filtered (R reconstructed coverage, G raw current binary
sample, B residual variance, A valid sample count), dither coverage tile
budget. The output is not fed back into camera history; the final HDR
continues to use its separately filtered color. Shader Graph consumers are
part of stage 8.

Directional SH L1 now has an adaptive 1–5 pass variant using signed
coefficients and shared geometry/variance weights. It classifies 8x8 tiles
from the unfiltered temporal SH and re-estimates local variance at each
iteration, preserving sample count and confidence. The spatial result
never overwrites the SH history or current trace. The legacy 3x3 remains
available when camera reconstruction is disabled.

## Stage 7 — one temporal owner

When complementary_alpha and camera_two_frame are enabled, only the camera
resolve can reuse the previous raw HDR. CSM, local and contact shadow
visibility, RGB/SH GI, SSR, fog and PT accumulation use the current frame
only, while spatial denoising remains available. This is intentionally more
conservative than independently averaging two frames in every effect: nested
averages would span at least three. Exposure uses the current resolved frame
without EMA. Disabling temporal or selecting max_history=1 disables the
camera's second sample. Switching back to legacy TAA invalidates its history;
GI/SSR/fog/PT scene keys are cleared throughout strict mode. The strict mode
does not bound simulation history, baked/cached scene assets, or user-authored
feedback graphs. No claim is made about arbitrary custom temporal producers.

## Stage 8 — Shader Graph

Blue Noise (screen) and Blue Noise (position) share the rank tile and frame
phase with hashed coverage, with an explicit scale/channel for position
noise. Legacy mode uses a stable hash. Position defaults to zero: connect
World Position or Local Position. Screen uses screen UV, and the shadow
variant uses the main camera coordinates. Do not binary-threshold alpha a
second time before the built-in hashed-alpha material epilogue.
Dither Coverage is a Post-only Vec4 read of the reconstructed coverage:
(R coverage, G raw current decision, B residual variance, A sample count).
Unavailable guides return (1,1,0,0). Post bind groups refresh on camera
allocation/configuration changes, and earlier material hosts cannot read
the late buffer. The original additive Dither node stays unchanged.
Post noise uses a fixed phase because it runs after camera reconstruction.
Volume graphs can use both noise nodes; independent denoising of arbitrary
Shader Graph Volume radiance and extinction is not provided.

## Stages 9–10 — adaptive GPU dispatch and validation

The camera uses the shared VGSF compact tile list and indirect grid for
coverage and HDR iterations after the first HDR pass. Inactive pixels are
copied from the previous spatial source, not from temporal history. The HDR
first pass initializes variance for every pixel. Compact lists include the
kernel halo, and partial edge workgroups are bounds-checked. Dense mode
remains available via Adaptive Tiles off; GRAPHON_DITHER_DENSE_REFERENCE=1
keeps adaptive classification but uses the original fullscreen passes for
A/B comparisons. Intermediate storage remains RGBA16F; calculations are
FP32. No physical async camera queue or performance improvement is implied.

World shadow settings expose Complementary Blue Noise, Strict Two-Frame
Resolve and the shared filter controls even if VGSF itself is off. Camera
history never exceeds two samples even if VGSF uses a larger history.

Run scripts/validate_dithering.ps1 from the repository root for shader tests
and camera/Shader Graph/signal/coverage GPU smoke checks, including adaptive
dense vs sparse fingerprints. These fixtures run at their existing 720p
resolution, not a full scene/resolution/performance matrix.

GPU timing: the TAA report now exposes resolve, variance, HDR/coverage
classification, compact/args, dense/sparse filters and output passes.
Both GBuffer guide replays and raw/spatial copy regions are timed separately.
Copy regions use empty pass boundaries and may include synchronization overhead. Set
`GRAPHON_DITHER_PERF=1` and optionally `GRAPHON_DITHER_SIZE=1920x1080`, then
run `cargo run -p graphon_app --bin hashed_alpha_smoke` with and without
`GRAPHON_DITHER_DENSE_REFERENCE=1`. The fixture warms up eight frames and
reports 16 synchronized samples for 1, 3 and 5 iterations; timed GPU sums
include guide replays and copy regions but not arbitrary gaps between passes.
Wall time includes CPU and GPU wait.

The camera smoke also reports raw, two-frame seed and filtered coverage RMSE
against the quantized (5-bit) foreground alpha guide, excluding invalid guide
pixels. This is a coverage-only analytic reference, not a high-sample HDR
reference or perceptual image metric. Use `scripts/validate_dithering.ps1
-Performance` for the additional four-resolution dense/sparse matrix.

### GPU verification — RTX 4070 Ti / Vulkan

Fixture: `hashed_alpha_smoke`, debug profile, static tree scene, adaptive
classification on, 8 warmup + 16 measured frames per configuration.
Initial benchmark (715816b, before guide/copy timestamps), summed measured
GPU passes in ms, dense / sparse:

| Resolution | 1 iteration | 3 iterations | 5 iterations |
|---|---:|---:|---:|
| 1280×720 | 0.2290 / 0.2223 | 0.4962 / 0.3960 | 0.6128 / 0.5540 |
| 1920×1080 | 0.5390 / 0.4768 | 1.3732 / 0.9354 | 1.7514 / 1.1739 |
| 2560×1440 | 1.2304 / 0.9606 | 2.2966 / 1.2603 | 2.7839 / 2.3255 |
| 3840×2160 | 2.1806 / 2.7057 | 3.9009 / 2.8706 | 5.3374 / 3.2132 |

Second run (8c0ee2c, including guides and copy regions), 1920×1080:

| Iterations | Dense GPU ms | Sparse GPU ms | Dense wall ms | Sparse wall ms |
|---|---:|---:|---:|---:|
| 1 | 0.8953 | 0.7841 | 82.4544 | 89.1013 |
| 3 | 1.6507 | 1.1622 | 98.8632 | 102.3564 |
| 5 | 2.0202 | 1.4574 | 87.9853 | 87.5788 |

These are measured pass sums, not a fully synchronized GPU frame interval.
The 5-iteration inclusive GPU sum at 1080p is 27.9% lower, but the debug
wall times do not establish an overall frame-rate improvement. The 4K
one-iteration initial run was slower with sparse filtering. No claim of
universal speedup is made. Six dense/sparse HDR and coverage fingerprints
matched exactly at 720p (two material paths, three frames each, 1aafb0c).
The 8c0ee2c rerun passed all four GPU smoke modes and 879 render library
tests (4 ignored). Forward frame 2 coverage RMSE: 0.263343 raw, 0.231458
pair, 0.147061 filtered; deferred: 0.263340, 0.231456, 0.147059.
The reference is the quantized alpha guide, not a multisample HDR render.

Experimental physical queue: GRAPHON_ASYNC_COMPUTE=1 GRAPHON_DITHER_ASYNC=1.
The initial implementation moves all HDR/coverage spatial iterations onto
the real compute queue, including variance, coverage seed and classification;
raw resolve and guide rasterization remain on graphics. Graphics output and raw
history are performed after the shared-resource join. The native variant uses
the same dense adaptive filter functions; optional GRAPHON_DITHER_NATIVE_SPARSE=1
enables indirect compaction. Simultaneous early+late compute segments are not
yet implemented. Use GRAPHON_DITHER_PERF=1 in
hashed_alpha_smoke to request and verify a physical queue, then compare to
the default sparse and adaptive dense reference modes.

### Native queue benchmark (20b7d0b)

RTX 4070 Ti / Vulkan dedicated compute-only queue. Same hashed tree fixture,
debug build, 8 warmup + 16 measured frames per configuration. All 48
combinations of four resolutions, 1/3/5 iterations and four modes ran
successfully; 880 render tests passed (4 ignored). 720p HDR and coverage
fingerprints matched for all four modes and all three iteration counts.
Measured GPU pass sums (ms), five iterations:

| Resolution | Graphics Sparse | Graphics Dense | Native Dense | Native Sparse |
|---|---:|---:|---:|---:|
| 1280×720 | 0.9143 | 0.7801 | 0.7174 | 0.9761 |
| 1920×1080 | 1.6168 | 1.7794 | 1.3600 | 1.7405 |
| 2560×1440 | 2.6042 | 3.1151 | 2.7418 | 2.9253 |
| 3840×2160 | 5.8503 | 6.5001 | 5.5999 | 5.3406 |

These include recorded guide/resolve/filter/copy passes but not all queue
gaps. Wall time was highly variable between runs: an earlier native dense
run (b39c16f) was slower than graphics sparse at all four resolutions
(5 iterations, 720p 13.67 vs 11.45 ms; 1080p 24.46 vs 18.72 ms;
1440p 34.28 vs 28.08 ms; 4K 74.89 vs 57.67 ms). Do not interpret the
later lower wall samples as a proven FPS gain. The late dependency chain
has no guaranteed overlap and does not measure isolated semaphore cost.
Keep async opt-in. The full A/B harness can be repeated with
`scripts/validate_dithering.ps1 -Native -Performance`.

### Independent scene settings

The World inspector opens a separate Dithering Reconstruction window. Camera
and nonrecursive AO/GI/SSR/fog filters use `shadows.dithering`; shadow VGSF
uses `shadows.denoiser`. Old scenes with complementary_alpha/camera_two_frame
inside denoiser migrate the old temporal/spatial values into dithering (history
clamped to 1–2). Explicit new dithering values take precedence. Strict camera
still disables upstream recursive temporal history for correctness; saved
VGSF quality values are not modified. Both windows use scene undo.

### Stable single-frame blue noise

Complementary Blue Noise without Strict Two-Frame Resolve, with temporal
reprojection off, or with a one-frame history now uses phase zero. The
main camera also freezes the phase when its resolve stage is skipped.
The shadow uniform uses the same policy for hashed coverage while retaining
the independent transmission sampling frame index. Two-frame reconstruction
continues alternating ranks. The complementary smoke tests both alternating
and stable coverage with and without prepass, for deferred and forward.

### Stable strict resolve (default)

Strict Two-Frame Resolve now defaults to fixed blue-noise ranks and an
actual-surface-only raw HDR pair. This avoids two full GBuffer guide replays,
variance/coverage/À-Trous and signal adapters; it does not reconstruct hidden
layers or fractional coverage. The strict upstream history restriction still
applies. Full coverage replay is opt-in via `full_coverage: true`, with
antithetic phase switching separately opt-in via `alternate_phases: true`.
Old scenes without these new fields use the stable path. Native async is
available for full spatial reconstruction only. The stable shader validates
visible mask and depth before averaging and never feeds resolved output back.
Use GRAPHON_DITHER_STABLE_SMOKE=1 for the stable regression, and
GRAPHON_DITHER_PERF=1 GRAPHON_DITHER_FAST_PERF=1 for comparison.

Stable resolve benchmark (224cb3a, RTX 4070 Ti Vulkan, 8 warmup + 16 samples):

| Resolution | Full replay, 3 iterations | Stable resolve | Full / stable frame wall time |
|---|---:|---:|---:|
| 1280x720 | 0.5674 ms | 0.0469 ms | 15.1886 / 11.6512 ms |
| 1920x1080 | 1.0654 ms | 0.1317 ms | 71.1658 / 70.2985 ms |

Timed GPU pass sums are not equivalent to total frame time. Wall times are
variable; these results do not guarantee the same FPS improvement in a
production scene. Stable mode passed four static frames in both Forward and
Deferred with zero mask changes, exact raw history copies and two-sample mean
checks. Full coverage and complementary phase regressions also passed.
