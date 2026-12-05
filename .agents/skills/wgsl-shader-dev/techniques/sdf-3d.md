# 3D Signed Distance Fields

Distance functions in 3D — the material that ray marching sculpts with. This file is the primitive library plus the combine-with-materials pattern; the marching loop itself lives in [ray-marching](ray-marching.md).

## Use cases

- Any procedural 3D scene without meshes: blobs, rooms, machines, terrain props
- Smooth organic blending impossible with polygon booleans
- Cheap LOD-free scenes: distance evaluation adapts detail to screen size automatically

## Core idea

Same contract as 2D: negative inside. Combine with `min` (union), blend with smooth `min`. Materials travel alongside distances as an id (`vec2f(d, id)`), blended with the same weights.

## Implementation

```wgsl
fn sdSphere(p: vec3f, r: f32) -> f32 { return length(p) - r; }

fn sdBox(p: vec3f, b: vec3f) -> f32 {                    // b = half extents
    let q = abs(p) - b;
    return length(max(q, vec3f(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0);
}

fn sdTorus(p: vec3f, t: vec2f) -> f32 {                  // t = (major r, tube r)
    let q = vec2f(length(p.xz) - t.x, p.y);
    return length(q) - t.y;
}

fn sdCapsule(p: vec3f, a: vec3f, b: vec3f, r: f32) -> f32 {
    let pa = p - a; let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h) - r;
}

fn sdOctahedron(p: vec3f, s: f32) -> f32 {
    let q = abs(p);                          // params are immutable — use a copy
    return (q.x + q.y + q.z - s) * 0.57735027;
}

fn sdGround(p: vec3f) -> f32 { return p.y; }             // infinite y=0 plane

fn smin(a: f32, b: f32, k: f32) -> f32 {                 // k ADJUST: blend radius, 0.05..0.5
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

fn opU(a: vec2f, b: vec2f) -> vec2f { return select(a, b, b.x < a.x); }   // union keeping material id
```

A scene function with materials — the pattern everything else consumes:

```wgsl
fn map(p: vec3f) -> vec2f {
    var res = vec2f(sdGround(p), 1.0);                              // material 1: ground
    let t = U.time_frame.x;
    let blob  = sdSphere(p - vec3f(0.0, 1.0, 0.0), 0.8);
    let bar   = sdBox(rotY(t * 0.5) * (p - vec3f(0.0, 1.0, 0.0)), vec3f(0.9, 0.25, 0.25));
    res = opU(res, vec2f(smin(blob, bar, 0.25), 2.0));              // material 2: sculpture
    return res;
}
```

## Full template

