# Water P0

The existing glass-domain material is retained. The changes do not introduce a water-specific renderer, hard-coded asset routing, or new GPU bindings.

- The screen-probe and fixed-glass paths use the same side-aware refraction helper. The surface winding identifies the incident medium; the normal is oriented against the incident ray. Exact dielectric Fresnel returns unity at total internal reflection. The water graph uses this Fresnel and disables the above-water planar capture on backfaces.
- The depth-aware UV node rejects out-of-screen coordinates and shifted bilinear footprints containing nearer opaque geometry. Its fallback is the original pixel UV. The selected UV is shared by the color and optical-depth computations.
- The transmission and one-tap samples are independently attenuated by Beer–Lambert RGB transmittance, exp(-absorption * length). Distances are reconstructed in view space and bounded by optical_max_distance. A miss or sky sample uses the bound. The internal reflection path is attenuated when exiting, and the camera-side underwater path attenuates the mixed result. WATER_DEEP is the medium-color approximation, not an extinction coefficient.
- Shore DepthFade is connected to the existing alpha parameter on the front side. The graph default alpha is 1.0 (coverage, not a second optical transparency term). The master project's shipped `water.gmat` keeps its authored alpha override 0.9 and `distort_mix=0.5`, `distort_strength=0.01`; only IOR is set explicitly to 1.33. The backface is fully composited to prevent unattenuated background leakage at total internal reflection.
- Absorption, optical_max_distance and shore_fade_distance are graph parameters; existing color and roughness overrides remain in place.

## Scope and limitations

This is an interface and screen-space approximation, not volumetric water ray tracing. The camera-side model assumes a continuous medium to the water surface. SSR can miss off-screen or occluded geometry. Roughness mip filtering and screen-space visibility remain limitations. The modern master Hybrid Layered Refraction path stays available for compatible graphs; incompatible depth state selects Sorted for the frame. No changes were made to water_lod or Water_boloto, which are separate PBR materials.

## Verification

- cargo test --locked -p graphon_render --lib
- cargo test --locked -p graphon_render --lib water_p0_gpu -- --ignored --nocapture

The GPU regression compiles the actual generated water graph pipeline and executes the production optical WGSL helpers against a controlled depth buffer, with numerical checks for both interface sides, TIR, foreground rejection, off-screen fallback, and attenuation.

## Editor-driven water and Glass settings

- Material Inspector: the built-in IOR is shared by Fresnel and refraction; the shipped water material sets it to 1.33. Wave frequencies, amplitudes, velocities and ripple controls are ordinary graph parameters. Planar reflection roughness uses material roughness.
- Glass graph settings: depth comparison, optional depth writes, independent reflection/refraction miss colors and sky fallback, ray refinement steps, depth-validation bias and optical diagnostics. Hit and distance outputs on ScreenProbe expose the actual trace; a miss has distance -1. Diagnostic modes show the first executed probe of the chosen type.
- GlassTransmission, GlassCameraTransmittance and GlassReflectionTransmittance specify optical paths by node type. Existing graphs using the legacy GlassTransmittance node remain supported.
- Material Glass Depth participation defaults to enabled for old assets. It is independent of the graph's forward ZWrite setting. Forward ZWrite uses separate, lazily allocated color and motion replay depth attachments copied from opaque depth, preserving a read-only opaque depth source for optical sampling. Both replays use identical draw order and depth state. Nonstandard depth comparison / ZWrite disables Hybrid/OIT for the frame and uses Sorted, rather than relying on object-center order inside a K-buffer collection. The global Glass Depth switch is persisted.
- Project settings select the default material for the Water Surface creation command by asset reference. Missing or invalid references produce a warning instead of silently assigning a different material.

Water P0 originally had a single global planar capture. Planar Reflection P1 adds independent scene planes and material bindings; see [Planar Reflection P1](PLANAR_REFLECTION_P1.md) for current limits.

## Required follow-up: Multiple Planar Reflections

**Status: P1 implemented with bounded slots.** See [Planar Reflection P1](PLANAR_REFLECTION_P1.md). The following original requirements describe the broader follow-up scope.

- Define reflection planes as scene components with independent transforms, resolution, visibility and update settings.
- Assign independent mirrored cameras, clipping planes and GPU color/depth resources (or array layers) to active captures.
- Schedule captures within a configurable frame budget and bind the appropriate reflection to each material/Shader Graph instance without hard-coded object IDs.
- Preserve roughness mip filtering, SSR fallback and feedback-loop protection; support resize and resource lifetime management.
- Expose plane assignment and capture settings in the editor and persist them in scene/project assets.

Acceptance criteria: at least two differently positioned or oriented reflective surfaces render their own correct reflections simultaneously, without cross-sampling, GPU validation errors or regressions in the existing single-plane path. Verify with automated tests and a GPU smoke scene.

## Integration into master (28.12.2026)

All four commits from `fix/water-p0` (`b33d7a7a`) were integrated over
`8cf4f18e`. Typed resource descriptors, node-only authoring, selected sky
and the current Hybrid/Sorted renderer remain intact. ScreenProbe color
retains the rear-composited fallback; outputs **Hit** and **Distance**
report the actual raw opaque trace (miss 0 / -1), not that fallback.
The depth-aware bilinear guard operates at the base level; it is not a
conservative optical-depth pyramid for roughness-filtered higher mips.

Windows Debug acceptance:

- App library suite: 2322 passed, 0 failed, 36 ignored (one Release-build
  test intentionally filtered). Real dock/float layouts at 100% and 200%
  cover IOR, Glass Depth, Glass graph optics and Water material picker.
- Renderer library suite: 1218 passed, 0 failed, 148 ignored, including
  generated Glass golden and full repository `.gsg` WGSL round-trip.
- RTX 4070 Ti / Vulkan 581.80: 9/9 hardware tests on the final renderer
  (`22CCC0668F7A4C475B44E99F3CCEE956A2E8AE20248AC7820D43BE01C9F74DC9`).
  42 numerical optical readbacks and generated native typed pipeline;
  K4/K8 overflow uses same-frame Sorted fallback, K4 HDR/velocity/depth
  matched 163840 bytes; transparent rear stripe shifts 82 px, max RGB
  difference Hybrid vs Sorted 0 on the fixture. The strengthened ZWrite
  test compares equal-center objects, exact ordering, center HDR,
  color/motion depth and untouched opaque depth. The default path does
  not allocate the two extra D32F targets. Active ZWrite adds 8 B/pixel
  (28.125 MiB at 2560×1440), not a claim about whole-scene VRAM or FPS.

Raw logs and screenshots: local QA archive `water-p0-merge`. The source
`test_terrain.ges`, its `.meta` and profiler history were not modified.

Native `test_terrain` smoke: same saved camera 2, 1280×720, Auto
transparency + SSRTGI YCoCg, two valid renderer photos per version and
both native processes exit 0. Final Debug executable SHA256
`BD9C3F48B245FBDAC2AB541D3DA18A2727885EA084BB23F2C25DABFAB9B5BF93`.
The final near-water patch is more transparent with green-blue
attenuation; the existing parallel/patchy shoreline bands still occur
on the left. No obvious black squares in the two final photos, but
independent wave/cloud animation times preclude frame-locked pixel
parity or a blanket artifact-removal claim. Original scene and meta
hashes match the baseline exactly. See `camera2-water-p0-compare.png`
and `camera2-final.json` in the QA archive.
