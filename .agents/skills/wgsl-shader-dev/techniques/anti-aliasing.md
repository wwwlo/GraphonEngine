# Anti-Aliasing

Edges are where renders look cheap. Four tiers: analytic (free, exact), post-process FXAA (cheap, approximate), supersampling (exact, ×N cost), temporal (the modern default — needs multipass).

## Use cases

- 2D SDF art: analytic AA is built in (`fill()` in [sdf-2d](sdf-2d.md))
- Post passes on any final image: FXAA
- Ray-marched/analytic 3D: supersample or temporal
- Rasterized geometry: MSAA (hardware)

## Core idea

Aliasing = sampling a signal with discontinuities below the pixel rate. Fix it by (a) making the coverage smooth *inside* the pixel — analytic; (b) averaging neighbors — FXAA; (c) averaging multiple samples — SSAA/MSAA; (d) averaging across frames — TAA.

## Implementation

**1. Analytic (2D SDFs) — always do this first:**

```wgsl
fn fill(d: f32) -> f32 {
    let aa = fwidth(d);                          // one pixel in distance units — fragment only
    return 1.0 - smoothstep(-aa, aa, d);
}
```

**2. FXAA (post pass)** — luminance-based edge detection + directional blur:

```wgsl
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var sceneTex : texture_2d<f32>;
@group(0) @binding(2) var smp : sampler;

fn lum(c: vec3f) -> f32 { return dot(c, vec3f(0.299, 0.587, 0.114)); }

fn fxaa(uv: vec2f, texel: vec2f) -> vec3f {
    let lM = lum(textureSampleLevel(sceneTex, smp, uv, 0.0).rgb);
    let lNW = lum(textureSampleLevel(sceneTex, smp, uv + vec2f(-1.0, -1.0) * texel, 0.0).rgb);
    let lNE = lum(textureSampleLevel(sceneTex, smp, uv + vec2f( 1.0, -1.0) * texel, 0.0).rgb);
    let lSW = lum(textureSampleLevel(sceneTex, smp, uv + vec2f(-1.0,  1.0) * texel, 0.0).rgb);
    let lSE = lum(textureSampleLevel(sceneTex, smp, uv + vec2f( 1.0,  1.0) * texel, 0.0).rgb);

    let lMin = min(lM, min(min(lNW, lNE), min(lSW, lSE)));
    let lMax = max(lM, max(max(lNW, lNE), max(lSW, lSE)));
    let range = lMax - lMin;
    if (range < 0.06 * lMax + 0.02) {            // flat area → skip (ADJUST thresholds)
        return textureSampleLevel(sceneTex, smp, uv, 0.0).rgb;
    }

    // edge direction (perpendicular to the luma gradient)
    var d = normalize(vec2f(-((lNW + lNE) - (lSW + lSE)), ((lNW + lSW) - (lNE + lSE))));

    // blend along the edge, further if the edge contrast continues
    let forward = textureSampleLevel(sceneTex, smp, uv + d * texel * 0.5, 0.0).rgb;
    let back    = textureSampleLevel(sceneTex, smp, uv - d * texel * 0.5, 0.0).rgb;
    let farF = textureSampleLevel(sceneTex, smp, uv + d * texel * 1.5, 0.0).rgb;
    let farB = textureSampleLevel(sceneTex, smp, uv - d * texel * 1.5, 0.0).rgb;

    var avg = 0.5 * (forward + back);
    let contrastF = abs(lum(forward) - lM);
    let contrastB = abs(lum(back) - lM);
    if (contrastF < contrastB) { avg = 0.5 * (farB + back); }
    else                       { avg = 0.5 * (farF + forward); }

    // blend by edge strength
    let strength = clamp(range / lMax, 0.0, 1.0);
    let center = textureSampleLevel(sceneTex, smp, uv, 0.0).rgb;
    return mix(center, avg, strength * 0.9);     // ADJUST: 0.9 = amount
}
```

**3. Supersampling (2×2)** — render at 2× resolution and box-downsample in the composite pass (9–16 taps on the scene texture at half-texel offsets), or simply size the canvas ×2 via the harness's `dpr` cap. Exact, 4× cost, zero artifacts.

**4. MSAA (raster pipelines)** — hardware, only for geometry edges (not shader aliases like specular sparkle):

