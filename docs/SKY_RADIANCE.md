# Sky Source and scene-linear sky radiance

The World selector is authoritative: Procedural, Atmosphere, HDRI or Sky Graph. The World retains both
asset references for switching; the render snapshot carries **only the selected source**.
An explicitly unavailable HDRI/graph is dark, not a request for the previous texture or for
the procedural sky. The graph and atmosphere share one output allocation. Leaving both releases it.
The procedural path does not allocate the graph bake. The neutral binding is 1×1.

* **Procedural:** the analytic gradient and an optional solar disk. Angular size is the
  directional light's tangent radius; zero size or zero intensity removes the disk. Its
  radiance follows light color × intensity. Diffuse indirect rays omit this analytic disk
  because direct lighting already evaluates the directional light.
* **HDRI / Sky Graph:** sample the authored equirectangular image, with the selected
  intensity, wrapping longitude and clamping latitude to texel centers. An authored sun
  remains in that image; the renderer never adds a second analytic disk. There is no
  automatic segmentation/removal of solar pixels. Explicit scene lights are independent.
* The Shader Graph **Sky Radiance** node is intentionally analytic: graphs can use it
  to construct a source without reading their own output. User-authored ambient
  hemisphere colors and baked/custom probe assets retain their separate meaning.

The sky pass, specular IBL, realtime reflection capture, glass misses, SSRTGI misses
(including RGB/YCoCg and Hybrid), Ambient Cube and path-tracing miss programs consume
the selected source. Realtime reflection probes render the sky as a depth-preserving
background on each face before geometry. Capture uses depth-writing offscreen forward
pipelines (not the viewport’s read-only forward path). Ordinary PBR draws outside the
camera frustum use a persistent mesh/index list, uploaded only when membership or its
GPU backing changes; sectioned PBR and Shader Graph reuse their existing batches.
The rolling one-probe budget remains in force;
a realtime slot captured under another sky does not contribute until refreshed.
Offline SH bake freezes the selected source for the job.

IBL/history identity includes the selected source and actual graph dependencies. A
static graph does not rebake as the camera moves. Graphs reading time, camera or
previous frame data can legitimately invalidate histories as their inputs change.
The separately composited previous-frame PT indirect term is withheld after a source
switch, abort, skipped trace, or switch from full-camera path tracing. It resumes after
a compatible indirect result is actually recorded. Repeated invalidation limits convergence; it does not allocate a new Ambient Cube
table each frame. Discarded frames do not publish reusable probe contents. This is
a reason to profile moving skies separately.

## Atmosphere

Select **Мир → Небо → Источник → Атмосфера**. The scene keeps all three
authored choices (atmosphere parameters and two paths). Only the active one
is extracted. Brightness for HDRI and graphs is retained independently.
The directional light supplies the direction, size, colour and energy.
At zero intensity the atmosphere receives no solar light. No clock or ephemeris is implicit.

Inside sky_bake, compute dispatches first integrate extinction through a
spherical shell (6360 km ground, 6460 km top) into a 256×64 transmittance
table. A 32×32 table estimates higher scattering orders using an isotropic
geometric series over 16 directions. Changing medium parameters rebuilds
both tables. Changing height or sunlight also invalidates the 192×108 sky
view and two 64×32×32 perspective volumes (RGB light and transmission).
Distances in the scene are metres. Volume slices cover 0–100 km with
quadratic spacing. The direct light uses the same optical coefficients
evaluated at camera height. The final panorama stores radiance and cloud
transmission in alpha. The analytic disk is added at sample time only for
rays that request it. APV freezes the diffuse panorama without the disk.

Static uses a world-anchored procedural coverage field. Dynamic 2D adds a
second plane and advects the fields by horizontal wind in m/s. Changing
clouds alone reruns the panorama. Wind time for the panorama advances in
250 ms steps. Changes of height, position and sunlight can still trigger
updates between steps. Planar layers fade at grazing angles and above
each plane. All active cloud modes cast solar shadows. Aerial perspective uses opaque depth and, for particles that
write depth, the current independent particle test depth. Soft alpha
particles without depth writes inherit the background distance.
Later transparent draws sample a background with perspective already
applied. Individual transparent layers have no independent air integral.

