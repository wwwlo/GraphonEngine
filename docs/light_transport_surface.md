# Surface transport links (GraphonEngine)

This implementation extends the existing path-traced **diffuse indirect** pass, not the
camera renderer. The reference [rayloom](https://github.com/tavurth/rayloom)
(previously chord-light) motivated keeping reusable connections separate from exact
visibility. No code, assets, offline baker, or renderer were imported.

## Switches and guarantees

- Default: existing Monte Carlo integrator. `GRAPHON_TRANSPORT_REUSE=1` before
  device/pipeline construction selects the optional shader variant.
  An over-budget device retains the exact integrator.
- The feature does not replace camera/debug full path tracing, wavefront rendering,
  glossy/refraction paths, shadows, or the renderer’s existing adaptive/temporal filters.
  The *donor tail* after an accepted diffuse hit can itself contain later lighting,
  reflections or transmission; that total is approximated, not recomputed. This
  is not a general glossy cache or a guarantee of higher-bounce visibility.
  See the separate segment-mask and volume settings for those independent consumers.
- It is a **biased approximation** of downstream diffuse radiance. Every current
  receiver ray still finds its nearest surface in the chosen native/software/proxy
  backend. A nearby link is not evidence that a shadow segment is visible.
- Of four cosine rays per receiver, three are always sampled as before. Only the
  last can reuse a previous path. Thus if no candidate qualifies, all four results
  and their random-number consumption match the reference. On a hit, there is no
  later ray whose RNG state could be perturbed by the shortened path.

## Addressing, lifetime and rejection

Each 8×8 tile has four unique writers (one per 4×4 quadrant). Each writer publishes
only its **fresh first path**, not a previously reused sample, a temporal mean or
a denoised color. A separate GPU `transport link publish` pass indexes the far
endpoint by its 12.5-cm world cell and full target identity. Each bucket has one
deterministic winner (atomic maximum source slot); two buckets per source bound
the load. Readers use the other bank and may find light traced from a different
receiver. Clearing the write bank, publishing and next-frame traversal are ordered
GPU operations. No cross-workgroup locks, unbounded allocations or CPU readback.

The current fourth ray always performs its existing first-hit query. It does not
reuse a sky miss or extrapolate visibility. A candidate must pass all of these
checks: preceding frame and bank; matching complete cell (not just its hash);
same full 64-bit target object ID and primitive (or the same analytical proxy);
endpoint distance ≤ 10 cm with ≤ 8 mm plane error; endpoint normal cosine ≥ 0.995;
ray-direction cosine ≥ 0.96; diffuse albedo difference ≤ 0.015 per linear channel;
matching backend and same 8-bit metallic/roughness bins; and propagated ray-cone
width/spread within 5% (absolute floor 1e−5) so a materially different mip footprint
cannot inherit the previous continuation.
A collision or rejected candidate resumes the exact path using the hit already in
registers. Unknown or alpha-hashed receivers and unlit/emissive, metallic or
transmissive first bounces are not reused. The G-buffer's 24-bit receiver object
hash is *not* used as proof of identity. The value is anchored at the verified diffuse
target, not the screen pixel, so the two launch surfaces need not be the same.

The CPU uploads one 16-byte control header per enabled frame. It reuses the already
prepared ray-scene key (BLAS/TLAS and materials), and checks lighting, scene and
asset generations, current texture binding generation, projection, camera cut and
frame continuity. It does not scan geometry for the cache, map history or wait for
the GPU. Unknown dynamic surfaces/sky graphs, skin/deformation/displacement,
tessellation and strict temporal camera mode take the exact path. Resize recreates
the banks. Only a record from the immediately preceding valid frame can be read.

## Budget and diagnostics

Raw linear RGBA32F occupies the original `W*H*16` prefix of `pt_sample`. For
eligible dimensions the suffix is
`16 + ceil(W/8) * ceil(H/8) * 2 banks * 4 links * (112 record + 8 index bytes)`.
At 320×180 this is 883,216 B; at 1280×720, 13,824,016 B; at 1920×1080,
31,104,016 B. Publication also owns a persistent 16-byte dimension uniform.
These are allocation sizes, **not** WDDM process-memory readings.
The suffix is omitted if it exceeds 32 MiB or if the total buffer would exceed
the granted storage-binding or device-buffer limit. The traversal layout adds no binding
slot; only the separate publication pipeline binds the storage arena and its uniform. Off incurs zero optional history bytes.

`GRAPHON_TRANSPORT_DIAGNOSTICS=1` allows explicit post-frame sample readback. With
reuse and diagnostic storage active, raw .w codes are 0 for no diffuse receiver, 1
for full tracing without an accepted match, 2 for one accepted link, and 3 for
cold/rejected history. Static fallback without a suffix retains legacy .w=1.
`cs_resolve` consumes RGB, not this code. Expose actual candidate **hits** separately
from rays that only checked the table; compare linear RGB against the same scene,
camera, time, seed and backend. Keep diagnostic copies outside the timed interval;
measure WDDM and timestamp queries separately from allocated bytes.

Changing a projection/shader/texture or moving a blocker must not be evaluated
solely with a static camera screenshot. Run `scripts/transport_ab.ps1` with the
Cornell static, light, sky, occluder and cut fixtures, then the authored terrain
scene. The authored terrain currently declares a sky graph: enabling the option
is not itself proof that any links were consumed. Do not equate correctness of a
fallback or a fast isolated subpass with an end-to-end speedup.


## Measured correctness (RTX 4070 Ti / Vulkan)

The frozen destination-index implementation was compared to the exact integrator
with the same Cornell camera, geometry and RNG. In three raw captures at 320×180,
frames 6 / 7 / 9 accepted 339 / 346 / 377 links (1,062 total; 0.676% of shaded
pixels). The preceding source-tile-only design accepted 7 / 9 / 15 (31 total).
This is a **34.3× improvement in lookup hits, not frame rate**. The linear raw RGB
RMSE was 0.003995 over all pixels, and 0.05096 (relative L2: 15.70%) over just the
accepted samples. The accepted-pixel peak was 0.2784 and resolved PT-display RMSE
was 0.00161. Non-hit raw RGB equalled the reference in these captures.
See [final raw and resolved results](transport_acceptance/cornell-static/pooled-quality.csv),
[hit counters](transport_acceptance/cornell-static/counters.csv) and
[developmental comparison](transport_acceptance/developmental-strict-v2/counters.csv).

On the authored 1280×720 terrain camera, the scene gate bypassed all links:
zero hits in three frames and equal raw and resolved RGB. This is coverage of the
**fallback**, not evidence of faster terrain GI. The HDR light/fog buffers already
have nonfinite values on baseline; finite-value equality there is not a claim that
the original scene is numerically clean. [Terrain counters](transport_acceptance/terrain-bypass/counters.csv),
[quality](transport_acceptance/terrain-bypass/pooled-quality.csv).

The renderer hardware unit test uses the real publication/confirmation shaders
against deliberately colliding high-ID records. It verified the selected winner
and rejection of wrong identity, old stamp, changed material and wrong world cell
on a non-CPU Vulkan adapter. Reproduce with
`cargo test --locked -p graphon_render --lib transport_hash_collision_stale_and_material_rejection_gpu -- --ignored`.


## Performance decision

In three alternating-order RTX 4070 Ti Cornell runs with diagnostics **off** and
32 measured frames per mode/trial, the median of the three per-run GPU p50s for
trace plus publication was **0.372896 ms off vs 0.501872 ms on (+34.6%)**.
The whole GPU frame went **1.227776 ms → 1.355264 ms (+10.4%)**. Publication
itself was 0.00432 ms; the external whole-frame interval also covers the bank clear,
which is outside that compute timestamp. Driver compilation/initial allocation are
not part of steady-state GPU timestamps. The diffuse feature remains **off**:
retained metadata and spatial lookup cost more on this fixture than the continuation
work avoided. Increased hit count and a low whole-image error are not a performance win.


On the second Cornell fixture (software triangles, two punctual lights) frames
6 / 7 / 9 accepted 181 / 127 / 268 real links. Relative L2 on the 576 accepted
samples was 15.31%. The frame-7 moving-occluder, relight and sky-edit controls on
the proxy fixture each rejected history at all 52,400 shaded receivers; the camera
cut rejected all 57,600. Fresh links returned after warm-up, without carrying old
ones through the edit. The complete frozen renderer library suite passed:
**1,050 passed, 0 failed, 32 ignored**; the explicit collision GPU test above also
passed separately. This does not constitute a cross-vendor GPU or long-sequence
visual production qualification.
