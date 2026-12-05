# Analytic Ray Tracing

Exact ray–primitive intersections instead of marching. Sharp silhouettes, perfect spheres, true mirror reflections — at the cost of "scene = list of primitives, not arbitrary fields".

## Use cases

- Mirror balls, glass, gemstones — where surface quality is the subject
- Ground planes and skies behind ray-marched content
- The bounce loop for [path-tracing-gi](path-tracing-gi.md)

## Core idea

Each primitive answers "at what `t` does the ray `ro + t·rd` hit me, and what's the normal there". Keep the closest positive `t`. Reflections are a loop: shade, reflect the ray, repeat.

## Implementation

```wgsl
// Sphere: returns t or -1. Solve |ro + t·rd - c|² = r².
fn iSphere(ro: vec3f, rd: vec3f, c: vec3f, r: f32) -> f32 {
    let oc = ro - c;
    let b = dot(oc, rd);
    let cq = dot(oc, oc) - r * r;
    let h = b * b - cq;                       // disc²  (rd normalized)
    if (h < 0.0) { return -1.0; }
    let t = -b - sqrt(h);
    return select(t, -1.0, t < 0.001);
}

// Plane y = h: returns t or -1
fn iPlane(ro: vec3f, rd: vec3f, h: f32) -> f32 {
    let t = (h - ro.y) / rd.y;
    return select(t, -1.0, t < 0.001);
}

// Axis-aligned box (slab test): returns tmin of entry, -1 on miss.
// Uses the SAFE division — no inf/nan surprises on axis-aligned rays:
fn iBox(ro: vec3f, rd: vec3f, rad: vec3f) -> f32 {
    let rr = ro / rad;
    let dd = rd / rad;
    let k = abs(dd);
    let t1 = -rr + k;                          // entry distances per axis
    let t2 = -rr - k;                          // exit distances per axis
    let tN = max(max(t1.x, t1.y), t1.z);       // entry = max of entries
    let tF = min(min(t2.x, t2.y), t2.z);       // exit  = min of exits
    if (tN > tF || tF < 0.0) { return -1.0; }
    return select(tN, tF, tN < 0.001);         // inside the box → use exit
}

// Triangle (Möller–Trumbore), two-sided:
fn iTriangle(ro: vec3f, rd: vec3f, v0: vec3f, v1: vec3f, v2: vec3f) -> f32 {
    let v10 = v1 - v0;
    let v20 = v2 - v0;
    let p = cross(rd, v20);
    let det = dot(v10, p);
    if (abs(det) < 1e-8) { return -1.0; }
    let inv = 1.0 / det;
    let tv = ro - v0;
    let u = dot(tv, p) * inv;
    if (u < 0.0 || u > 1.0) { return -1.0; }
    let q = cross(tv, v10);
    let v = dot(rd, q) * inv;
    if (v < 0.0 || u + v > 1.0) { return -1.0; }
    let t = dot(v20, q) * inv;
    return select(t, -1.0, t < 0.001);
}

fn nSphere(p: vec3f, c: vec3f) -> vec3f { return normalize(p - c); }
fn nPlane() -> vec3f { return vec3f(0.0, 1.0, 0.0); }
fn nBox(p: vec3f) -> vec3f {                          // outward normal on the box surface:
    let a = abs(p);
    if (a.x >= a.y && a.x >= a.z) { return vec3f(sign(p.x), 0.0, 0.0); }
    if (a.y >= a.z)               { return vec3f(0.0, sign(p.y), 0.0); }
    return vec3f(0.0, 0.0, sign(p.z));
}
```

## Full template

Three spheres — mirror, diffuse, glossy — over a plane, two reflection bounces:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn iSphere(ro: vec3f, rd: vec3f, c: vec3f, r: f32) -> f32 {
    let oc = ro - c;
    let b = dot(oc, rd);
    let cq = dot(oc, oc) - r * r;
    let h = b * b - cq;
    if (h < 0.0) { return -1.0; }
    let t = -b - sqrt(h);
    return select(t, -1.0, t < 0.001);
}
fn iPlane(ro: vec3f, rd: vec3f, h: f32) -> f32 {
    let t = (h - ro.y) / rd.y;
    return select(t, -1.0, t < 0.001);
}

