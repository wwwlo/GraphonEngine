# Water P0

The existing glass-domain material is retained. The changes do not introduce a water-specific renderer, hard-coded asset routing, or new GPU bindings.

- The screen-probe and fixed-glass paths use the same side-aware refraction helper. The surface winding identifies the incident medium; the normal is oriented against the incident ray. Exact dielectric Fresnel returns unity at total internal reflection. The water graph uses this Fresnel and disables the above-water planar capture on backfaces.
- The depth-aware UV node rejects out-of-screen coordinates and shifted bilinear footprints containing nearer opaque geometry. Its fallback is the original pixel UV. The selected UV is shared by the color and optical-depth computations.
- The transmission and one-tap samples are independently attenuated by Beer–Lambert RGB transmittance, exp(-absorption * length). Distances are reconstructed in view space and bounded by optical_max_distance. A miss or sky sample uses the bound. The internal reflection path is attenuated when exiting, and the camera-side underwater path attenuates the mixed result. WATER_DEEP is the medium-color approximation, not an extinction coefficient.
- Shore DepthFade is connected to the existing alpha parameter on the front side. The default material alpha is now 1.0 (coverage, not a second optical transparency term). The backface is fully composited to prevent unattenuated background leakage at total internal reflection.
- Absorption, optical_max_distance and shore_fade_distance are graph parameters; existing color and roughness overrides remain in place.

## Scope and limitations

This is an interface and screen-space approximation, not volumetric water ray tracing. The camera-side model assumes a continuous medium to the water surface. SSR can miss off-screen or occluded geometry. Roughness mip filtering and overlapping transparent materials remain existing limitations. No changes were made to water_lod or Water_boloto, which are separate PBR materials.

## Verification

- cargo test --locked -p graphon_render --lib
- cargo test --locked -p graphon_render --lib water_p0_gpu -- --ignored --nocapture

The GPU regression compiles the actual generated water graph pipeline and executes the production optical WGSL helpers against a controlled depth buffer, with numerical checks for both interface sides, TIR, foreground rejection, off-screen fallback, and attenuation.

## Editor-driven water and Glass settings

- Material Inspector: the built-in IOR is shared by Fresnel and refraction; the shipped water material sets it to 1.33. Wave frequencies, amplitudes, velocities and ripple controls are ordinary graph parameters. Planar reflection roughness uses material roughness.
- Glass graph settings: depth comparison, optional depth writes, independent reflection/refraction miss colors and sky fallback, ray refinement steps, depth-validation bias and optical diagnostics. Hit and distance outputs on ScreenProbe expose the actual trace; a miss has distance -1. Diagnostic modes show the first executed probe of the chosen type.
- GlassTransmission, GlassCameraTransmittance and GlassReflectionTransmittance specify optical paths by node type. Existing graphs using the legacy GlassTransmittance node remain supported.
- Material Glass Depth participation defaults to enabled for old assets. It is independent of the graph's forward ZWrite setting. Forward ZWrite uses a separate writable depth attachment copied from opaque depth, preserving a read-only opaque depth source for optical sampling. The global Glass Depth switch is persisted.
- Project settings select the default material for the Water Surface creation command by asset reference. Missing or invalid references produce a warning instead of silently assigning a different material.

The renderer still has a single global planar capture. Multiple independent capture planes require additional capture resources and scheduling; they are not implemented by these changes.

## Required follow-up: Multiple Planar Reflections

**Status: required, not implemented.** Replace the single global planar capture with support for multiple independent reflection planes in the same scene.

- Define reflection planes as scene components with independent transforms, resolution, visibility and update settings.
- Assign independent mirrored cameras, clipping planes and GPU color/depth resources (or array layers) to active captures.
- Schedule captures within a configurable frame budget and bind the appropriate reflection to each material/Shader Graph instance without hard-coded object IDs.
- Preserve roughness mip filtering, SSR fallback and feedback-loop protection; support resize and resource lifetime management.
- Expose plane assignment and capture settings in the editor and persist them in scene/project assets.

Acceptance criteria: at least two differently positioned or oriented reflective surfaces render their own correct reflections simultaneously, without cross-sampling, GPU validation errors or regressions in the existing single-plane path. Verify with automated tests and a GPU smoke scene.
