# 2D Signed Distance Fields

Distance-to-shape functions in 2D. Distance is signed: negative inside, zero at the border, positive outside. This single property gives perfect anti-aliasing, strokes, outlines, morphs and booleans with a handful of arithmetic ops — no mesh, no fill-rate fights.

## Use cases

- Vector art, logos, UI-ish overlays, card/bar backgrounds
- Text-like glyphs and custom symbols
- Fake "geometry" for lightweight scenes (2.5D)
- Metaballs and organic blobs via smooth blending

## Core idea

`d(p) = signed distance`. Fill mask via smoothstep against one pixel of distance; one pixel in distance units is `fwidth(d)` (fragment stage only — legal here since it's uniform flow). All shapes return the same units, so every op composes.

## Implementation

```wgsl
fn sdCircle(p: vec2f, r: f32) -> f32 { return length(p) - r; }

fn sdBox(p: vec2f, b: vec2f) -> f32 {                 // b = half extents
    let d = abs(p) - b;
    return length(max(d, vec2f(0.0))) + min(max(d.x, d.y), 0.0);
}

fn sdSegment(p: vec2f, a: vec2f, b: vec2f) -> f32 {
    let pa = p - a; let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h);
}

fn sdHexagon(p: vec2f, r: f32) -> f32 {
    const k = vec3f(-0.8660254, 0.5, 0.57735);
    let q = abs(p);
    let w = q - 2.0 * min(dot(k.xy, q), 0.0) * k.xy;
    return length(w - vec2f(clamp(w.x, -k.z, k.z), r)) * sign(w.y - r);
}

fn sdEquilateralTriangle(p: vec2f, r: f32) -> f32 {
    const k = 1.73205;
    var q = p;                              // params are immutable — work on a copy
    q.x = abs(q.x) - r;
    q.y = q.y + r / k;
    if (q.x + k * q.y > 0.0) { q = vec2f(q.x - k * q.y, -k * q.x - q.y) / 2.0; }
    q.x -= clamp(q.x, -2.0 * r, 0.0);
    return -length(q) * sign(q.y);
}
```

Render with exact, resolution-independent AA:

```wgsl
fn fill(d: f32) -> f32 {
    let aa = fwidth(d);                       // ~1 pixel in distance units
    return 1.0 - smoothstep(-aa, aa, d);      // note: NOT smoothstep(aa, -aa, d) — e0>e1 is undefined per spec
}
fn stroke(d: f32, width: f32) -> f32 { return fill(abs(d) - width * 0.5); }
```

Booleans are min/max on distances — mix colors the same way:

```wgsl
let d = min(circle, box);                     // union
let d2 = max(box, -circle);                   // subtraction (hole)
let d3 = max(box, circle);                    // intersection
```

## Full template

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn sdCircle(p: vec2f, r: f32) -> f32 { return length(p) - r; }
fn sdBox(p: vec2f, b: vec2f) -> f32 {
    let d = abs(p) - b;
    return length(max(d, vec2f(0.0))) + min(max(d.x, d.y), 0.0);
}
fn fill(d: f32) -> f32 { let aa = fwidth(d); return 1.0 - smoothstep(-aa, aa, d); }

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;         // y up, aspect corrected

    let a = U.time_frame.x;
    let wob = 0.05 * sin(3.0 * a);
    let d  = sdCircle(p - vec2f(cos(a) * 0.5, 0.0), 0.35 + wob);
    let d2 = sdBox(p - vec2f(-cos(a) * 0.6, 0.1), vec2f(0.3, 0.2)) - 0.05;  // rounded via -r

    let m1 = fill(d);
    let m2 = fill(d2);
    let col = mix(vec3f(0.9, 0.3, 0.25), vec3f(0.25, 0.55, 0.95), m2);
    let out = mix(vec3f(0.06, 0.07, 0.10), col, max(m1, m2));
    return vec4f(out, 1.0);
}
```

## Variants

```wgsl
// Rounded anything: subtract r from the shape's size, then subtract r from the distance
let d = sdBox(p, size - vec2f(r)) - r;

// Outlines that glow: from any distance d
let glow = 0.02 / abs(d);                        // ADJUST: falloff; clamp before tone-mapping

// Morphing between two shapes (same units!):
let d = mix(sdCircle(p, 0.4), sdBox(p, vec2f(0.3)), 0.5 + 0.5 * sin(U.time_frame.x));

// Smooth 2D union (soft metaball feel):
fn smin2(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

// Repeating dots / rows — see domain-repetition.md
```

## Performance

An SDF 2D scene is ~10–30 ALU ops per shape — effectively free compared to any texture fetch. If you stack > 20 shapes, evaluate branches only inside their bounding boxes (`if (sdBox(p, bb) < 0.0) { … }`) or bake to a texture.

## Combine with

- [procedural-2d-pattern](procedural-2d-pattern.md) — tiles, bricks, hex grids from the same math
- [domain-warping](domain-warping.md) — organic distortion of any 2D SDF
- [color-palette](color-palette.md) — cheap identity for your shapes
- [anti-aliasing](anti-aliasing.md) — the `fwidth` fill here is the 2D case of the general AA story
