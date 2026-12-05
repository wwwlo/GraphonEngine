# Procedural Noise

The hash library and noise stack this skill uses everywhere. Written WGSL-first: integer hashes (stable across GPUs, unlike `fract(sin(…))`), value and gradient noise, fbm variants, tiling.

## Use cases

- Terrain, clouds, marble, grain, displacement ([sdf-tricks](sdf-tricks.md), [terrain-rendering](terrain-rendering.md))
- Random per-cell variation ([domain-repetition](domain-repetition.md), [voronoi-cellular-noise](voronoi-cellular-noise.md))
- Anywhere you need "random but smooth"

## Core idea

Two layers: **hash** — integer in, uniform random out, deterministic; **noise** — hashes at lattice corners, interpolated. Stack noise into **fbm** (fractal Brownian motion) for natural spectra.

⚠️ Never use the GLSL-era `fract(sin(dot(p, vec2(12.9898,78.233))) * 43758.5453)`: large-argument `sin` precision varies per GPU, so the same shader gives different noise on different hardware, and it degrades at large coordinates. The integer hashes below are exact.

## Implementation — the canonical hash library

```wgsl
// The finalizer every hash builds on (integer → well-mixed integer)
fn hash_u(x: u32) -> u32 {
    var h = x;
    h = h ^ (h >> 16u); h = h * 0x7feb352du;
    h = h ^ (h >> 15u); h = h * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return h;
}
// [0,1) from a scalar seed (particle ids, frame jitter)
fn hash11(v: u32) -> f32 { return f32(hash_u(v)) / 4294967296.0; }

// Lattice hashes — inputs may be any floats; flooring is built in.
fn hash21(p: vec2f) -> f32 {
    let q = vec2u(vec2i(floor(p)));
    return f32(hash_u(q.x ^ hash_u(q.y))) / 4294967296.0;
}
fn hash31(p: vec3f) -> f32 {
    let q = vec3u(vec3i(floor(p)));
    return f32(hash_u(q.x ^ hash_u(q.y * 193u) ^ hash_u(q.z * 83492791u))) / 4294967296.0;
}
fn hash22(p: vec2f) -> vec2f {                       // [0,1)² — voronoi points, gradients
    let q = vec3u(vec2u(vec2i(floor(p))), 37u);
    return vec2f(f32(hash_u(q.x ^ hash_u(q.y))) / 4294967296.0,
                 f32(hash_u(q.y ^ hash_u(q.z))) / 4294967296.0);
}
```

Precision note: lattice coordinates pass through `i32`, so noise is exact for |coordinate| < 2³¹ in lattice space — effectively unlimited for scenes; `fract(sin())`-style noise dies around ±10⁴.

## Value noise and fbm

```wgsl
fn valueNoise2(p: vec2f) -> f32 {                    // [0,1)
    let i = floor(p); let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);                 // smoothstep fade
    return mix(mix(hash21(i),                  hash21(i + vec2f(1.0, 0.0)), u.x),
               mix(hash21(i + vec2f(0.0, 1.0)), hash21(i + vec2f(1.0, 1.0)), u.x), u.y);
}

fn valueNoise3(p: vec3f) -> f32 {                    // [0,1), 8 taps
    let i = floor(p); let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let n000 = hash31(i);                    let n100 = hash31(i + vec3f(1.0, 0.0, 0.0));
    let n010 = hash31(i + vec3f(0.0, 1.0, 0.0)); let n110 = hash31(i + vec3f(1.0, 1.0, 0.0));
    let n001 = hash31(i + vec3f(0.0, 0.0, 1.0)); let n101 = hash31(i + vec3f(1.0, 0.0, 1.0));
    let n011 = hash31(i + vec3f(0.0, 1.0, 1.0)); let n111 = hash31(i + vec3f(1.0, 1.0, 1.0));
    return mix(mix(mix(n000, n100, u.x), mix(n010, n110, u.x), u.y),
               mix(mix(n001, n101, u.x), mix(n011, n111, u.x), u.y), u.z);
}

fn fbm(pIn: vec2f) -> f32 {                          // fractal sum, [0, ~1)
    var p = pIn;
    var amplitude = 0.5;
    var sum = 0.0;
    for (var i = 0; i < 6; i++) {                    // ADJUST: octaves ≤ 6
        sum += amplitude * valueNoise2(p);
        p = mat2x2f(0.8, 0.6, -0.6, 0.8) * p * 2.02; // rotate + slightly≠2 scale: hides axis artifacts
        amplitude *= 0.5;
    }
    return sum;
}

fn ridged(pIn: vec2f) -> f32 {                       // mountain ridges: 1 - |2n-1| spectrum
    var p = pIn;
    var amplitude = 0.5;
    var sum = 0.0;
    for (var i = 0; i < 6; i++) {
        let n = valueNoise2(p);
        sum += amplitude * (1.0 - abs(2.0 * n - 1.0));
        p = mat2x2f(0.8, 0.6, -0.6, 0.8) * p * 2.1;
        amplitude *= 0.5;
    }
    return sum;
}
```