### Volumetric clouds

The inspector under Atmosphere offers a noise seed and three profiles.
Reference marches 96 view steps and 12 sun steps at full resolution.
High uses 64/8 at half width and height, Medium uses 40/5 at quarter
width and height. Profiles leave coverage and cloud mode unchanged.
The seeded coverage and shape textures are generated on first use and
after a seed change or resource recreation. The spherical shell ends at
the first opaque or depth-writing particle surface, ground or 150 km.

The cloud_shadow stage writes solar transmission to a 1024² map with
24 km extent, a texel-snapped centre and feathered edges. Deferred and
forward sun lighting, froxel scattering and sun flares read the map.
It approximates the whole column even for receivers inside the layer.
The camera disk passes through the visible layer during composition.
The main view uses the clean air LUT behind the cloud interval.
Secondary views sample a panorama independent of camera depth. For 3D
clouds it averages two 512×256 traces (24/4) spaced 250 ms apart around
the capture time. PT accumulation freezes advection until reset or exit.
The offline probe bake copies the submitted panorama.

The cloud_trace stage also resolves to full resolution. High and Medium
reproject the previous contribution depth with wind compensation, reject
occluded samples and clamp history to the current neighbourhood. Each
renderer owns a history pair. A camera cut, resize, source/profile change,
scene change, invalidated submission or time discontinuity rejects history.
Reference uses zero history weight. Frame diagnostics 84–87 display
transmission, logarithmic contribution distance, shadow transmission and
history weight respectively.

Run `cargo run -p graphon_app --bin sky_atmosphere_smoke` from the repository
root. SKY_RUN names the subdirectory under artifacts/sky-atmosphere
(default current). The original sky cases also save a raw linear fogged buffer with its format
in the filename. The smoke reads back 512 GPU transmittance samples and
checks the 0.02 absolute tolerance against the CPU path.

### Cloud thickness map

In **World → Sky → Atmosphere → Clouds**, select a monochrome project texture
in **Карта толщины (PNG/JPEG)** and set **Масштаб карты, м** (1–100,000 m per
repeat, default 4200). PNG/JPG/JPEG use their luminance bytes directly (alpha
ignored, no sRGB transform); limits are 4096 pixels per side and 64 MiB input.
The scene stores UID + path and player builds include the selected source.
Turning clouds off preserves the choice. An unavailable or corrupt reference
uses full thickness until repaired.
The mask is sampled as linear R8, bilinear and repeating in world XZ. It moves
with the same wind as density, independently of the shape noise scale.
White preserves the authored thickness, black clears the local cloud column.
In Volumetric mode grey lowers the local cloud top without moving the base;
each camera and sunlight sample uses its own column. The surrounding spherical
march interval remains conservative. Static/Dynamic 2D layers have no volume:
grey scales each plane's optical depth instead of moving its intersection.

Main view, sun shadow, secondary sky/IBL and frozen probe captures use the
same map. Changing the map content or its repeat length invalidates affected
sky and temporal history. Clearing it restores the original no-texture
pipeline, with no mask upload, binding or texture sample. The volumetric
aurora is independent of the cloud mask.

### Northern lights and rainbow

Under **Мир → Небо → Атмосфера → Северное сияние**, choose **Ленты 2D**
or **Объёмное**. The tint is linear RGB. Height is the lower edge above
sea level (50–150 km), speed is signed drift along world X in m/s.
Emission fades from full strength at about −10° solar elevation to zero
at the horizon. With no solar energy it stays visible. The same 250 ms
time sample drives the panorama and the visible pattern.

