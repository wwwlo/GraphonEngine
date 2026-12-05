# Post-Processing

The composite pass: tone mapping, grading, bloom, vignette, grain, dithering. Everything between "the renderer did math" and "the image looks intentional". Runs on the scene texture via the two-pass harness ([multipass-buffer](multipass-buffer.md)).

## Use cases

- Tone mapping HDR scenes (path tracing, volumetrics, skies)
- The cinematic grade: contrast, saturation, color balance
- Bloom, vignette, grain — the "film" trinity
- Dithering to hide 8-bit banding

## Core idea

One fragment pass sampling the scene texture, applying a chain of cheap operations. Order matters: **bloom → tonemap → grade → vignette/grain → dither**. Tone-map in linear space, then convert to display gamma — unless the target format is `-srgb` (then the hardware does gamma; see [wgpu-rust](../reference/wgpu-rust.md)).

## Implementation — the toolbox

```wgsl
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var sceneTex : texture_2d<f32>;   // rgba16float HDR
@group(0) @binding(2) var smp : sampler;

// ACES filmic (Narkowicz approximation) — input/output linear [0,∞)
fn aces(x: vec3f) -> vec3f {
    const A = 2.51; const B = 0.03; const C = 2.43; const D = 0.59; const E = 0.14;
    return clamp((x * (A * x + B)) / (x * (C * x + D) + E), vec3f(0.0), vec3f(1.0));
}

// Grade: exposure → white balance-ish → contrast → saturation
fn grade(colIn: vec3f, exposure: f32, contrast: f32, saturation: f32) -> vec3f {
    var col = colIn * exposure;
    let luma = dot(col, vec3f(0.2126, 0.7152, 0.0722));
    col = mix(vec3f(luma), col, saturation);
    col = clamp((col - 0.5) * contrast + 0.5, vec3f(0.0), vec3f(4.0));
    return col;
}

// Vignette: radial darkening, smooth
fn vignette(uv: vec2f, strength: f32) -> f32 {
    let d = length((uv - 0.5) * vec2f(1.25, 1.0));     // ADJUST: aspect squeeze
    return 1.0 - smoothstep(0.45, 0.95, d) * strength;
}

// Film grain: hash noise, luminance-dependent (hides in shadows AND highlights)
fn grain(uv: vec2f, frame: f32, amount: f32) -> f32 {
    let n = hash21(uv * U.resolution.xy + frame * 17.0);   // re-seeds per frame → animated
    return (n - 0.5) * amount;
}

// Bayer 4×4 ordered dithering — banding killer before 8-bit output
const BAYER = array<f32, 16>(
    0.0,  8.0,  2.0, 10.0,
    12.0, 4.0, 14.0,  6.0,
    3.0, 11.0,  1.0,  9.0,
    15.0, 7.0, 13.0,  5.0);
fn dither(col: vec3f, px: vec2f) -> vec3f {
    let idx = i32(px.x) % 4 + 4 * (i32(px.y) % 4);
    let d = (BAYER[idx] + 0.5) / 16.0 - 0.5;           // ±1/32 offset
    return col + d / 255.0;
}
```

## Full template

Composite pass: bloom approximation (cheap: single 13-tap tent at an offset mip is the "budget bloom"; real bloom chains live in [multipass-buffer](multipass-buffer.md)), ACES, grade, vignette, grain, dither:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var sceneTex : texture_2d<f32>;
@group(0) @binding(2) var smp : sampler;