## Gradient (Perlin) noise

Less axis-locked than value noise at equal octave counts — the default for terrain:

```wgsl
fn perlin2(p: vec2f) -> f32 {                        // ~[-1, 1]
    let i = floor(p); let f = fract(p);
    let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);   // quintic fade
    let ga = 2.0 * hash22(i) - 1.0;
    let gb = 2.0 * hash22(i + vec2f(1.0, 0.0)) - 1.0;
    let gc = 2.0 * hash22(i + vec2f(0.0, 1.0)) - 1.0;
    let gd = 2.0 * hash22(i + vec2f(1.0, 1.0)) - 1.0;
    let va = dot(ga, f);
    let vb = dot(gb, f - vec2f(1.0, 0.0));
    let vc = dot(gc, f - vec2f(0.0, 1.0));
    let vd = dot(gd, f - vec2f(1.0, 1.0));
    return mix(mix(va, vb, u.x), mix(vc, vd, u.x), u.y) * 0.7;
}
```

## Variants

```wgsl
// Seamless tiling: wrap the lattice coordinates by an integer period
fn valueNoiseTiled(p: vec2f, period: vec2f) -> f32 {
    let i = floor(p); let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let c00 = hash21(mod_floor(i, period));
    let c10 = hash21(mod_floor(i + vec2f(1.0, 0.0), period));
    let c01 = hash21(mod_floor(i + vec2f(0.0, 1.0), period));
    let c11 = hash21(mod_floor(i + vec2f(1.0, 1.0), period));
    return mix(mix(c00, c10, u.x), mix(c01, c11, u.x), u.y);
}
fn mod_floor(x: f32, y: f32) -> f32 { return x - y * floor(x / y); }   // NOT % — wgsl-pitfalls.md

// Time: animate by adding t to an input axis, or 4D-style: lerp two 3D noises
// Billow: abs(2n-1) instead of 1-abs — puffy clouds
// Derivatives: analytic versions of Perlin exist; often easier to sample twice:
//   dy/dx ≈ (perlin2(p + e) - perlin2(p - e)) / 2e — see normal-estimation.md
```

## Performance

- valueNoise2 ≈ 4 hashes + 3 mixes (~25 ALU); perlin2 similar; fbm multiplies by octaves. The `0.8/0.6` rotation matrix in fbm is worth its cost — without it, axis-aligned structure is visible at low octave counts.
- Hash math is integer — no `sin`, no precision cliffs, identical on every GPU.
- For texture-like use at a fixed scale, baking noise to a texture once beats per-pixel evaluation; keep the shader version for arbitrary domains (SDF displacement).

## Combine with

- [domain-warping](domain-warping.md) — the classic consumer
- [terrain-rendering](terrain-rendering.md) — fbm + ridged stacking for heightfields
- [voronoi-cellular-noise](voronoi-cellular-noise.md) — the other lattice family
- [sdf-tricks](sdf-tricks.md) — displacement via noise