Static clouds suppress 2D ribbons. Dynamic 2D and volumetric clouds
attenuate them by the layer transmission. Volumetric aurora replaces
clouds, even during daylight. Switching it off restores the authored
cloud settings. It shares the profile, shell intersection, depth limit,
resolve and history of cloud_trace. The 32 km thick shell emits light
without extinction or solar self-shadowing. Traces end at 1600 km.
The lower-resolution panorama integrates independently of foreground
depth, so fine rays can differ from the main view.

For **Радуга**, set **Взвесь вручную** between 0 (off) and 1, face away
from the Sun and keep it below 42° above the horizon. This is a manual
water droplet density. The primary bow peaks near 42° from the antisolar
direction. Its strength depends on solar irradiance, the cloud shadow
at the eye and the clear path to the nearest opaque or depth-writing
particle surface. The camera samples the first covering solar shadow
cascade. With shadows off or outside all cascades, roofs cannot occlude
the Sun. Only fog_apply draws the bow. It is absent from the panorama,
IBL, probe bakes and the reference path tracer.

Set SKY_EFFECTS_ONLY=1 to run just the stage 7 cases with the smoke
command above. The smoke compares night, motion, dense clouds and
daylight, then compares dry and wet frames in sunlight and shade while
checking that the panorama stays identical.

### Cloud validation

Run the debug sky smoke with `SKY_RUN=stages-4-6`. Measurements on an
RTX 4070 Ti, Vulkan, 768×432, coverage 0.6, density 1.6, 1800–2400 m,
TAA and GI disabled. Each GPU column is the median of seven timestamp
measurements after three warmup frames. The table excludes atmosphere,
panorama refresh, IBL, fog composition and CPU readback. The last column
compares linear RGB in the fogged buffer against the same view at Reference.

| Mode | Shadow ms | Trace ms | Resolve ms | Mean absolute difference |
|---|---:|---:|---:|---:|
| Static | 0.043 | — | — | — |
| Dynamic2D | 0.072 | — | — | — |
| Reference | 0.372 | 1.735 | 0.018 | 0 |
| High | 0.370 | 0.343 | 0.025 | 0.00073 |
| Medium | 0.371 | 0.116 | 0.022 | 0.00204 |

The secondary panorama differs from the full camera by 0.01168 on average
over 31,104 sky colour channels outside the solar disk and low horizon.
The mean red-channel difference across the longitude seam is 0.00057.
These are scene-specific observations. The smoke also tests the foreground
silhouette, a camera reversal, frozen time, glass, depth-writing particles
and a 121-frame 80–3000 m return flight. The maximum step in mean linear
luminance was 0.13617. Images are under `artifacts/sky-atmosphere/stages-4-6/`.

### Panorama and sunlight-shadow refresh

The view raymarch and resolve still run at the selected Reference/High/Medium
budget. The volumetric secondary panorama still averages two 512×256 shutter
samples at 4 Hz. Consecutive shutters can share an endpoint: the renderer keeps
it in its original GPU texture and writes the new endpoint into the other.
Reuse requires matching trace inputs, optical/directional LUT inputs, scene,
noise seed and thickness-map identity. A camera translation, changed sunlight,
mask reimport or a jump in time is not treated as an identical sample. Camera
rotation does not affect equirectangular rays. An aborted frame invalidates both
slots; a cache hit never advances a history without recording its commands.

The 1024² cloud sunlight map covers 24 km and integrates in cloud coordinates.
All current cloud densities and masks share one horizontal translation:
`cloud_xz = world_xz - wind * time`. Receivers apply the current translation
each frame, even when the map itself is reused; wind does not wait for a timer.
The map rebuilds on a snapped light-space cell crossing or a change to the sun,
cloud shape, scene, seed or mask. Very fine fields (cloud scale below 1.5 km,
or a thickness-map texel smaller than 1/8 shadow texel) keep the direct
integration path rather than shifting an undersampled texture. Following the
clouds instead of the world changes the bilinear sampling phase, so the shadow
result with wind is not promised to be bit-identical to the old renderer.

