# Polar UV Manipulation

Rethink the plane as angle+radius: spirals, mandalas, kaleidoscopes, radial tilings. Cheap folds in polar space create symmetry that would otherwise take hundreds of shape instances.

## Use cases

- Mandalas, kaleidoscopes, flowers, gears
- Spirals (galaxies, shells, hypnosis effects)
- Radial symmetry for [domain-repetition](domain-repetition.md)-style angular folding

## Core idea

`polar = (atan2(p.y, p.x), length(p))`. Fold the angle by modulo to create N-fold symmetry; offset the angle by radius for spirals. Everything downstream ([sdf-2d](sdf-2d.md), [procedural-2d-pattern](procedural-2d-pattern.md)) works unchanged in polar coordinates.

⚠️ `atan2` has a branch cut at ±π — the seam. Any angular fold must use floor-mod, and effects continuous *across* the seam need care (below).

## Implementation

```wgsl
fn mod_floor(x: f32, y: f32) -> f32 { return x - y * floor(x / y); }   // NEVER % for angles

// N-fold kaleidoscope: mirrors alternate sectors into one
fn kaleidoscope(p: vec2f, n: f32) -> vec2f {
    let sector = 6.2831853 / n;                              // ADJUST: n = symmetry count
    let a = atan2(p.y, p.x);
    let r = length(p);
    let aFolded = mod_floor(a, 2.0 * sector) - sector;       // fold to [-sector, sector]
    // mirror inside the sector (true kaleidoscope behavior):
    let aMirror = select(aFolded, sector - aFolded, aFolded < 0.0);
    return vec2f(cos(aMirror), sin(aMirror)) * r;
}

// Spiral: angle advances with radius (Archimedean)
fn spiralMask(p: vec2f, turns: f32, thickness: f32) -> f32 {
    let a = atan2(p.y, p.x);
    let r = length(p);
    let spiralA = a + r * turns * 6.2831853 / 10.0;          // ADJUST: twist per unit radius
    let bands = 0.5 + 0.5 * sin(spiralA);
    return smoothstep(0.5 - thickness, 0.5, bands);          // ADJUST: thickness
}

// Radial repetition — the polar version of domain-repetition.md
fn polarRepeat(p: vec2f, n: f32) -> vec2f {
    let sector = 6.2831853 / n;
    let a = atan2(p.y, p.x);
    let r = length(p);
    let aRep = mod_floor(a + 0.5 * sector, sector) - 0.5 * sector;
    return vec2f(cos(aRep), sin(aRep)) * r;                  // same shape copied n times around
}

// Log-polar: makes radial patterns become linear tilings (and vice versa)
fn logPolar(p: vec2f) -> vec2f {
    return vec2f(atan2(p.y, p.x), log(length(p)));
}
```

## Full template

A breathing mandala: kaleidoscope-folded SDF circles + rings + center glow:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn mod_floor(x: f32, y: f32) -> f32 { return x - y * floor(x / y); }
fn sdCircle(p: vec2f, r: f32) -> f32 { return length(p) - r; }
fn fill(d: f32) -> f32 { let aa = fwidth(d); return 1.0 - smoothstep(-aa, aa, d); }

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let t = U.time_frame.x;
    let n = 8.0;                                             // ADJUST: petals
    let sector = 6.2831853 / n;
    let spin = 0.15 * t;

    // rotate + fold
    let a = atan2(p.y, p.x) + spin;
    let r = length(p);
    let aF = mod_floor(a, 2.0 * sector) - sector;
    let aM = select(aF, sector - aF, aF < 0.0);
    let q = vec2f(cos(aM), sin(aM)) * r;

    // petals: circles placed along the sector, breathing with t
    let petal = sdCircle(q - vec2f(0.55 + 0.06 * sin(t * 1.7), 0.0), 0.18 + 0.02 * sin(t * 2.3));
    let ring  = abs(r - (0.35 + 0.04 * sin(t * 0.9))) - 0.012;
    let core  = r - 0.08;

    var col = vec3f(0.07, 0.08, 0.12);
    col = mix(col, vec3f(0.85, 0.35, 0.45), fill(petal));
    col = mix(col, vec3f(0.95, 0.8, 0.5), fill(ring));
    col = mix(col, vec3f(1.0, 0.95, 0.85), fill(core));
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Rotating layers**: fold 2–3 times with different `n` and opposite spins — depth without overdraw.
- **Spiral kaleidoscope**: fold in log-polar space; the radial tiling becomes a spiral tiling.
- **Angle-driven color**: `col = palette(a / 6.2831853 + r - t)` — one line, hypnotic.
- **Seam handling**: the fold functions here are seam-free (they wrap by construction). Raw `atan2` uses (e.g., `a / τ + 0.5` as a color) show a visible cut at 180° — for continuous raw-angle effects, blend two copies offset by π, or accept the seam as a design line.

⚠️ Near the origin, polar folding distances become unreliable (arc vs chord) — keep shapes away from `r = 0` or pad: `d = min(d, r - innerRadius)`.

## Performance

- One `atan2` + one `length` per pixel (~10 ALU) + the fold; the rest is ordinary 2D shading.
- `atan2` is a transcendent — if you need it per-sample inside noise, prefer the Cartesian forms in [procedural-noise](procedural-noise.md).

## Combine with

- [sdf-2d](sdf-2d.md) — shapes to fold
- [domain-repetition](domain-repetition.md) — angular instance repetition
- [procedural-2d-pattern](procedural-2d-pattern.md) — patterns inside sectors
- [color-palette](color-palette.md) — angle/radius-driven palettes