fn scene(ro: vec3f, rd: vec3f) -> vec4f {          // returns (t, matId, u, v); u,v = params
    var best = vec4f(1e9, 0.0, 0.0, 0.0);
    let t1 = iSphere(ro, rd, vec3f(-1.2, 0.8, 0.0), 0.8);
    if (t1 > 0.0 && t1 < best.x) { best = vec4f(t1, 1.0, 0.0, 0.0); }        // mirror
    let t2 = iSphere(ro, rd, vec3f(1.0, 0.6, -0.4), 0.6);
    if (t2 > 0.0 && t2 < best.x) { best = vec4f(t2, 2.0, 0.0, 0.0); }        // diffuse
    let t3 = iPlane(ro, rd, 0.0);
    if (t3 > 0.0 && t3 < best.x) { best = vec4f(t3, 3.0, 0.0, 0.0); }        // floor
    return select(best, vec4f(-1.0, 0.0, 0.0, 0.0), best.x > 1e8);
}

fn sky(rd: vec3f) -> vec3f {
    return mix(vec3f(0.7, 0.8, 0.92), vec3f(0.22, 0.35, 0.62), max(rd.y, 0.0));
}

fn shade(pos: vec3f, n: vec3f, rd: vec3f, id: f32) -> vec3f {
    let sun = normalize(vec3f(0.6, 0.75, 0.4));
    let dif = clamp(dot(n, sun), 0.0, 1.0);
    let refl = reflect(rd, n);
    let spe = pow(clamp(dot(refl, sun), 0.0, 1.0), 32.0) * select(0.0, 1.0, dif > 0.0);
    if (id < 1.5) { return vec3f(0.95) * sky(refl); }                        // mirror: pure sky bounces
    if (id < 2.5) { return vec3f(0.85, 0.25, 0.2) * (0.2 + 0.8 * dif) + 0.4 * spe; }
    return vec3f(0.55, 0.5, 0.45) * (0.35 + 0.65 * dif) + 0.1 * spe;         // floor
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let a = 0.5 * U.time_frame.x;
    let ro = vec3f(3.4 * sin(a), 1.8, 3.4 * cos(a));
    let ta = vec3f(0.0, 0.7, 0.0);
    let ww = normalize(ta - ro);
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    var col = vec3f(0.0);
    var throughput = vec3f(1.0);
    var ray = rd; var org = ro;

    for (var bounce = 0; bounce < 3; bounce++) {          // ADJUST: bounces ≤ 3
        let hit = scene(org, ray);
        if (hit.x < 0.0) { col += throughput * sky(ray); break; }
        let pos = org + ray * hit.x;
        var n = vec3f(0.0, 1.0, 0.0);
        if (hit.y < 1.5)      { n = normalize(pos - vec3f(-1.2, 0.8, 0.0)); }   // mirror sphere
        else if (hit.y < 2.5) { n = normalize(pos - vec3f(1.0, 0.6, -0.4)); }   // diffuse sphere
        let local = shade(pos, n, ray, hit.y);
        col += throughput * local;
        // continue only from the mirror sphere:
        let isMirror = hit.y < 1.5;
        throughput *= select(vec3f(0.0), vec3f(0.85), isMirror);
        if (!isMirror) { break; }
        ray = reflect(ray, n);
        org = pos + n * 0.002;                            // offset to avoid self-hit
    }

    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Refraction (glass)**: `refract(rd, n, 1.0/eta)` + total-internal-reflection check (`refract` returns zero vector) + two interface crossings per wall. Budget: 4–6 segments.
- **Animation by parametric move**: animate sphere centers with time — analytic tracers handle moving primitives for free (no BVH rebuild).
- **Mixed scenes**: intersect analytic primitives first; if hit, clamp the marching domain (`tMax = tAnalytic`) — see [ray-marching](ray-marching.md).
- **Antialiasing**: analytic edges are hard edges — see [anti-aliasing](anti-aliasing.md).

## Performance

- Per-primitive cost is fixed (no steps), so cost scales with primitives × bounces, not with scene distance — the opposite trade from marching.
- Sort/branch by bounding spheres if you exceed ~12 primitives; beyond that, this approach wants a BVH (out of scope for single-pass shaders).
- The `select(t, -1.0, t < eps)` guard everywhere avoids the classic behind-camera and self-intersection hits.

## Combine with

- [path-tracing-gi](path-tracing-gi.md) — the stochastic generalization of the bounce loop
- [ray-marching](ray-marching.md) — hybrid scenes
- [lighting-model](lighting-model.md) — richer `shade()`
- [atmospheric-scattering](atmospheric-scattering.md) — replace `sky()` with a physical atmosphere