```js
const msaaTex = device.createTexture({ size: [W, H], sampleCount: 4, format,
    usage: GPUTextureUsage.RENDER_ATTACHMENT });
// render pass targets msaaTex with resolveTarget = canvasView; sampleCount: 4 on the pipeline
```

## Full template

FXAA as a complete composite pass (bind to the output of any scene pass):

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var sceneTex : texture_2d<f32>;
@group(0) @binding(2) var smp : sampler;

fn lum(c: vec3f) -> f32 { return dot(c, vec3f(0.299, 0.587, 0.114)); }

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let uv = pos.xy * U.resolution.zw;
    let texel = U.resolution.zw;                 // 1/resolution

    let center = textureSampleLevel(sceneTex, smp, uv, 0.0).rgb;
    let lM  = lum(center);
    let lNW = lum(textureSampleLevel(sceneTex, smp, uv + vec2f(-1.0, -1.0) * texel, 0.0).rgb);
    let lNE = lum(textureSampleLevel(sceneTex, smp, uv + vec2f( 1.0, -1.0) * texel, 0.0).rgb);
    let lSW = lum(textureSampleLevel(sceneTex, smp, uv + vec2f(-1.0,  1.0) * texel, 0.0).rgb);
    let lSE = lum(textureSampleLevel(sceneTex, smp, uv + vec2f( 1.0,  1.0) * texel, 0.0).rgb);

    let lMin = min(lM, min(min(lNW, lNE), min(lSW, lSE)));
    let lMax = max(lM, max(max(lNW, lNE), max(lSW, lSE)));
    let range = lMax - lMin;
    if (range < 0.06 * lMax + 0.02) { return vec4f(center, 1.0); }     // flat — done

    // edge direction (perpendicular to the luma gradient)
    var d = normalize(vec2f(-((lNW + lNE) - (lSW + lSE)), ((lNW + lSW) - (lNE + lSE))));

    let f1 = textureSampleLevel(sceneTex, smp, uv + d * texel * 0.5, 0.0).rgb;
    let b1 = textureSampleLevel(sceneTex, smp, uv - d * texel * 0.5, 0.0).rgb;
    let f2 = textureSampleLevel(sceneTex, smp, uv + d * texel * 1.5, 0.0).rgb;
    let b2 = textureSampleLevel(sceneTex, smp, uv - d * texel * 1.5, 0.0).rgb;

    var avg = 0.5 * (f1 + b1);
    if (abs(lum(f1) - lM) < abs(lum(b1) - lM)) { avg = 0.5 * (f2 + f1); }
    else                                       { avg = 0.5 * (b2 + b1); }

    let strength = clamp(range / max(lMax, 0.01), 0.0, 1.0);
    return vec4f(mix(center, avg, strength * 0.9), 1.0);   // ADJUST: amount 0.75–1.0
}
```

## Temporal AA (TAA) — the 4th tier, sketched

Jitter the camera sub-pixel per frame (harness: add `jitter: vec2f` to uniforms), reproject last frame's history with motion vectors, blend 1:9. Needs depth + previous camera matrices — engine machinery, see [multipass-buffer](multipass-buffer.md) for the ping-pong and [wgpu-rust](../reference/wgpu-rust.md) for the matrices. In shader-art contexts, plain accumulation (no reprojection, static camera) is 90% of the value — see [path-tracing-gi](path-tracing-gi.md).

## Variants

- **Ray-marched edges specifically**: track the minimum SDF distance along the ray; `edgeFactor = smoothstep(0, px, minDist)` gives screen-door-free silhouettes — cheaper than supersampling, better than FXAA for procedural edges.
- **AA in the volumetrics**: jittered-step noise is temporal AA's job — accumulate ([volumetric-rendering](volumetric-rendering.md)).
- **Don't AA what isn't aliased**: FXAA on text/UI smears glyphs — mask them out.

## Performance

- Analytic: free. FXAA: ~9 fetches, one pass. SSAA 2×2: 4× everything. MSAA: hardware, near-free for geometry, not for shader aliases.
- Order of preference for a fresh project: analytic where possible → MSAA for raster geometry → FXAA as the catch-all last pass → TAA when you already have motion vectors.

## Combine with

- [sdf-2d](sdf-2d.md) — the analytic tier
- [post-processing](post-processing.md) — FXAA runs before grading, after tonemap
- [multipass-buffer](multipass-buffer.md) — the two-pass harness both FXAA and TAA need