GPU profiler labels differentiate physical LUTs, one versus two cloud
panorama samples, final panorama composition and GGX environment filtering.
Cloud shadow is stamped only on an actual dispatch; skip reasons are not
missing-as-zero GPU readings. Previous builds have no per-pass timestamps for
the atmosphere LUTs or the cloud panorama. Do not equate the sum of available
pass timestamps with GPU frame time or time between presents.

The final version binds one extra private 16-byte range
of the light buffer (offset 2048) in the raster and compute frame groups.
The original 32 point-light records remain a separately bounded 2048-byte
binding; the shared WGSL Frame and every existing field retain their public
layout. There is no shadow metadata row or additional texture sampling per
fragment. Inactive clouds publish a neutral value; switching sources or
discarding a command list cannot leave the old moving grid in use.
`cloud_projection_metadata_gpu` reads the actual GPU range and verifies its
two coordinates at large positive/negative positions across all cloud modes.

Regression checks: `cloud_refresh_lifecycle_gpu` compares the actual
cached and freshly baked HDR panorama, then exercises a discarded command
list, a camera teleport, sunlight/seed edits, thickness-image replacement and
a source switch. `cloud_shadow_transport`, `cloud_thickness_map_gpu` and
`atmosphere_ibl_cache_and_abort_gpu` cover transmitted sunlight, 2D and
volumetric masks, history invalidation and the environment cube. Run these
hardware tests on Vulkan with `--ignored --test-threads=1`.

The 768×432 correctness smoke passed on RTX 4070 Ti / Vulkan 581.80.
The red-channel panorama seam difference averaged 0.000565; on the
121-frame 80→3000 m return flight the largest step in mean luminance was
0.13617 (median 0.00368). In the depth/transparent fixture, the glass
on/off ROI difference was 0.02100 and the smoke's foreground mountain and
particle checks passed. Compared with the archived stage-7 fixture, 89 of
108 common PNGs were pixel-identical; the largest mean RGB8 change was
0.619/255 in the raw shadow-map debug view. This historical fixture
comparison is separate from the matched terrain performance runs.

The terrain acceptance uses the authored first bookmark of
`assets/scenes/test_terrain.ges` at revision `ed6a0749`:
position (94.540215, 3.331926, −41.794415), yaw −57.726143,
pitch −0.2419492, far 500 m. Its selected volumetric Reference profile
has coverage 0.37, density 0.57, base 2025 m, thickness 3901 m,
wind (5,5) m/s, seed 955 and the 512² `tess_bumps_p.png` thickness mask
with a 7140 m world repeat. High/Medium comparisons change the budget
in memory only; the scene on disk is unchanged.

Matched baseline/candidate visual captures: 30 GPU frame pairs across both
resolutions and all three budgets (motion, cut and return), plus 5 pairs
from a 60-frame, 0.12-radian sunlight sweep at 1080p Reference. Across
96,768,000 compared pixels, all depth buffers and all 35 decoded 2048×1024
RGBA16F panoramas matched exactly. In every pair the 99th percentile of
per-pixel maximum-channel RGB8 error was zero; the worst channel differed
by 5/255, the worst frame mean by 0.0000862/255. The linear fogged buffer
had no NaNs or infinities and its worst mean RGB error was 3.75×10⁻⁷.
All 59 actual direction changes in the solar sweep dispatched both the
shadow and the two panorama samples in that frame. Separate official
editor screenshots confirmed the terrain view in both resolutions; those
wall-clock screenshots were not used for pixel-difference statistics.
No new GPU texture is allocated: shadows and the two shutter lanes reuse
the existing targets.

#### Final engine build: private projection uniform (D)

The external-only GPU time controls below alternate fresh A/D or D/A runs. Each uses 120 warm-up then 600 measured frames. These are GPU milliseconds, not delivered FPS.