A complete minimal scene: march, shade with lambert + AO, sky background. (~The base for half the other technique files.)

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn sdSphere(p: vec3f, r: f32) -> f32 { return length(p) - r; }
fn sdBox(p: vec3f, b: vec3f) -> f32 {
    let q = abs(p) - b;
    return length(max(q, vec3f(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0);
}
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}
fn opU(a: vec2f, b: vec2f) -> vec2f { return select(a, b, b.x < a.x); }

fn rotY(a: f32) -> mat4x4f {          // see matrix-transform.md
    let s = sin(a); let c = cos(a);
    return mat4x4f(vec4f(c, 0.0, -s, 0.0), vec4f(0.0, 1.0, 0.0, 0.0),
                   vec4f(s, 0.0,  c, 0.0), vec4f(0.0, 0.0, 0.0, 1.0));
}

fn map(p: vec3f) -> vec2f {
    var res = vec2f(p.y, 1.0);                                      // material 1: ground
    let t = U.time_frame.x;
    let blob  = sdSphere(p - vec3f(0.0, 1.0, 0.0), 0.8);
    let bar   = sdBox(rotY(t * 0.5) * (p - vec3f(0.0, 1.0, 0.0)), vec3f(0.9, 0.25, 0.25));
    res = opU(res, vec2f(smin(blob, bar, 0.25), 2.0));              // material 2: sculpture
    return res;
}

fn calcNormal(p: vec3f) -> vec3f {     // see normal-estimation.md (tetrahedron variant there)
    const EPS = 0.0015;
    let e = vec3f(EPS, 0.0, 0.0);
    return normalize(vec3f(map(p + e.xyy).x - map(p - e.xyy).x,
                           map(p + e.yxy).x - map(p - e.yxy).x,
                           map(p + e.yyx).x - map(p - e.yyx).x));
}

fn march(ro: vec3f, rd: vec3f) -> vec2f {
    var t = 0.02;
    for (var i = 0; i < 96; i++) {                    // ADJUST: steps (≤128)
        let h = map(ro + rd * t);
        if (h.x < 0.0008 * t) { return vec2f(t, h.y); }
        t += h.x;
        if (t > 24.0) { break; }                      // ADJUST: max distance
    }
    return vec2f(-1.0, 0.0);
}

fn ao(p: vec3f, n: vec3f) -> f32 {                     // see ambient-occlusion.md
    var occ = 0.0; var sca = 1.0;
    for (var i = 0; i < 5; i++) {
        let h = 0.02 + 0.11 * f32(i);
        let d = map(p + h * n).x;
        occ += (h - d) * sca;
        sca *= 0.95;
    }
    return clamp(1.0 - 1.5 * occ, 0.0, 1.0);
}

fn sky(rd: vec3f) -> vec3f {
    return mix(vec3f(0.7, 0.8, 0.95), vec3f(0.25, 0.4, 0.7), max(rd.y, 0.0));
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    // orbit camera around origin
    let a = 0.6 * U.time_frame.x;
    let ro = vec3f(3.5 * sin(a), 1.8, 3.5 * cos(a));
    let ta = vec3f(0.0, 0.9, 0.0);
    let ww = normalize(ta - ro);
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);   // focal 1.7 ADJUST

    let hit = march(ro, rd);
    var col = sky(rd);
    if (hit.x > 0.0) {
        let pos = ro + rd * hit.x;
        let n   = calcNormal(pos);
        let sun = normalize(vec3f(0.6, 0.7, 0.4));
        let dif = clamp(dot(n, sun), 0.0, 1.0) * ao(pos, n);
        let amb = 0.5 + 0.5 * n.y;
        let mat = select(vec3f(0.25, 0.3, 0.25), vec3f(0.85, 0.35, 0.3), hit.y > 1.5);
        col = mat * (0.15 * amb * sky(n) + 1.1 * dif * vec3f(1.0, 0.9, 0.75));
        col = mix(col, sky(rd), 1.0 - exp(-0.02 * hit.x * hit.x));    // distance fog
    }
    // gentle tonemap so the template survives bright edits
    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- Ground that's not flat: `sdGround` → `p.y - terrainHeight(p.xz)` — but then distances are only bounds; see [terrain-rendering](terrain-rendering.md) for safe marching.
- Antialiasing silhouettes: see [anti-aliasing](anti-aliasing.md) (ray-marched edges need extra care — render at 2x or track minimum distance).
- Repeated instances: wrap `p` before `map`, see [domain-repetition](domain-repetition.md).

## Performance

- Order `map()` cheap-first; the plane check first rejects most rays quickly via the `t > 24` break.
- Every extra SDF in `map()` costs ×steps. 96 steps × 6 primitives ≈ 576 evaluations/pixel — fine on desktop GPUs at 1080p, halve steps for mobile.
- Skip shadow rays in drafts; add them last ([shadow-techniques](shadow-techniques.md)).

## Combine with

- [ray-marching](ray-marching.md) — the loop and its optimizations
- [normal-estimation](normal-estimation.md) — cheaper tetrahedron normals
- [ambient-occlusion](ambient-occlusion.md), [shadow-techniques](shadow-techniques.md), [lighting-model](lighting-model.md)
- [sdf-tricks](sdf-tricks.md) — displacement, twist, onion, holes
