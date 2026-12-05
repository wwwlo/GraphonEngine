---
name: wgsl-shader-dev
description: 37 компактных гайдов по шейдерным техникам на WGSL (ray marching, SDF, шум, освещение, объёмный рендер, compute-симуляции, пост-обработка) плюс справочник по языку WGSL, словарь GLSL→WGSL, таблицы выравнивания буферов и готовый HTML-харнесс с fullscreen-квадом. Применять при написании, портировании, оптимизации и отладке WGSL/WebGPU/wgpu шейдеров, compute-шейдеров, при портах с GLSL/Shadertoy — «напиши шейдер», «wgsl», «WebGPU», «шейдеры», «перепиши с GLSL».
---

# WGSL Shader Development

WebGPU Shading Language analog of the classic "shader-dev" skill: 37 technique guides rewritten for WGSL (not mechanically translated), plus reference material GLSL never needed — strict buffer layout, uniformity rules, compute, coordinate conventions.

## How to use this skill

1. Find the goal in the **routing table** below; open the primary technique in `techniques/`.
2. Run it with the harness from [reference/webgpu-harness.md](reference/webgpu-harness.md) — every fragment technique targets that convention (a `Uniforms` struct + a Screen block, both defined once there).
3. Porting GLSL/Shadertoy? Start with [reference/glsl-to-wgsl.md](reference/glsl-to-wgsl.md) + `techniques/wgsl-pitfalls.md`, not with the technique files.
4. Writing compute? [reference/compute.md](reference/compute.md) has the dispatch/ping-pong patterns; the simulation techniques build on it.
5. Technique files follow a fixed shape: Use cases → Core idea → Implementation (WGSL, `// ADJUST:` marks every tunable) → Variants → Performance → Combine with.

## Coordinate conventions (read once, saves hours)

- Framebuffer and texture origin: **top-left, y down**. `@builtin(position)` in the fragment stage is already in those pixels. The harness Screen block derives a y-up `p` for 2D art and raymarching, and a native y-down `uv` for sampling.
- NDC z: **[0, 1]** (near=0, far=1). Any GL-legacy `depth * 2 - 1` remap corrupts world reconstruction. See [reference/wgpu-rust.md](reference/wgpu-rust.md).
- Full rules: [reference/language.md](reference/language.md) § entry points; Shadertoy mapping: [reference/glsl-to-wgsl.md](reference/glsl-to-wgsl.md).

## Routing table