| Resolution / budget / camera | A GPU p50 / p95 / p99 | D GPU p50 / p95 / p99 |
|---|---:|---:|
| 1080p reference, static | 9.87 / 11.11 / 11.41 | 9.72 / 10.88 / 11.15 |
| 1080p reference, motion | 11.17 / 11.59 / 11.85 | 11.01 / 11.40 / 11.66 |
| 1080p high, static | 8.91 / 10.09 / 10.42 | 9.16 / 11.06 / 13.69 |
| 1080p high, motion | 10.62 / 11.14 / 11.43 | 10.22 / 11.52 / 11.98 |
| 1440p reference, static | 14.87 / 16.13 / 16.43 | 14.71 / 15.98 / 16.29 |
| 1440p reference, motion | 16.95 / 17.62 / 18.00 | 15.98 / 16.41 / 16.72 |
| 1440p high, static | 13.48 / 14.77 / 15.09 | 14.17 / 15.10 / 16.06 |
| 1440p high, motion | 14.72 / 15.20 / 15.37 | 14.57 / 15.00 / 15.27 |

**Official editor PresentMon, same scene after load.** FPS is count/elapsed; median across the run(s), 600 observed presents each. GPU active, display and submission are different measurements.

| Resolution | A FPS | D FPS | A Present p50 / p95 / p99 | D Present p50 / p95 / p99 | A / D runs |
|---|---:|---:|---:|---:|---:|
| 1080p | 92.82 | 94.51 | 10.71 / 12.16 / 13.30 | 10.62 / 11.91 / 12.68 | 3 / 3 |
| 1440p | 63.11 | 63.01 | 15.87 / 17.39 / 18.24 | 15.76 / 17.37 / 18.01 | 3 / 3 |

Measured active GPU subpasses, authored Reference at 2560x1440. Each cell is
**dispatch count / median milliseconds on dispatched frames**, not a
per-frame sum. Static camera still has moving wind. D measure: one 600-frame
run per column; baseline shading costs are in the raw pass CSV. No entry
means no observed dispatch, or no timestamp in baseline A as noted.

| Stage | A static | D static | A moving | D moving |
|---|---:|---:|---:|---:|
| atmosphere transmittance | N/A | 0 / - | N/A | 0 / - |
| atmosphere multiple scattering | N/A | 0 / - | N/A | 0 / - |
| atmosphere directional sky | N/A | 0 / - | N/A | 0 / - |
| atmosphere aerial perspective | N/A | 0 / - | N/A | 0 / - |
| cloud panorama: 1 sample | N/A | 40 / 0.087 | N/A | 0 / - |
| cloud panorama: 2 samples | N/A | 0 / - | N/A | 599 / 0.167 |
| sky panorama composite | N/A | 40 / 0.044 | N/A | 599 / 0.043 |
| env spec bake | 40 / 1.191 | 40 / 1.170 | 599 / 1.176 | 599 / 1.189 |
| cloud shadow | 600 / 0.160 | 4 / 0.159 | 600 / 0.160 | 4 / 0.160 |
| cloud trace | 600 / 2.181 | 600 / 2.007 | 600 / 2.547 | 600 / 2.042 |
| cloud resolve | 600 / 0.126 | 600 / 0.126 | 600 / 0.130 | 600 / 0.126 |
| fog scatter | 600 / 0.196 | 600 / 0.196 | 600 / 0.192 | 600 / 0.193 |
| fog apply | 600 / 0.750 | 600 / 0.750 | 600 / 0.752 | 600 / 0.750 |

Final-image checks do not assume the optimization is visually free: 35
matched Reference/High/Medium and sun-sweep captures passed independently
on the final D binary. The complete comparison includes RGB8, scene depth,
fogged HDR and the FP16 atmosphere panorama; the headless per-pass GPU
readback and the native editor screenshot are separate artifacts.

**Supplementary 2D modes.** One measured 600-frame GPU sample per side at each resolution after 120 warm-ups; separate from native Present.

