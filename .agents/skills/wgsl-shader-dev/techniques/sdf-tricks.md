# SDF Tricks

The bag of domain manipulations that turn a primitive library into expressive sculpture. Each trick is a transformation of `p` (domain) or of the returned distance. Everything here assumes the `map(p) -> vec2f` pattern from [sdf-3d](sdf-3d.md).

## Use cases

- Organic surfaces on primitive volumes (displacement)
- Twisted columns, bent pipes, drilled holes, hollow shells
- Sharp decorative cuts the smooth booleans can't do

## Core idea

Two families:

1. **Domain ops** transform `p` before evaluation: `d(shape, T(p))`. Rotations, mirrors, twists, bends, elongations, repetition.
2. **Distance ops** transform the result: `d' = f(d)`. Onion shells, displacement, rounding, chamfers.

⚠️ Domain ops that are not isometries (twist, bend, displacement) break the "distance is exact" property — they become *bounds*. The march step must shrink accordingly.

## Implementation

```wgsl
// Rounding: shrink the shape by r, then push the surface out by r
fn sdRoundBox(p: vec3f, b: vec3f, r: f32) -> f32 { return sdBox(p, b - vec3f(r)) - r; }

// Onion: hollow shell of thickness t (d<0 inside walls only)
let shell = abs(d) - t;                      // ADJUST: t = wall thickness

// Elongation (exact): stretch a shape along a box h
fn opElongate(p: vec3f, h: vec3f) -> vec3f {
    let q = abs(p) - h;
    return max(q, vec3f(0.0));
}
// usage:  sdCapsule(opElongate(p, vec3f(0.0, 0.3, 0.0)), a, b, r)  → longer capsule

// Symmetry mirrors (exact — mirror is an isometry):
var q = p;
q.x = abs(q.x);                              // fold left half onto right
q.z = abs(q.z);                              // 4-fold symmetric sculpting from one primitive

// Displacement — organic skin. Needs noise: procedural-noise.md
fn sdDisplacedSphere(p: vec3f) -> f32 {
    let d1 = sdSphere(p, 1.0);
    let d2 = 0.08 * sin(10.0 * p.x) * sin(10.0 * p.y) * sin(10.0 * p.z);  // cheap test ripple
    return d1 + d2;                          // ADJUST: amplitude ≪ feature size
}
```

## Variants

```wgsl
// Twist around Y — NOT exact; shrink march step (below)
var q = p;
let c = cos(0.8 * p.y);                      // ADJUST: twist rate
let s = sin(0.8 * p.y);
let xz = mat2x2f(c, -s, s, c) * q.xz;        // no swizzle assignment in WGSL — rebuild the vector
q = vec3f(xz.x, q.y, xz.y);
// then evaluate any primitive at q

// Drill holes through everything (subtract a thick repeated cylinder) — see csg + domain-repetition
let holes = abs(length(p.xz) - 0.0) - 0.1;   // a cylinder around Y
let carved = max(d, -(length(p.xz) - 0.1));  // subtract from any d

// Chamfer (45° bevel) — mixes distance ops:
let chamfered = max(d, (d + 0.05) * 0.7);    // ADJUST: 0.05 = chamfer size; 0.7 ≈ 1 - 1/sqrt(2)·k

// Stairs / cuts with a "roofline" — bounding the union of two distances along an axis:
fn opCutY(d: f32, p: vec3f, yCut: f32) -> f32 {
    return max(d, p.y - yCut);               // keep everything below yCut
}
```

**Step-scale rule for inexact domains.** Any of twist / bend / displacement invalidates exact distance. Compensate in the march loop from [ray-marching](ray-marching.md):

```wgsl
t += h * 0.5;        // ADJUST: 0.2..0.8 step scale — lower = safer, slower
```

or bound the distortion locally: distortion ≤ k per unit length ⇒ step `h / (1 + k)`.

Cheap-bounding for displaced shapes — march an **undisplaced** enlarged primitive first, evaluate the displaced `map` only near the surface:

```wgsl
let bound = sdSphere(p, 1.15);               // ≥ displaced range: r + amplitude
if (bound > 0.3) { return bound - 0.15; }    // ADJUST: conservative push-out
```

## Performance

- Displacement is the most expensive trick (noise per `map` call per step). Put it *last* in the cheapest-first ordering, and only for shapes the camera gets close to.
- Mirrors are free (sign flips). Elongation is free. Twist/displacement multiply the whole cost by `1/stepScale` — use ≤ 2 per scene.

## Combine with

- [sdf-3d](sdf-3d.md) — the base library these operate on
- [csg-boolean-operations](csg-boolean-operations.md) — smooth vs sharp combinations
- [domain-repetition](domain-repetition.md) — the other half of the domain-ops family
- [procedural-noise](procedural-noise.md) — real displacement noise instead of the ripple test
