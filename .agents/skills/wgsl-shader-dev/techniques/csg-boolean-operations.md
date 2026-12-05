# CSG & Boolean Operations

Constructive solid geometry on SDFs: union, intersection, subtraction, smooth variants, and material blending across the seams. This is how "architecture" emerges from primitives — arches, walls with holes, fillets that look CAD-clean.

## Use cases

- Buildings, machinery, furniture from box/cylinder combinations
- Holes, slots, engravings (subtraction)
- Fillets and chamfers everywhere (smooth ops) — the difference between "primitive pile" and "designed object"

## Core idea

Distances encode inside/outside, so set operations are arithmetic:

- union: `min(a, b)`
- intersection: `max(a, b)`
- subtraction: `max(a, -b)` — removes b from a

Smoothing replaces hard min/max with polynomial blends whose radius `k` acts like a fillet.

## Implementation

```wgsl
fn opUnion(a: f32, b: f32) -> f32 { return min(a, b); }
fn opSub(a: f32, b: f32) -> f32 { return max(a, -b); }
fn opInter(a: f32, b: f32) -> f32 { return max(a, b); }

// Smooth union ("fillet on the outside"), k = blend radius ADJUST: 0.05..0.5
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}
// Smooth intersection & subtraction (fillet on the inside):
fn smax(a: f32, b: f32, k: f32) -> f32 { return -smin(-a, -b, k); }
fn opSubSmooth(a: f32, b: f32, k: f32) -> f32 { return smax(a, -b, k); }
```

Materials — track an id next to the distance and blend it with the same weight:

```wgsl
fn opU(a: vec2f, b: vec2f) -> vec2f { return select(a, b, b.x < a.x); }

fn opUSmooth(a: vec2f, b: vec2f, k: f32) -> vec2f {
    let h = clamp(0.5 + 0.5 * (b.x - a.x) / k, 0.0, 1.0);
    let d = mix(b.x, a.x, h) - k * h * (1.0 - h);
    return vec2f(d, mix(b.y, a.y, h));       // ids blend continuously — threshold in shading if needed
}
```

## Full template

A wall with a smoothly-chamfered window hole and a blended colonnade — the canonical CSG demo:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn sdBox(p: vec3f, b: vec3f) -> f32 {
    let q = abs(p) - b;
    return length(max(q, vec3f(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0);
}
fn sdCylinderY(p: vec3f, r: f32, h: f32) -> f32 {          // capped, around Y
    let d = abs(vec2f(length(p.xz), p.y)) - vec2f(r, h);
    return min(max(d.x, d.y), 0.0) + length(max(d, vec2f(0.0)));
}
fn smax(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 - 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) + k * h * (1.0 - h);
}
fn opU(a: vec2f, b: vec2f) -> vec2f { return select(a, b, b.x < a.x); }

fn map(p: vec3f) -> vec2f {
    // wall: 4x2.4x0.3, centered at origin
    var d = sdBox(p, vec3f(2.0, 1.2, 0.15));

    // window hole with rounded (filleted) edges: smooth subtraction
    let hole = sdBox(p - vec3f(0.6, 0.3, 0.0), vec3f(0.5, 0.5, 0.6)) - 0.04;
    d = smax(d, -hole, 0.08);
    var res = vec2f(d, 1.0);

    // colonnade: three cylinders filleted into a beam (smooth union, k = 0.1)
    let beam = sdBox(p - vec3f(0.0, 0.5, 0.55), vec3f(1.9, 0.12, 0.14));
    var colonnade = vec2f(beam, 2.0);
    for (var i = -1; i <= 1; i++) {
        let col = sdCylinderY(p - vec3f(f32(i) * 1.2, -0.5, 0.55), 0.12, 0.7);
        let h = clamp(0.5 + 0.5 * (col - colonnade.x) / 0.1, 0.0, 1.0);
        let blended = mix(col, colonnade.x, h) - 0.1 * h * (1.0 - h);
        colonnade = vec2f(blended, 2.0);
    }
    return opU(res, colonnade);
}

fn calcNormal(p: vec3f) -> vec3f {
    const EPS = 0.0015;
    let e = vec3f(EPS, 0.0, 0.0);
    return normalize(vec3f(map(p + e.xyy).x - map(p - e.xyy).x,
                           map(p + e.yxy).x - map(p - e.yxy).x,
                           map(p + e.yyx).x - map(p - e.yyx).x));
}

fn march(ro: vec3f, rd: vec3f) -> vec2f {
    var t = 0.05;
    for (var i = 0; i < 96; i++) {
        let h = map(ro + rd * t);
        if (h.x < 0.0008 * t) { return vec2f(t, h.y); }
        t += h.x;
        if (t > 30.0) { break; }
    }
    return vec2f(-1.0, 0.0);
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let a = 0.5 * U.time_frame.x;
    let ro = vec3f(3.0 * sin(a), 1.2, 3.0 * cos(a));
    let ta = vec3f(0.0, 0.1, 0.0);
    let ww = normalize(ta - ro);
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    let hit = march(ro, rd);
    var col = mix(vec3f(0.75, 0.82, 0.9), vec3f(0.3, 0.42, 0.62), max(rd.y, 0.0));
    if (hit.x > 0.0) {
        let pos = ro + rd * hit.x;
        let n = calcNormal(pos);
        let sun = normalize(vec3f(0.5, 0.8, 0.3));
        let dif = clamp(dot(n, sun), 0.0, 1.0);
        let base = select(vec3f(0.8, 0.75, 0.68), vec3f(0.55, 0.5, 0.62), hit.y > 1.5);
        col = base * (0.25 + 0.85 * dif);
    }
    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

```wgsl
// Exponential smooth min — deeper blends, slightly more ghosting:
fn sminExp(a: f32, b: f32, k: f32) -> f32 {
    let h = exp(-k * a) + exp(-k * b);
    return -log(h) / k;
}

// Chamfer (45° bevel) — mix a sharp intersection with a smoothed one:
let chamfered = max(smin(a, b, 0.1), (a + b) * 0.7);    // 0.7 ≈ 1/√2 · cos45 — tune by eye

// Subtraction that leaves a "lip" (picture frames):
d = opSubSmooth(d, hole, 0.02);       // small k: sharp cut
d = opSubSmooth(d, hole, 0.20);       // large k: rounded inbox edges
```

⚠️ Smooth ops make the result a **bound**, not exact distance. With `k` ≤ 0.2 the standard march loop is fine; larger `k` wants a 0.7–0.9 step scale (see [sdf-tricks](sdf-tricks.md)).

## Performance

- `smin` is ~6 ALU ops over `min` — negligible; the cost is in `map` evaluations, not op choice.
- Big CSG trees: prune by bounding boxes before blending (`if (max(abs(p.x) - 4.0, 0.0) > 2.0) skip…`), and let the early-out in `min` short-circuit (WGSL evaluates both sides — reorder so the cheap/most-likely-nearest comes first, or guard with `if`).

## Combine with

- [sdf-3d](sdf-3d.md) — primitives to combine
- [sdf-tricks](sdf-tricks.md) — domain distortions orthogonal to CSG
- [domain-repetition](domain-repetition.md) — repeated CSG cells (windows, teeth)
- [lighting-model](lighting-model.md) — materials behind the ids