| Resolution / cloud mode | A GPU p50 / p95 / p99 | D GPU p50 / p95 / p99 |
|---|---:|---:|
| 1080p static2d | 8.28 / 8.55 / 8.67 | 8.36 / 9.02 / 9.23 |
| 1080p dynamic2d | 9.10 / 10.16 / 10.70 | 8.66 / 9.87 / 10.43 |
| 1440p static2d | 12.67 / 13.73 / 14.17 | 12.72 / 13.43 / 13.71 |
| 1440p dynamic2d | 12.86 / 13.96 / 14.29 | 13.01 / 14.20 / 14.67 |

**Startup is a separate measurement.** First Present with an empty private
app cache and a differently named build path: A about 4.8 s, D 20.83 s
in the first D launch. Repeating from the same absolute executable path
with that version's app cache yielded 4.885 s for A, 7.862 s for the
metadata-texture experiment C and 4.657 s for D. The actual
`target/debug/graphon_app.exe` first presented in 4.763 s with a fresh
private app cache and 4.748 s with the restored cache. Five other D starts
took 4.70-4.81 s. We observed the 20.83 s delay only once, not with
every empty application cache. Pipeline/cache/driver identity and prior
warm-up affect these launch numbers; they do not
measure steady frame time or prove the reason for the cold delay.

**Reverse-order High, fixed camera.** Two adjacent pairs per resolution, actual p95 / p99 GPU ms; adjacent runs used opposite order:

| Resolution / run | A p95 / p99 | D p95 / p99 |
|---|---:|---:|
| 1080p, pair 1 | 10.09 / 10.42 | 11.06 / 13.69 |
| 1080p, pair 2 | 10.21 / 10.86 | 9.90 / 10.38 |
| 1440p, pair 1 | 14.77 / 15.09 | 15.10 / 16.06 |
| 1440p, pair 2 | 15.06 / 15.71 | 15.12 / 15.77 |

**Limitations.** Reference results on this terrain do not imply a universal
improvement. In the first paired run High at 1080p had worse tail latency,
particularly with a fixed camera (10.09 / 10.42 versus 11.06 / 13.69 ms
p95/p99). The reverse-order repeat at 1080p High fixed improved instead (10.21 / 10.86
to 9.90 / 10.38); neither first-run regression nor uniform gain is established.
At 1440p High static was slower on both pairs, by only 0.06 ms on the
repeat; High motion improved there.
Stable 140 presented FPS at 1440p was not achieved. Full-scene
resident VRAM/driver allocations were not measured. The implementation
adds 16 bytes to the existing light buffer and reuses the 1024-square
shadow map, two shutter targets, existing queue, profile and working
resolution; an accurate frame-to-display or input-latency claim would
require a dedicated measurement.

Final verification: 22 targeted CPU tests and 5 Vulkan hardware tests
passed, followed by the separate smoke (149 files). Official Debug
`target/debug/graphon_app.exe` SHA-256:
`55452888d4818913314c557cc8a8107615c836576d72a521d2fbf00b7f17eff8`.
Raw input manifest, timing CSVs, current/previous bitmaps and per-frame
difference metrics are in the cloud performance acceptance archive.


<details>
<summary>Archived B1 experiment and instrumentation details (not the final build)</summary>

#### Historical first implementation (B1; not the final binary)

The following original measurements used a 16-byte extension to the shared
Frame ABI. These are **not measurements of the delivered revision**. The
extension changed unrelated pipeline identifiers and the official editor
repeatedly booted more slowly. A separate exact-cache-key variant C restored
the public ABI, but needed two additional texel loads per shadowed fragment
to read its projection metadata. Final results and acceptance are recorded
separately below.

**Isolated GPU control (Reference).** The Debug renderer submits the same
test-terrain workload without internal pass timers; one identical external
GPU timestamp pair surrounds the entire submitted frame. One matched run
per cell, 120 warm-up frames plus 600 measured, deterministic 1/60 s
simulation steps. The camera moves along the same short path in both
variants; wind keeps moving in the static-camera cases as well. Numbers
below are GPU milliseconds, **not** presented frame intervals or FPS.

