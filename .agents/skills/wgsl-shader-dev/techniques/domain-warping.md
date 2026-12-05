# Domain Warping

Evaluate fields *at a displaced coordinate*: `f(p + g(p))` — and iterate. This is the single most "organic look per ALU op" technique in shader art: marble, smoke, wood grain, nebulae, stylized flow.

## Use cases

- Marble/wood textures, ink and fluid-look 2D art
- Organic distortion of patterns and SDFs
- Stylized flow fields, aurora, nebula coloring

## Core idea

`q = f₁(p)`, `r = f₂(p + a·q)`, `color = f₃(p + a·r)` — each level warps the next. With fbm (see [procedural-noise](procedural-noise.md)) as the warper, the result is visually turbulent but fully deterministic. Time enters as an offset in the *warped* domain, which reads as flow.

## Implementation (2D color field)

```wgsl
fn fbm(p: vec2f) -> f32 { /* procedural-noise.md — ≤ 6 octaves */ }

fn warpedColor(p: vec2f, t: f32) -> vec3f {
    // level 1
    let q = vec2f(fbm(p + vec2f(0.0, 0.0)),
                  fbm(p + vec2f(5.2, 1.3)));
    // level 2 — time flows INSIDE the warped domain
    let r = vec2f(fbm(p + 3.0 * q + vec2f(1.7, 9.2) + 0.15 * t),
                  fbm(p + 3.0 * q + vec2f(8.3, 2.8) + 0.12 * t));
    // final field
    let v = fbm(p + 3.0 * r);

    // color: two palettes mixed by the intermediate fields gives depth
    let c1 = vec3f(0.10, 0.24, 0.44);              // ADJUST: palette A (deep)
    let c2 = vec3f(0.85, 0.72, 0.45);              // ADJUST: palette B (light)
    let c3 = vec3f(0.90, 0.35, 0.20);              // ADJUST: palette C (accent, in r channels)
    var col = mix(c1, c2, clamp(v * v * 2.2, 0.0, 1.0));
    col = mix(col, c3, clamp(length(q) * 0.7, 0.0, 1.0) * 0.6);
    return col;
}
```

Six fbm evaluations total (three levels × two components) — at 5 octaves each that's the budget cap. Drop octaves to 4 for the inner levels; the warp hides the loss.

## Warping an SDF

Same trick distorts geometry — with the marching caveat:

```wgsl
fn sdWarpBlob(p: vec3f) -> f32 {
    let w = 0.25 * vec3f(                        // ADJUST: warp amplitude
        noise3(p + vec3f(0.0, 0.0, t)),
        noise3(p + vec3f(3.1, 4.7, t)),
        noise3(p + vec3f(1.3, 9.2, t)));
    return sdSphere(p + w, 1.0);
}
// In the march loop use t += h * 0.5  — warped SDFs are bounds, not exact (see sdf-tricks.md)
```

## Full template

Self-contained if you paste the `valueNoise`/`fbm` block from [procedural-noise](procedural-noise.md) in place of the two stubs:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn hash21(p: vec2f) -> f32 {          // from procedural-noise.md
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
fn valueNoise(p: vec2f) -> f32 {
    let i = floor(p); let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash21(i), hash21(i + vec2f(1.0, 0.0)), u.x),
               mix(hash21(i + vec2f(0.0, 1.0)), hash21(i + vec2f(1.0, 1.0)), u.x), u.y);
}
fn fbm(p: vec2f) -> f32 {
    var q = p; var a = 0.5; var s = 0.0;
    for (var i = 0; i < 5; i++) {                 // ADJUST: octaves ≤ 6
        s += a * valueNoise(q);
        q = mat2x2f(0.8, 0.6, -0.6, 0.8) * q * 2.02;
        a *= 0.5;
    }
    return s;
}

fn warpedColor(p: vec2f, t: f32) -> vec3f {
    let q = vec2f(fbm(p), fbm(p + vec2f(5.2, 1.3)));
    let r = vec2f(fbm(p + 3.0 * q + vec2f(1.7, 9.2) + 0.15 * t),
                  fbm(p + 3.0 * q + vec2f(8.3, 2.8) + 0.12 * t));
    let v = fbm(p + 3.0 * r);
    let c1 = vec3f(0.10, 0.24, 0.44);
    let c2 = vec3f(0.85, 0.72, 0.45);
    let c3 = vec3f(0.90, 0.35, 0.20);
    var col = mix(c1, c2, clamp(v * v * 2.2, 0.0, 1.0));
    col = mix(col, c3, clamp(length(q) * 0.7, 0.0, 1.0) * 0.6);
    return col;
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let col = warpedColor(2.2 * p, U.time_frame.x);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Rotational warp**: rotate `p` by `k * fbm(p)` before evaluating — swirl without advecting.
- **Warp with the warped field itself** (`q` fed into its own offset) — 1 level, 2 fbm calls, cheaper "liquid" look.
- **Sharp warping of patterns**: warp before a grid/brick pattern ([procedural-2d-pattern](procedural-2d-pattern.md)) for hand-drawn wobble. Warp *amplitude below half a cell* keeps tiles connected.
- **Gradient-domain option**: instead of warping coordinates, add noise to the *color* only for a subtle "paper" texture — nearly free.

## Performance

- Cost = (levels+1) × components × fbm cost. The template: 3 levels × 2 × 5 octaves + 5 = 35 noise evals/pixel — the upper end for full-screen 2D. Halve octaves on inner levels first.
- For SDF warping, the noise runs once per march step — budget accordingly (see [ray-marching](ray-marching.md)).

## Combine with

- [procedural-noise](procedural-noise.md) — the warper itself
- [color-palette](color-palette.md) — replace the fixed c1/c2/c3 with cosine palettes
- [fluid-simulation](fluid-simulation.md) — real advection instead of the illusion
- [polar-uv-manipulation](polar-uv-manipulation.md) — warp in polar space for rotational flow
