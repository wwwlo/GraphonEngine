# Voronoi / Cellular Noise

Scatter points per lattice cell, ask "how far is the nearest?" — crystals, cells, cracked earth, caustics, and the F2−F1 border trick.

## Use cases

- Cell/crystal/stained-glass patterns, cracked mud, reptile skin
- Caustics (water light patterns), cartoon scales
- Scattered-object placement (feature points are free)

## Core idea

Hash one random point per lattice cell; scan the 3×3 neighborhood; track the nearest (F1) and second-nearest (F2) distances. `F2 − F1` is ~0 at cell borders — a free edge detector.

## Implementation

```wgsl
// hash22 from procedural-noise.md — feature points per cell:
fn hash22(p: vec2f) -> vec2f {
    let q = vec3u(vec2u(vec2i(floor(p))), 37u);
    return vec2f(f32(hash_u(q.x ^ hash_u(q.y))) / 4294967296.0,
                 f32(hash_u(q.y ^ hash_u(q.z))) / 4294967296.0);
}
fn hash_u(x: u32) -> u32 {
    var h = x;
    h = h ^ (h >> 16u); h = h * 0x7feb352du;
    h = h ^ (h >> 15u); h = h * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return h;
}

// F1, F2 in one pass. Returns vec2(F1, F2), both in cell units (~[0, ~1.5])
fn voronoi(p: vec2f) -> vec2f {
    let ip = floor(p);
    let fp = fract(p);
    var f1 = 8.0;
    var f2 = 8.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let g = vec2f(f32(dx), f32(dy));
            let o = hash22(ip + g);                  // feature point of this cell
            let r = g + o - fp;                      // vector to the point (relative)
            let d = dot(r, r);                       // squared — cheaper, order preserved
            if (d < f1) {
                f2 = f1;
                f1 = d;
            } else if (d < f2) {
                f2 = d;
            }
        }
    }
    return sqrt(vec2f(f1, f2));
}
```

Usage — the standard looks:

```wgsl
let v = voronoi(p * 6.0);                            // ADJUST: scale = cell density
let cells  = v.x;                                    // F1: bright centers, dark edges
let border = v.y - v.x;                              // F2−F1: ~0 at borders — the classic edge mask
let mask  = smoothstep(0.0, 0.05, border);           // crisp cell outlines
let col = mix(vec3f(0.05), palette(p), mask);
```

## Full template

Animated cell plasma — centers pulse, borders glow, each cell gets its own hue:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn hash_u(x: u32) -> u32 {
    var h = x;
    h = h ^ (h >> 16u); h = h * 0x7feb352du;
    h = h ^ (h >> 15u); h = h * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return h;
}
fn hash22(p: vec2f) -> vec2f {
    let q = vec3u(vec2u(vec2i(floor(p))), 37u);
    return vec2f(f32(hash_u(q.x ^ hash_u(q.y))) / 4294967296.0,
                 f32(hash_u(q.y ^ hash_u(q.z))) / 4294967296.0);
}

fn voronoi(p: vec2f, t: f32) -> vec4f {              // (F1, F2, cellId.x, cellId.y)
    let ip = floor(p);
    let fp = fract(p);
    var f1 = 8.0; var f2 = 8.0;
    var id = vec2f(0.0);
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let g = vec2f(f32(dx), f32(dy));
            let o = hash22(ip + g);
            let wob = 0.15 * sin(t * (1.0 + 2.0 * o) + 6.2831 * o.yx);   // ADJUST: wobble
            let r = g + o + wob - fp;
            let d = dot(r, r);
            if (d < f1) { f2 = f1; f1 = d; id = o; }
            else if (d < f2) { f2 = d; }
        }
    }
    return vec4f(sqrt(f1), sqrt(f2), id);
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let t = U.time_frame.x;
    let v = voronoi(5.0 * p, t);

    let border = v.y - v.x;
    let edge = 1.0 - smoothstep(0.0, 0.08, border);              // bright borders
    let cellHue = 0.5 + 0.5 * cos(6.2831 * (v.z + 0.35 * v.w + vec3f(0.0, 0.33, 0.67)));   // per-cell color
    var col = mix(vec3f(0.10, 0.12, 0.18) * (0.4 + 0.6 * v.x), cellHue * 0.6, 0.5);
    col += vec3f(1.0, 0.9, 0.6) * edge * 0.8;
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

```wgsl
// Smooth (metaball) voronoi — soft blended regions instead of hard borders:
fn voronoiSmooth(p: vec2f, k: f32) -> f32 {          // ADJUST: k ≈ 0.4…1.5
    let ip = floor(p); let fp = fract(p);
    var m = 8.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let g = vec2f(f32(dx), f32(dy));
            let o = hash22(ip + g);
            let r = g + o - fp;
            let d = dot(r, r);
            let h = clamp(0.5 + 0.5 * (m - d) / k, 0.0, 1.0);   // smin in squared space
            m = mix(m, d, h) - k * h * (1.0 - h);
        }
    }
    return sqrt(m);
}

// Cheaper: skip the diagonal cells (5-tap cross voronoi) — visible seams, half cost
// 3D voronoi: hash33, 3×3×3 = 27 taps — use for caustic volumes; budget carefully
// Distance to EDGE exactly: minimize |(P−A)·(A−B)…| — the linear boundary distance;
//   F2−F1 is the cheap stand-in and reads the same at typical scales
```

## Performance

- 9 taps × (hash + dot) ≈ 100 ALU — comparable to 2-octave fbm. The wobble adds a sin per tap.
- Squared distances throughout; one `sqrt` at the end (the template does it via `vec4f(sqrt(f1), sqrt(f2), id)`).
- For static cell textures, bake to a texture; voronoi is expensive per-pixel but perfectly cacheable.

## Combine with

- [procedural-noise](procedural-noise.md) — the hash library used here
- [domain-warping](domain-warping.md) — warped voronoi = organic cells
- [color-palette](color-palette.md) — per-cell palettes from the id
- [texture-mapping-advanced](texture-mapping-advanced.md) — voronoi as bump/caustic maps