| Resolution / camera | Baseline p50 / p95 / p99 | Optimized p50 / p95 / p99 |
|---|---:|---:|
| 1920×1080, fixed | 10.072 / 12.321 / 13.077 | 9.938 / 11.127 / 11.825 |
| 1920×1080, moving | 11.380 / 12.111 / 12.340 | 11.203 / 11.998 / 12.193 |
| 2560×1440, fixed | 15.352 / 16.289 / 17.034 | 15.179 / 15.995 / 16.768 |
| 2560×1440, moving | 16.625 / 17.166 / 17.475 | 16.451 / 17.029 / 17.247 |

This control supports a typical saving of 0.13–0.18 ms on this scene,
not the entire p99 gap seen in some runs with full instrumentation. At
1440p Reference the first instrumented run recorded 600→4 cloud-shadow
dispatches over 600 frames, at about 0.16 ms per dispatched shadow. A
fixed camera had 40 secondary-sky updates, each requiring only one cached
shutter endpoint replacement. During camera translation 599/600 frames
still needed two samples **and** GGX environment filtering (about 1.2 ms
per active bake); this patch does not reuse an incorrectly positioned
panorama.

**Native measurement boundary.** Start PresentMon for the suspended official
editor PID before resuming it. Wait for a new full-resolution photograph
matching the first terrain bookmark, then exclude the photograph and the
next 120 presents before measuring 600. Record first Present and the scene
proof separately using QPC. Merely sleeping after the Win32 window appears
does not align the scene: with empty private application caches both builds
showed a window in about 0.66 s but started presenting at different times.
The early exploratory captures using that sleep are not acceptance data.
The native scene uses wall-clock wind; only the offscreen captures freeze
the sample times exactly. Submit cadence, displayed cadence and GPU
timestamp duration are separate metrics.

##### Historical B1: broader instrumented repeats

**Full GPU frame, with per-pass timestamps enabled.** Median of three within-run p50/p95/p99 values (ms), each with 120 warm-up frames and 600 measured. Each A/B pair uses identical camera, simulation time, scene, settings and quality. Internal stage coverage differs across builds; the external GPU frame bracket is identical.

| Resolution / budget / camera | Baseline p50 / p95 / p99 | Optimized p50 / p95 / p99 |
|---|---:|---:|
| 1080p Reference, static | 10.78 / 11.86 / 12.49 | 10.64 / 11.54 / 12.27 |
| 1080p Reference, motion | 12.46 / 13.42 / 14.11 | 11.94 / 12.43 / 12.68 |
| 1080p High, static | 9.61 / 10.85 / 11.51 | 9.23 / 10.39 / 11.10 |
| 1080p High, motion | 10.63 / 12.22 / 12.73 | 10.90 / 11.54 / 11.79 |
| 1080p Medium, static | 9.09 / 10.14 / 10.75 | 9.25 / 10.29 / 10.93 |
| 1080p Medium, motion | 10.35 / 11.19 / 11.49 | 10.17 / 11.13 / 11.36 |
| 1440p Reference, static | 15.49 / 16.67 / 17.59 | 15.63 / 16.70 / 17.56 |
| 1440p Reference, motion | 17.70 / 18.41 / 18.62 | 17.57 / 18.27 / 18.60 |
| 1440p High, static | 14.18 / 15.21 / 15.92 | 13.96 / 14.94 / 15.58 |
| 1440p High, motion | 15.51 / 16.70 / 17.10 | 15.27 / 16.11 / 16.28 |
| 1440p Medium, static | 13.72 / 14.71 / 15.39 | 13.53 / 14.51 / 15.18 |
| 1440p Medium, motion | 14.94 / 15.65 / 16.06 | 14.79 / 15.71 / 16.04 |

**Official editor, authored Reference, verified scene ready.** Actual OS Present intervals: three runs of 600 per resolution and variant. FPS is the median of the three run means (count/elapsed); the percentiles below are intervals between submissions, not the reciprocals of FPS percentiles.