| Goal | Primary technique | Companion |
|---|---|---|
| Organic blobs, soft 3D forms | [sdf-3d](techniques/sdf-3d.md) | [sdf-tricks](techniques/sdf-tricks.md) |
| Hard-edged primitives | [sdf-3d](techniques/sdf-3d.md) | [csg-boolean-operations](techniques/csg-boolean-operations.md) |
| 2D vector art, shapes, lines | [sdf-2d](techniques/sdf-2d.md) | [procedural-2d-pattern](techniques/procedural-2d-pattern.md) |
| Smooth blending / metaballs | [sdf-tricks](techniques/sdf-tricks.md) | [sdf-3d](techniques/sdf-3d.md) |
| Grids, rings, repeated instances | [domain-repetition](techniques/domain-repetition.md) | [sdf-3d](techniques/sdf-3d.md) |
| Flowing organic distortion | [domain-warping](techniques/domain-warping.md) | [procedural-noise](techniques/procedural-noise.md) |
| Full 3D scene from scratch | [ray-marching](techniques/ray-marching.md) | [lighting-model](techniques/lighting-model.md) |
| Analytic mirrors, glass, spheres | [analytic-ray-tracing](techniques/analytic-ray-tracing.md) | [lighting-model](techniques/lighting-model.md) |
| Material shading (specular, PBR-ish) | [lighting-model](techniques/lighting-model.md) | [texture-mapping-advanced](techniques/texture-mapping-advanced.md) |
| Shadows (hard, soft, PCF) | [shadow-techniques](techniques/shadow-techniques.md) | [ray-marching](techniques/ray-marching.md) |
| Contact darkening, cavity | [ambient-occlusion](techniques/ambient-occlusion.md) | [sdf-3d](techniques/sdf-3d.md) |
| Global illumination look | [path-tracing-gi](techniques/path-tracing-gi.md) | [post-processing](techniques/post-processing.md) |
| Fog, god rays, clouds | [volumetric-rendering](techniques/volumetric-rendering.md) | [atmospheric-scattering](techniques/atmospheric-scattering.md) |
| Sky, sunset, atmospheres | [atmospheric-scattering](techniques/atmospheric-scattering.md) | [terrain-rendering](techniques/terrain-rendering.md) |
| Landscapes, mountains | [terrain-rendering](techniques/terrain-rendering.md) | [procedural-noise](techniques/procedural-noise.md) |
| Ocean, waves, lakes | [water-ocean](techniques/water-ocean.md) | [terrain-rendering](techniques/terrain-rendering.md) |
| DOF, motion blur, lenses | [camera-effects](techniques/camera-effects.md) | [post-processing](techniques/post-processing.md) |
| Fire, smoke, fluid look | [fluid-simulation](techniques/fluid-simulation.md) | [volumetric-rendering](techniques/volumetric-rendering.md) |
| Swarms, sparks, boids | [particle-system](techniques/particle-system.md) | [reference/compute](reference/compute.md) |
| Grid evolution, life | [cellular-automata](techniques/cellular-automata.md) | [reference/compute](reference/compute.md) |
| Cloth, ropes, constraints | [simulation-physics](techniques/simulation-physics.md) | [particle-system](techniques/particle-system.md) |
| Feedback, G-buffers, MRT | [multipass-buffer](techniques/multipass-buffer.md) | [post-processing](techniques/post-processing.md) |
| Blocky/voxel worlds | [voxel-rendering](techniques/voxel-rendering.md) | [ray-marching](techniques/ray-marching.md) |
| Noise textures, stars | [procedural-noise](techniques/procedural-noise.md) | [voronoi-cellular-noise](techniques/voronoi-cellular-noise.md) |
| Cells, crystal patches | [voronoi-cellular-noise](techniques/voronoi-cellular-noise.md) | [procedural-noise](techniques/procedural-noise.md) |
| Bricks, tiles, hexes, truchet | [procedural-2d-pattern](techniques/procedural-2d-pattern.md) | [sdf-2d](techniques/sdf-2d.md) |
| Spirals, mandalas, radial | [polar-uv-manipulation](techniques/polar-uv-manipulation.md) | [procedural-2d-pattern](techniques/procedural-2d-pattern.md) |
| Textures sampled right | [texture-sampling](techniques/texture-sampling.md) | [reference/webgpu-harness](reference/webgpu-harness.md) |
| Triplanar, parallax, cube reflections | [texture-mapping-advanced](techniques/texture-mapping-advanced.md) | [texture-sampling](techniques/texture-sampling.md) |
| Mandelbrot, Julia, kaleido-IFS | [fractal-rendering](techniques/fractal-rendering.md) | [color-palette](techniques/color-palette.md) |
| Cinematic grade / tone map | [post-processing](techniques/post-processing.md) | [camera-effects](techniques/camera-effects.md) |
| Clean edges, AA | [anti-aliasing](techniques/anti-aliasing.md) | [post-processing](techniques/post-processing.md) |
| Distinctive color identity | [color-palette](techniques/color-palette.md) | [post-processing](techniques/post-processing.md) |
| Port from GLSL / Shadertoy | [wgsl-pitfalls](techniques/wgsl-pitfalls.md) + [reference/glsl-to-wgsl](reference/glsl-to-wgsl.md) | [reference/webgpu-harness](reference/webgpu-harness.md) |
| Rotations, cameras, transforms | [matrix-transform](techniques/matrix-transform.md) | [ray-marching](techniques/ray-marching.md) |
| Normals from SDF / depth | [normal-estimation](techniques/normal-estimation.md) | [ray-marching](techniques/ray-marching.md) |
| Audio waveforms, visualizers | [sound-synthesis](techniques/sound-synthesis.md) | [polar-uv-manipulation](techniques/polar-uv-manipulation.md) |
| Matrices to bytes, uniforms fail | [reference/buffers-alignment](reference/buffers-alignment.md) | [reference/glsl-to-wgsl](reference/glsl-to-wgsl.md) |

## Top pitfalls (the WGSL/WebGPU-specific ten)

1. **y-down origin.** `@builtin(position)` and every texture origin are top-left. Flip once in the harness Screen block; never sprinkle flips.
2. **NDC z ∈ [0,1].** GL's `depth*2-1` remap breaks world reconstruction (SSAO, SSR, light marching) — [wgpu-rust.md](reference/wgpu-rust.md).
3. **`vec3` alignment is 16** in *both* uniform and storage; **uniform array strides round to 16**. Pack uniforms as `vec4`s — [buffers-alignment.md](reference/buffers-alignment.md).
4. **`textureSample` in divergent control flow is a validation error** (same for `dpdx`/`fwidth`). Use `textureSampleLevel(…, 0.0)` — [language.md](reference/language.md).
5. **`select(falseVal, trueVal, cond)`** — argument order is the reverse of reading `cond ? a : b`.
6. **`%` is the trunc-remainder**, not GLSL `mod`. Negative coordinates diverge.
7. **No implicit conversions** — `f32(i)` everywhere; unsuffixed literals are the only thing that converts freely.
8. **`dpdy` is sign-flipped vs GL** (y-down screen). Normals from derivatives: `cross(dpdy(p), dpdx(p))` or negate — [normal-estimation](techniques/normal-estimation.md).
9. **Integer varyings need `@interpolate(flat)`** or validation fails.
10. **`workgroupBarrier` in non-uniform flow is a validation error** — compute the predicate first, barrier unconditionally — [compute.md](reference/compute.md).

