# Texture Sampling

The `textureSample` family, sampler states, formats, and the coordinate conventions that decide whether your images land upright. Mostly porting-proofing — most bugs here are convention bugs, not math bugs.

## Use cases

- Any image/lookup/normal-map work
- Data textures (LUTs, baked noise, simulated state)
- Reading render targets in post passes

## Core idea

Textures and samplers are separate bindings. Pick the sample function by *context* (derivatives available or not), and the sampler by *filtering need*. Coordinates: `uv` in [0,1], origin **top-left** (y down) — matching the framebuffer origin exactly.

## Implementation — the sample function decision tree

```wgsl
// Fragment stage, uniform control flow:
let c1 = textureSample(tex, smp, uv);                  // implicit derivatives → mip selection

// Anywhere else (compute, vertex, inside branches): explicit level
let c2 = textureSampleLevel(tex, smp, uv, 0.0);        // level 0 = sharpest

// Non-uniform control flow in the FRAGMENT stage (inside an if on a varying value):
let c3 = textureSampleLevel(tex, smp, uv, 0.0);        // ← textureSample is a VALIDATION ERROR here
// or supply your own derivatives:
let dp = dpdx(uv); let dn = dpdy(uv);
let c4 = textureSampleGrad(tex, smp, uv, dp, dn);      // also THE fix for tiled-uv seams

// Bias (sharpen/soften around the auto level) — fragment only:
let c5 = textureSampleBias(tex, smp, uv, -0.5);        // ADJUST: −1..1

// Texel-exact reads (no sampler, no filtering, OOB → zero):
let c6 = textureLoad(tex, vec2i(px), 0);               // coords i32 or u32, level i32

// Single-channel gathers (basis for custom filters):
let g = textureGather(tex, smp, uv);                   // vec4: r of the 4 neighbors

// Depth maps with comparison (PCF hardware filtering):
let sh = textureSampleCompare(depthTex, cmpSmp, uv, ref);
let sh2 = textureSampleCompareLevel(depthTex, cmpSmp, uv, ref);   // non-uniform-flow-safe
```

The sampler (created JS/Rust side) controls filtering and wrap:

| Need | Sampler settings |
|---|---|
| Crisp pixels | `magFilter/minFilter: 'nearest'` |
| Smooth | `'linear'`, `mipmapFilter: 'linear'` (trilinear) |
| Tiling patterns | `addressModeU/V: 'repeat'` |
| Mirrored tiling | `'mirror-repeat'` |
| Skyboxes, clamped UI | `'clamp-to-edge'` (the default) |
| Blurry minified detail | `anisotropy: 8` (query `maxAnisotropy` first) |

## Coordinates and orientation

- `uv = pos.xy * U.resolution.zw` (harness Screen block) is y-down, which matches texture origin — so render-target feedback and post chains need **no flips anywhere**.
- Photos decoded via `copyExternalImageToTexture({ flipY: true })` appear upright when sampled with y-down uv (see the [harness](../reference/webgpu-harness.md) add-on).
- ShaderToy ports that mix `fragCoord`-derived y-up uv with textures flip images — pick one orientation per shader and set `flipY` accordingly.

## Formats and channel behavior

- `rgba8unorm` — default image format; shader sees [0,1].
- `rgba8unorm-srgb` (and `bgra8unorm-srgb`) — hardware converts to **linear** on sample and back on write. Sample a photo as srgb so lighting math runs in linear space; do NOT gamma-correct again in-shader.
- `rgba16float` / `rgba32float` — HDR intermediates, simulation state; filterable (16f) by default, 32f needs `float32-filterable` for linear sampling.
- `texture_2d<i32>`/`<u32>` — integer data: **no sampler filtering**; read with `textureLoad`.
- `texture_depth_2d` — either `textureLoad` (raw depth) or `sampler_comparison` (PCF) — see [shadow-techniques](shadow-techniques.md).

## Full template

A post-style pass: sample the previous frame (feedback harness from [multipass-buffer](multipass-buffer.md)) with the whole family, so each variant's behavior is visible:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var srcTex : texture_2d<f32>;
@group(0) @binding(2) var smp : sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let uv     = fragPx * U.resolution.zw;

    // zoom toward the mouse to see mip/AA behavior
    let m = U.mouse.xy * U.resolution.zw;
    let zoom = clamp(1.0 + 0.6 * U.mouse.w, 1.0, 8.0);
    let suv = (uv - m) / zoom + m;

    let region = floor(suv.x * 3.0);                     // 3 vertical strips, 3 methods
    var col: vec3f;
    if (region < 1.0) {
        col = textureSample(srcTex, smp, suv).rgb;       // trilinear implicit
    } else if (region < 2.0) {
        col = textureSampleLevel(srcTex, smp, suv, 0.0).rgb;   // sharpest mip
    } else {
        col = textureSampleBias(srcTex, smp, suv, -1.0).rgb;   // biased sharper
    }

    // strip separators
    let sep = abs(fract(suv.x * 3.0) - 0.5);
    col = mix(col, vec3f(0.0), smoothstep(0.497, 0.5, sep));
    return vec4f(col, 1.0);
}
```

## Variants

- **Packed data textures**: encode 2 values in `rgba8unorm` (pack/unpack via `pack2x16unorm` or manual `f32/255` math) when bandwidth-bound.
- **Manual bilinear** (integer textures, special filters): 4 × `textureLoad` + `mix` — full control, ~15 ALU.
- **Mip generation**: render pass per level sampling level−1, or `commandEncoder.generateMipmaps` (builtin for filterable formats) — note it's often slower than a manual blur chain.
- **Texture arrays**: `texture_2d_array<f32>` + layer index — atlas-free tile sets, no uv bleeding.

## Performance

- `textureSample` ≈ 1 cache-line access; the cache-friendly patterns: sample locality ( neighboring pixels → same texels), mip use (don't sample level 0 of huge textures minified).
- 32-bit float sampling without the filterable feature forces nearest — silent quality loss; check the feature or use 16f.
- Every redundant sampler state change is free (samplers are bindings, not pipeline state).

## Combine with

- [texture-mapping-advanced](texture-mapping-advanced.md) — triplanar/parallax on top of these primitives
- [multipass-buffer](multipass-buffer.md) — sampling render targets
- [shadow-techniques](shadow-techniques.md) — the comparison-sampler branch in depth
- [procedural-noise](procedural-noise.md) — baked noise textures vs runtime noise