| Resolution | Baseline mean FPS | Optimized mean FPS | Baseline p50 / p95 / p99 (ms) | Optimized p50 / p95 / p99 (ms) |
|---|---:|---:|---:|---:|
| 1920x1080 | 92.82 | 92.60 | 10.71 / 12.16 / 13.30 | 10.85 / 12.33 / 13.45 |
| 2560x1440 | 63.11 | 63.67 | 15.87 / 17.39 / 18.24 | 15.72 / 17.02 / 17.79 |

The small 1080p change is mixed across runs, not a consistent gain. At 1440p the presented p95/p99 improved by 0.37/0.45 ms, but neither build reached 140 FPS. Displayed cadence remained compositor-quantized (p95 about 13.90/20.84 ms at 1080p/1440p). The 1440p GPUActive p95 was 17.07 → 16.50 ms; it is not presentation latency or input lag. No display drops were recorded in these selected windows.

</details>

### Time-of-day, Moon and stars

- Camera sky, all six realtime reflection-capture faces, the GGX environment and misses routed through `selected_sky_radiance` share the directional model in `celestial_model.wgsl` and `celestial_sky.wgsl`. It sits behind the atmosphere and clouds. Objects and opaque clouds occlude it. The Moon is a projected sphere illuminated from the ephemeris in its local disk basis, including the orientation of the terminator. The sidereal stars are synthetic. Their directional lattice has no longitude seam and filters to a mean density as footprints become unresolved.
- The optical payload is a separate 256-byte uniform range in the existing light buffer; the common `Frame` struct has not grown. Eight square-root-spaced RGB transmittances use the spherical atmosphere's extinction model. The CPU table is cached by observer height and medium, not by clock tick. The volume pass adds the distant light to its clear background before applying the view cloud transmittance; the simplified panorama path uses the panorama's cloud-transmission alpha.
- Manual leaves existing radiance untouched unless an overlay is explicitly supplied. HDRI and authored graph do not acquire a second Sun in automatic mode, nor a Moon/star field unless source overlays are explicitly requested. In automatic mode the specular-lighting cubemaps omit the analytic solar disk because material shading already evaluates that directional light; the Moon remains in those maps because it has no direct light. There is only one direct solar light. The lunar fill is ambient, with no second CSM. The direct automatic solar term/CSM is gated below the horizon without disabling point or spot shadows; the physical atmosphere retains its incident top-of-atmosphere light for twilight.
- Camera/probe optics use the exact clock state. All six faces of *one* realtime probe use one immutable snapshot; rolling probes may differ in age. Existing captures remain usable across smooth ticks and are invalidated at seeks/configuration cuts. GGX uses coarsened direction/energy (1/256 per component) and apparent angular radius (0.0001 rad) keys. Physical sky/aerial LUTs and the base atmospheric panorama use quantized Sun direction (1/1024 per component before normalization) and energy (1/256); the visible disk is composed **after** the panorama. Existing cloud/aurora refresh schedules continue to apply. Path-trace accumulation remains conservative on animated lighting.
- Automatic Ambient Cube GI keeps its generation across small steps. It refreshes on a source change, a clock discontinuity, or a change in the Sun direction, RGB energy or sky/ground ambient rounded to 1/16 per component. This lets converged probes follow the day. Both integrators use the same optics binding at group 0, binding 96.
- An APV bake freezes the submitted atmosphere/graph panorama (or selected HDRI) and its matching celestial optics before the background worker starts. Diffuse SH samples the diffuse sky and stars, not an extra direct Sun/Moon disk. The `.gepv` storage format is unchanged; already baked probes do not automatically rebake during day/night.

## Manual weather

Weather blends authored cloud coverage, density and wind during extraction. Integrated displacement drives moving clouds. Small weather changes reproject history while abrupt edits invalidate it. [Weather](WEATHER.md)
