# Color Palettes

Cosine palettes, HSV/HSL, and ramp tricks — how shader art gets its color identity. The palette is 20% of the visual result for 1% of the effort.

## Use cases

- Instant art direction: `palette(t)` instead of `vec3f(0.7, 0.4, 0.2)` everywhere
- Mapping data to color: noise values, iteration counts, heights
- Coherent per-cell/per-instance colors ([voronoi-cellular-noise](voronoi-cellular-noise.md))

## Core idea

 iq's cosine palette: `a + b·cos(τ(c·t + d))` — four vec3s that sweep a continuous, loopable curve through RGB space. Choose `c` (frequency) for how many color cycles `t` sweeps; `d` for phase. Beyond that: HSV for "rotate hue" edits, and mix ramps for precise two/three-color control.

## Implementation

```wgsl
// The workhorse. t = input (position, noise, iteration, time…)
fn palette(t: f32, a: vec3f, b: vec3f, c: vec3f, d: vec3f) -> vec3f {
    return a + b * cos(6.2831853 * (c * t + d));
}

// Hand-picked presets (a, b, c, d) — start here, then tweak by eye:
// sunset:   a=(0.5)        b=(0.5)        c=(1,1,1)      d=(0.0,0.1,0.2)
// rainbow:  a=(0.5)        b=(0.5)        c=(1,1,1)      d=(0.0,0.33,0.67)
// blue-pink:a=(0.5,0.5,0.5)b=(0.5,0.5,0.5)c=(1,1,0.5)    d=(0.8,0.9,0.3)
// earthy:   a=(0.2,0.25,0.18) b=(0.3,0.3,0.2) c=(1,1,1)  d=(0.0,0.1,0.2)
// neon:     a=(0.5)        b=(0.5)        c=(2,1,0)      d=(0.5,0.2,0.25)
// pastel:   a=(0.6,0.55,0.55) b=(0.3,0.3,0.25) c=(1,1,1) d=(0.0,0.15,0.3)

// RGB ↔ HSV (h in [0,1))
fn rgb2hsv(c: vec3f) -> vec3f {                              // all outputs [0,1]
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    let delta = mx - mn;
    var h = 0.0;
    if (delta > 1e-6) {
        if (mx == c.r)      { h = fract((c.g - c.b) / delta); }
        else if (mx == c.g) { h = fract((c.b - c.r) / delta + 2.0 / 6.0); }
        else                { h = fract((c.r - c.g) / delta + 4.0 / 6.0); }
        h = h / 6.0;
    }
    let s = select(0.0, delta / mx, mx > 1e-6);
    return vec3f(h, s, mx);
}

fn hsv2rgb(c: vec3f) -> vec3f {
    let k = abs(fract(vec3f(c.x) + vec3f(0.0, 2.0/3.0, 1.0/3.0)) * 6.0 - 3.0);
    return c.z * mix(vec3f(1.0), clamp(k - 2.0, vec3f(0.0), vec3f(1.0)), c.y);
}
```

## Full template

A palette playground: the same 2D field (fbm) rendered through four presets side by side — pick by eye, then steal the constants:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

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
fn valueNoise2(p: vec2f) -> f32 {
    let i = floor(p); let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash21(i), hash21(i + vec2f(1.0, 0.0)), u.x),
               mix(hash21(i + vec2f(0.0, 1.0)), hash21(i + vec2f(1.0, 1.0)), u.x), u.y);
}
fn fbm(pIn: vec2f) -> f32 {
    var p = pIn; var a = 0.5; var s = 0.0;
    for (var i = 0; i < 5; i++) {
        s += a * valueNoise2(p);
        p = mat2x2f(0.8, 0.6, -0.6, 0.8) * p * 2.02;
        a *= 0.5;
    }
    return s;
}
fn palette(t: f32, a: vec3f, b: vec3f, c: vec3f, d: vec3f) -> vec3f {
    return a + b * cos(6.2831853 * (c * t + d));
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let field = fbm(p * 2.5 + vec2f(0.0, 0.15 * U.time_frame.x));   // one shared field

    // 2×2 grid of palette presets
    let cell = floor(fragPx / (res * 0.5));
    var col: vec3f;
    if (cell.y < 1.0) {
        if (cell.x < 1.0) {   // sunset
            col = palette(field, vec3f(0.5), vec3f(0.5), vec3f(1.0), vec3f(0.0, 0.1, 0.2));
        } else {              // blue-pink
            col = palette(field, vec3f(0.5), vec3f(0.5), vec3f(1.0, 1.0, 0.5), vec3f(0.8, 0.9, 0.3));
        }
    } else {
        if (cell.x < 1.0) {   // neon
            col = palette(field, vec3f(0.5), vec3f(0.5), vec3f(2.0, 1.0, 0.0), vec3f(0.5, 0.2, 0.25));
        } else {              // pastel
            col = palette(field, vec3f(0.6, 0.55, 0.55), vec3f(0.3, 0.3, 0.25), vec3f(1.0), vec3f(0.0, 0.15, 0.3));
        }
    }
    return vec4f(pow(max(col, vec3f(0.0)), vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Three-color ramp**: `mix(c0, mix(c1, c2, smoothstep(0.5, 1.0, t)), smoothstep(0.0, 0.5, t))` — precise art direction, no phase guessing.
- **Palette from an image**: sample a 1×N gradient texture — designers edit PNGs, not constants.
- **Hue rotation**: `hsv2rgb(rgb2hsv(c) + vec3f(t, 0, 0))` — animated identity shift.
- **Quantized palettes** (retro): `col = floor(col * 4.0) / 4.0` + dithering ([post-processing](post-processing.md)) — NES-ish.
- **Duotone**: `mix(dark, light, luma)` — poster looks, works on anything.

## Performance

- Cosine palette: 3 cos — effectively free; do NOT cache it in a texture until profiling says so.
- rgb2hsv has branches — fine outside hot loops; in per-sample noise loops, prefer palette or ramps.

## Combine with

- [procedural-noise](procedural-noise.md), [domain-warping](domain-warping.md) — the `t` inputs
- [post-processing](post-processing.md) — grading on top of palette identity
- [fractal-rendering](fractal-rendering.md) — iteration-count coloring
- [voronoi-cellular-noise](voronoi-cellular-noise.md) — per-cell hue from ids
