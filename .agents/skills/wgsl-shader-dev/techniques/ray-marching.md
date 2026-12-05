# Ray Marching

Sphere tracing: walk along the ray by "how far can I go without hitting anything" — the distance the SDF hands you for free. This file is the loop, its safety rails, and its optimizations; SDFs live in [sdf-3d](sdf-3d.md).

## Use cases

- Every procedural 3D scene without geometry buffers
- Volumetrics outer loop, terrain marching (adapted), shadow rays
- Anything where a miss-condition render (sky background) is acceptable

## Core idea

At point `p`, the SDF value `h` is the radius of the largest empty sphere around `p`. Step exactly `h`, repeat, until `h` is under a pixel-sized epsilon (hit) or `t` exceeds a max distance (miss). Convergence is geometric — step sizes double as you leave surfaces behind.

## Implementation

```wgsl
// map() -> f32 must be a lower bound of true distance (exact SDFs are; see caveats)
fn march(ro: vec3f, rd: vec3f) -> f32 {
    var t = 0.02;                                  // start off the near plane (avoids self-hit)
    for (var i = 0; i < 96; i++) {                 // ADJUST: ≤128 for soft scenes, ≤64 for hard
        let h = map(ro + rd * t);
        if (h < 0.0008 * t) { return t; }          // RELATIVE epsilon — pixel-size scales with distance
        t += h;
        if (t > 24.0) { break; }                   // ADJUST: far bound
    }
    return -1.0;                                   // miss
}
```

Details that separate "works" from "looks right":

- **Relative epsilon** `0.0008 * t`: a constant epsilon makes distant surfaces sparkle and near surfaces over-step. This one line is most of the tuning.
- **`t = 0.02` start**: never 0 — the camera sits inside its own near-field geometry after rotations.
- **Step cap inside the loop** (the `t > 24` break): without it, grazing rays burn all 96 steps at every pixel.

## Full template

Minimal complete scene — sphere + ground, sun, fog — the skeleton to grow scenes from (swap `map`, keep everything else):

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn map(p: vec3f) -> f32 {
    let blob = length(p - vec3f(0.0, 0.8, 0.0)) - 0.8;
    return min(blob, p.y);                          // ground plane
}

fn calcNormal(p: vec3f) -> vec3f {
    const EPS = 0.0015;
    let k = vec2f(1.0, -1.0);
    return normalize(k.xyy * map(p + k.xyy * EPS) +
                     k.yyx * map(p + k.yyx * EPS) +
                     k.yxy * map(p + k.yxy * EPS) +
                     k.xxx * map(p + k.xxx * EPS));
}

fn softShadow(ro: vec3f, rd: vec3f) -> f32 {        // shadow-techniques.md
    var res = 1.0; var t = 0.02;
    for (var i = 0; i < 24; i++) {
        let h = map(ro + rd * t);
        res = min(res, 8.0 * h / t);
        t += clamp(h, 0.02, 0.4);
        if (res < 0.005 || t > 12.0) { break; }
    }
    return clamp(res, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let a = 0.7 * U.time_frame.x;
    let ro = vec3f(3.2 * sin(a), 1.7, 3.2 * cos(a));
    let ta = vec3f(0.0, 0.7, 0.0);
    let ww = normalize(ta - ro);
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    var t = 0.02;
    var hit = false;
    for (var i = 0; i < 96; i++) {
        let h = map(ro + rd * t);
        if (h < 0.0008 * t) { hit = true; break; }
        t += h;
        if (t > 24.0) { break; }
    }

    var col = mix(vec3f(0.75, 0.83, 0.92), vec3f(0.28, 0.42, 0.66), max(rd.y, 0.0));   // sky
    if (hit) {
        let pos = ro + rd * t;
        let n = calcNormal(pos);
        let sunDir = normalize(vec3f(0.55, 0.7, 0.35));
        let sh = softShadow(pos + n * 0.01, sunDir);
        let dif = clamp(dot(n, sunDir), 0.0, 1.0) * sh;
        let amb = 0.5 + 0.5 * n.y;
        col = vec3f(0.8, 0.35, 0.28) * (0.18 * amb + 1.05 * dif);
        col = mix(col, vec3f(0.75, 0.83, 0.92), 1.0 - exp(-0.02 * t * t));   // fog
    }
    col = col / (1.0 + col);                        // cheap tonemap — post-processing.md has real ones
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

```wgsl
// Bounding-volume early-out — skip empty air before the scene:
let bb = 0.5 * sdBox(ro + rd * tMid - center, size);   // wrap map() in a box test per big object

// Over-relaxation — converges much faster around grazing rays.
// λ ADJUST: 0 = plain sphere tracing, 0.5–0.7 = fast but can overshoot thin walls.
var c = h0 * 0.5;                        // h0 = first map() value
t += c;
for (var i = 1; i < 96; i++) {
    let h = map(ro + rd * t);
    if (h < 0.0008 * t) { return t; }
    c = h + c * 0.627;                   // λ
    t += c;
    if (t > 24.0) { break; }
}

// Heightfield (terrain) march — linear steps + binary refine, since h() is a height not a distance:
var t = 0.0;
for (var i = 0; i < 200; i++) {                     // ADJUST: coarse steps
    let pos = ro + rd * t;
    let dh = pos.y - terrainHeight(pos.xz);
    if (dh < 0.002 * t) { break; }
    if (rd.y > 0.0 && pos.y > 60.0) { return -1.0; }
    t += max(0.02, 0.4 * dh);                       // step ∝ clearance; slope-bounded
}
var lo = max(t - lastStep, 0.0); var hi = t;        // 6-step binary refine
for (var i = 0; i < 6; i++) {
    let mid = 0.5 * (lo + hi);
    if (ro.y + rd.y * mid > terrainHeight((ro + rd * mid).xz)) { lo = mid; } else { hi = mid; }
}
t = 0.5 * (lo + hi);
// full version in terrain-rendering.md
```

Caveats that cause 90% of marching bugs:

- **Displacement/twist/smooth-booleans break exactness** — the returned value is a *bound*: divide the step by your distortion factor ([sdf-tricks](sdf-tricks.md), [csg-boolean-operations](csg-boolean-operations.md)).
- **Repetition is safe** if you fold *before* evaluating (nearest-instance property, [domain-repetition](domain-repetition.md)).
- **Never `return 0.0` from map** — zero makes steps halt everywhere (degenerate infinite loop risk).

## Performance

- Cost ≈ steps × map-cost × pixels. Levers in order of impact: max steps, early far-break, bounding volumes, cheaper `map` (cheap-first ordering, skip-cells), then epsilon/step tricks.
- 96 steps is a soft-scene number; architectural (hard-surface) scenes converge in 40–60.
- Render volumetrics/shadows at reduced resolution — they tolerate upsampling far better than primary rays.

## Combine with

- [sdf-3d](sdf-3d.md) — what you're marching through
- [normal-estimation](normal-estimation.md) — the hit → normal step
- [shadow-techniques](shadow-techniques.md) — the same loop pointed at the light
- [ambient-occlusion](ambient-occlusion.md) — distance-field AO, no extra rays
- [volumetric-rendering](volumetric-rendering.md) — outer fog loop over the primary ray
