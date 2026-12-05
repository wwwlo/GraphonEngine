# Shadow Techniques

Shadows three ways, by data source: distance-field marching (procedural scenes, soft for free), depth shadow maps with hardware PCF (raster scenes), and the 2D special case.

## Use cases

- Sun shadows in ray-marched scenes — no extra infrastructure
- Raster pipelines with a depth pre-pass — shadow maps + PCF
- 2D scenes/flat art — soft occlusion from SDFs

## Core idea

A point is shadowed if anything solid blocks the segment to the light. Marching gives you *distance to the nearest occluder along the segment* every step — which is not just visibility but penumbra width. Shadow maps give visibility as a depth comparison; PCF averages neighboring comparisons.

## Implementation — SDF shadows (procedural scenes)

```wgsl
// Hard shadow: is the segment to the light clear?
fn hardShadow(ro: vec3f, rd: vec3f) -> f32 {
    var res = 1.0;
    var t = 0.02;
    for (var i = 0; i < 32; i++) {
        let h = map(ro + rd * t);
        if (h < 0.001) { return 0.0; }                 // occluded
        t += h;
        if (t > 12.0) { break; }                       // ADJUST: light distance
    }
    return 1.0;
}

// Soft shadow: res < 1 in the penumbra, width ∝ k. THE classic iq trick.
fn softShadow(ro: vec3f, rd: vec3f, k: f32) -> f32 {   // ADJUST: k = 4 (wide) .. 32 (crisp)
    var res = 1.0;
    var t = 0.02;
    for (var i = 0; i < 32; i++) {
        let h = map(ro + rd * t);
        res = min(res, k * h / t);                     // closest approach so far → penumbra
        t += clamp(h, 0.02, 0.4);                      // step = h clamped: don't trust near-hits
        if (res < 0.005 || t > 12.0) { break; }
    }
    return clamp(res, 0.0, 1.0);
}
```

Usage, in the shading block of any template from [ray-marching](ray-marching.md):

```wgsl
let sh = softShadow(pos + n * 0.01, sunDir, 12.0);
let dif = clamp(dot(n, sunDir), 0.0, 1.0) * sh;
```

The normal offset (`+ n * 0.01`) prevents self-shadowing at the hit point; scale it with your hit epsilon.

## Implementation — shadow maps with hardware PCF

Requires a depth texture bound with a `sampler_comparison` — WebGPU's built-in percentage-closer filtering:

```wgsl
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var shadowMap : texture_depth_2d;
@group(0) @binding(2) var shadowSmp : sampler_comparison;

struct Camera {                     // vec4-packed; produced on the CPU
    lightViewProj: mat4x4f,
    invViewProj:   mat4x4f,
    lightSize_uv:  vec4f,           // xy = shadow map size in px, zw = 1/size
}
@group(0) @binding(3) var<uniform> cam : Camera;

fn shadowFactor(worldPos: vec3f, n: vec3f, sunDir: vec3f) -> f32 {
    // project world → light clip space (light camera looks down its +z, WebGPU depth [0,1])
    let clip = cam.lightViewProj * vec4f(worldPos + n * 0.03, 1.0);   // normal-offset bias
    let ndc  = clip.xyz / clip.w;
    let uv   = vec2f(0.5 * ndc.x + 0.5, 0.5 - 0.5 * ndc.y);           // y flip: NDC y-down → texture uv
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || ndc.z > 1.0) { return 1.0; }

    let bias = 0.0015;                                // ADJUST: slope-scaled better: bias ∝ (1-NdotL)
    let depthRef = ndc.z - bias;
    // hardware 3×3 PCF (sampler_comparison + comparison settings):
    return textureSampleCompareLevel(shadowMap, shadowSmp, uv, depthRef);
}
```

Notes on the two non-obvious lines:

- `textureSampleCompareLevel` (explicit level 0) is the **non-derivative** variant — safe anywhere, including non-uniform control flow; `textureSampleCompare` is the fragment-only implicit-derivative version. Shadow terms usually land inside lighting branches, so the `…Level` form avoids uniformity errors.
- The uv y-flip: NDC y is down in WebGPU, texture v is down too, but the projection matrix assumes GL-style up — deriving `uv.y = 0.5 - 0.5*ndc.y` keeps the CPU-side matrix free of sign hacks. Pick one convention and keep it consistent with how the light matrix was built.

## 2D soft shadows

Occlusion of a light by 2D SDF shapes — march toward the light in 2D:

```wgsl
fn softShadow2d(p: vec2f, lightPos: vec2f, k: f32) -> f32 {
    let l = lightPos - p;
    let dist = length(l);
    let rd = l / dist;
    var res = 1.0;
    var t = 0.05;
    for (var i = 0; i < 48; i++) {
        let h = scene2d(p + rd * t);              // your 2D SDF (sdf-2d.md)
        res = min(res, k * h / t);
        t += clamp(h, 0.05, 0.5);
        if (res < 0.01 || t > dist) { break; }
    }
    return clamp(res, 0.0, 1.0);
}
```

## Variants

- **Cascaded shadow maps** for large scenes: several light cameras at different ranges, blend at boundaries — the machinery lives engine-side; see [wgpu-rust.md](../reference/wgpu-rust.md). In pure shader-art scenes, max distance ≤ 30 makes one map enough.
- **Contact-hardening shadows**: vary `k` with the occluder distance estimate (`k ∝ t`) so nearby contact shadows stay crisp while far shadows blur.
- **Colored/translucent shadows**: store an rgba "transmittance" target instead of depth; multiply light color by it.
- **Shadow acne vs peter-panning**: acne → increase bias/normal-offset; peter-panning (detached shadows) → decrease. Slope-scaled bias `bias = max(0.0015, 0.003 * (1.0 - NdotL))` covers most scenes.

## Performance

- SDF shadow rays are another full march — 24–32 steps is usually enough (they terminate early on occlusion). Budget: primary 96 + shadow 32 ≈ the cost of 1.3 primary rays.
- Shadow-map PCF is one texture fetch (hardware averages the 3×3 or 2×2 tap region) — effectively free compared to manual 9-tap PCF loops from GL days.
- Never compute shadows inside the marching loop — only at the final hit point.

## Combine with

- [ray-marching](ray-marching.md) / [sdf-3d](sdf-3d.md) — the `map()` behind SDF shadows
- [lighting-model](lighting-model.md) — `dif` × `shadow` composition
- [ambient-occlusion](ambient-occlusion.md) — AO handles the soft ambient occlusion shadows don't
- [normal-estimation](normal-estimation.md) — the `n` in the bias offset