Plus: sin-based hashes (`fract(sin(dot(p,…)))`) vary across GPUs and break at large coordinates — use integer hashes ([procedural-noise](techniques/procedural-noise.md)).

## Performance budget

| Effect | Budget |
|---|---|
| Ray march, soft blobs | ≤ 128 steps, relative hit epsilon |
| Ray march, hard surfaces | ≤ 64 steps + bounding-volume early-out |
| Heightfield terrain | ≤ 200 linear + 6 binary-refine steps |
| FBM | ≤ 6 octaves |
| Volumetrics | ≤ 64 steps, jittered start, half-res + bilateral upsample |
| Path tracing | ≤ 3 bounces, 1–2 spp/frame + temporal accumulation |
| Jacobi pressure solve | ≤ 24 iterations |
| Bloom | ≤ 5 mip levels, half-res chain |
| Compute 2D workgroups | 8×8; product ≤ 64 guaranteed portable |

Prefer `textureSampleLevel(…, 0.0)` in compute; dither before quantizing to 8-bit output ([post-processing](techniques/post-processing.md)).

## Quick recipes

**Photoreal SDF scene** — [ray-marching](techniques/ray-marching.md) → [sdf-3d](techniques/sdf-3d.md) + [sdf-tricks](techniques/sdf-tricks.md) → [lighting-model](techniques/lighting-model.md) + [shadow-techniques](techniques/shadow-techniques.md) + [ambient-occlusion](techniques/ambient-occlusion.md) → [atmospheric-scattering](techniques/atmospheric-scattering.md) (aerial perspective) → [post-processing](techniques/post-processing.md) (ACES + vignette).

**Landscape** — [terrain-rendering](techniques/terrain-rendering.md) (heightfield march) → [procedural-noise](techniques/procedural-noise.md) (fbm + ridged) → [water-ocean](techniques/water-ocean.md) (plane clip) → [atmospheric-scattering](techniques/atmospheric-scattering.md) → [camera-effects](techniques/camera-effects.md).

**Stylized 2D art** — [procedural-2d-pattern](techniques/procedural-2d-pattern.md) / [sdf-2d](techniques/sdf-2d.md) → [domain-warping](techniques/domain-warping.md) → [color-palette](techniques/color-palette.md) → [anti-aliasing](techniques/anti-aliasing.md) (fwidth AA) → grain from [post-processing](techniques/post-processing.md).

**GPU simulation** — [reference/compute](reference/compute.md) → [multipass-buffer](techniques/multipass-buffer.md) → [fluid-simulation](techniques/fluid-simulation.md) or [particle-system](techniques/particle-system.md) → composite with [post-processing](techniques/post-processing.md).

## Debugging table

| What to see | Code |
|---|---|
| Normals | `col = 0.5 + 0.5 * n;` |
| March step heat | `col = heat(f32(i) / 128.0);` (turbo/palette) |
| Hit distance bands | `col = vec3f(fract(t));` |
| UV space | `col = vec3f(uv, 0.0);` — remember y-down! |
| Depth | `col = vec3f(linearize(d, n, f) / f);` |
| Shadow only | `col = vec3f(shadow, 0.0, 0.0);` |
| SDF value bands | `col = vec3f(fract(d * 10.0));` — gradient sanity |
| NaN (sparkle/black regions) | wrap suspect math: `select(suspect, vec3f(1.0, 0.0, 1.0), suspect != suspect)` |
| Compile errors with line numbers | `getCompilationInfo()` in the harness; `push_error_scope` in wgpu |
| Buffer layout wrong | `minBindingSize` validation error → [buffers-alignment](reference/buffers-alignment.md) |
| State inspection (compute) | storage buffer + `mapAsync` readback → console |

## File map

```
SKILL.md                    ← you are here
reference/
  language.md               WGSL crash course (types, uniformity, IO, builtins)
  buffers-alignment.md      uniform/storage layout, the #1 porting bug source
  glsl-to-wgsl.md           Shadertoy/GLSL → WGSL dictionary + porting traps
  compute.md                workgroups, barriers, atomics, ping-pong, dispatch
  webgpu-harness.md         the HTML fullscreen-quad harness + conventions
  wgpu-rust.md              wgpu/Rust integration, depth conventions, glam notes
techniques/                 37 technique files, same names as the routing table
```