fn aces(x: vec3f) -> vec3f {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3f(0.0), vec3f(1.0));
}
fn hash21(p: vec2f) -> f32 {
    let q = vec2u(vec2i(floor(p)));
    return f32(hash_u(q.x ^ hash_u(q.y))) / 4294967296.0;
}
fn hash_u(x: u32) -> u32 {
    var h = x;
    h = h ^ (h >> 16u); h = h * 0x7feb352du;
    h = h ^ (h >> 15u); h = h * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return h;
}
const BAYER = array<f32, 16>(
    0.0,  8.0,  2.0, 10.0,  12.0, 4.0, 14.0,  6.0,
    3.0, 11.0,  1.0,  9.0,  15.0, 7.0, 13.0,  5.0);

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let uv     = fragPx * U.resolution.zw;

    // soft bloom proxy: 5-tap star at 4px offsets, thresholded (real bloom = mip chain)
    var bloom = vec3f(0.0);
    const OFF = array<vec2f, 5>(
        vec2f(0.0, 0.0), vec2f(4.0, 0.0), vec2f(-4.0, 0.0), vec2f(0.0, 4.0), vec2f(0.0, -4.0));
    for (var i = 0; i < 5; i++) {
        let c = textureSampleLevel(sceneTex, smp, uv + OFF[i] * U.resolution.zw, 2.0).rgb;
        bloom += max(c - 1.2, vec3f(0.0));             // ADJUST: threshold ≈ 1.0–2.0 in HDR
    }
    bloom *= 0.08;                                     // ADJUST: intensity

    var col = textureSampleLevel(sceneTex, smp, uv, 0.0).rgb + bloom;

    col = aces(col * 1.1);                             // exposure ADJUST

    // grade
    let luma = dot(col, vec3f(0.2126, 0.7152, 0.0722));
    col = mix(vec3f(luma), col, 1.12);                 // saturation ADJUST
    col = clamp((col - 0.5) * 1.05 + 0.5, vec3f(0.0), vec3f(1.0));   // contrast ADJUST

    // vignette
    let d = length((uv - 0.5) * vec2f(1.25, 1.0));
    col *= 1.0 - smoothstep(0.45, 0.95, d) * 0.4;

    // grain + dither
    col += (hash21(uv * res + U.time_frame.y * 17.0) - 0.5) * 0.025;
    let idx = i32(fragPx.x) % 4 + 4 * (i32(fragPx.y) % 4);
    col += (BAYER[idx] / 16.0 - 0.5) / 255.0;

    return vec4f(pow(max(col, vec3f(0.0)), vec3f(1.0 / 2.2)), 1.0);   // skip if target is -srgb!
}
```

## Variants

- **Split-toning / lift-gamma-gain**: `col = col * gain + lift` with channel-dependent constants; teal shadows + orange highlights is `lift = (0.0, 0.01, 0.03), gain = (1.05, 1.0, 0.95)`.
- **LUT grading**: sample a `texture_3d` or a tiled 2D LUT — the pro workflow; engine-side LUTs beat in-shader constants.
- **Radial/zoom blur, bokeh**: sample rings around uv scaled by CoC — see [camera-effects](camera-effects.md).
- **God rays (screen-space)**: radial samples from the projected sun position over a bright-pass — 40 taps, no volumetric march needed ([volumetric-rendering](volumetric-rendering.md) has the 3D version).
- **Chromatic aberration**: sample R at `uv + 0.002*(uv-0.5)`, B at `uv - …` — 3 fetches; see [camera-effects](camera-effects.md).

## Performance

- This whole template ≈ 15 fetches + ~200 ALU — cheap. The budget killer is real bloom (mip chain) — 5–6 half-res passes ([multipass-buffer](multipass-buffer.md)).
- `textureSampleLevel(…, 2.0)` on bloom taps samples a coarse mip — that's the trick that makes the 5-tap proxy look soft instead of spiky.
- Grain must re-seed per frame (`+ frame * const`) or it looks like dirty glass; dither must NOT (static ordered pattern).

## Combine with

- [multipass-buffer](multipass-buffer.md) — the harness that feeds sceneTex
- [camera-effects](camera-effects.md) — DOF/CA before grading
- [color-palette](color-palette.md) — palette looks layered onto grading
- [path-tracing-gi](path-tracing-gi.md) — accumulate in linear HDR, tonemap once, here
