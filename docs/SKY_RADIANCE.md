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
At zero intensity the sky is dark. No clock or ephemeris is implicit.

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
