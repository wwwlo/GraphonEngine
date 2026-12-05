# Path Tracing & Global Illumination

Stochastic light transport: shoot random rays, accumulate many frames. One bounce of indirect light per pixel per frame turns the "CG look" into the "GI look" — color bleeding, soft area shadows, natural falloff.

## Use cases

- Archviz-style stills (accumulated over hundreds of frames)
- Live previews with 1–2 samples per frame (noisy but honest)
- Reference renders to tune cheaper approximations against

## Core idea

At each hit: choose a random direction by the BRDF, multiply throughput by the BRDF weight, repeat for ≤ 3 bounces, add emitted light. The randomness averages out over accumulated frames — temporal accumulation (ping-pong, see [multipass-buffer](multipass-buffer.md)) is what makes it usable; without it you get living noise (which can also be a look).

## Implementation — the moving parts

```wgsl
// RNG: PCG — integer, reproducible, GPU-native. NEVER fract(sin(…)) hashes here.
struct Rng { state: u32 }
fn rngNext(r: ptr<function, Rng>) -> u32 {
    r.state = r.state * 747796405u + 2891336453u;
    let w = ((r.state >> ((r.state >> 28u) + 4u)) ^ r.state) * 277803737u;
    return (w >> 22u) ^ w;
}
fn rngF32(r: ptr<function, Rng>) -> f32 { return f32(rngNext(r)) / 4294967296.0; }
fn rngInUnitDisk(r: ptr<function, Rng>) -> vec2f {
    let a = 6.2831853 * rngF32(r);
    let rad = sqrt(rngF32(r));
    return rad * vec2f(cos(a), sin(a));
}

// Cosine-weighted hemisphere sampling — importance-samples Lambert for free:
fn cosineDirection(n: vec3f, r: ptr<function, Rng>) -> vec3f {
    let uv = rngInUnitDisk(r);
    let disk = sqrt(1.0 - uv.y * uv.y);
    let w = n;
    let u = normalize(cross(select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(w.x) > 0.9), w));
    let v = cross(w, u);
    return normalize(u * uv.x + v * disk + w * uv.y);
}
```

The bounce loop (scene intersection from [analytic-ray-tracing](analytic-ray-tracing.md)):

```wgsl
fn radiance(ro: vec3f, rd: vec3f, seed: u32) -> vec3f {
    var r: Rng;
    r.state = seed;
    var col = vec3f(0.0);
    var throughput = vec3f(1.0);
    var org = ro; var dir = rd;

    for (var bounce = 0; bounce < 3; bounce++) {          // ADJUST: ≤ 3 bounces
        let hit = scene(org, dir);
        if (hit.x < 0.0) { col += throughput * sky(dir); break; }
        let pos = org + dir * hit.x;
        let n = sphereNormal(pos, hit);                   // from your scene()
        let mat = albedoOf(hit);                          // your materials

        col += throughput * emitted(hit);                 // lights = emissive materials

        // Lambertian bounce (the GI workhorse):
        dir = cosineDirection(n, &r);
        org = pos + n * 0.002;
        throughput *= mat;                                // albedo/π and cos() cancel vs cosine pdf
        // Russian roulette after bounce 1 (unbiased early-out):
        if (bounce > 0) {
            let pSurvive = clamp(max(throughput.r, max(throughput.g, throughput.b)), 0.05, 0.95);
            if (rngF32(&r) > pSurvive) { break; }
            throughput /= pSurvive;
        }
    }
    return col;
}
```

## Full template

One-sample-per-frame path tracer with temporal accumulation via ping-pong — needs the two-texture harness from [multipass-buffer](multipass-buffer.md). The trace pass:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var prevFrame : texture_2d<f32>;         // accumulated history
@group(0) @binding(2) var smp : sampler;

struct Rng { state: u32 }
fn rngF32(r: ptr<function, Rng>) -> f32 {
    r.state = r.state * 747796405u + 2891336453u;
    let w = ((r.state >> ((r.state >> 28u) + 4u)) ^ r.state) * 277803737u;
    return f32((w >> 22u) ^ w) / 4294967296.0;
}

var<private> SPHERES = array<vec4f, 3>(                        // xyz = center, w = radius
    vec4f(-1.3, 0.7, 0.0, 0.7),
    vec4f( 1.2, 0.6, -0.3, 0.6),
    vec4f( 0.0, 0.5,  1.4, 0.5));                              // [2] is the emissive light

fn iSphere(ro: vec3f, rd: vec3f, c: vec3f, r: f32) -> f32 {
    let oc = ro - c;
    let b = dot(oc, rd);
    let h = b * b - (dot(oc, oc) - r * r);
    if (h < 0.0) { return -1.0; }
    let t = -b - sqrt(h);
    return select(t, -1.0, t < 0.001);
}
fn iPlane(ro: vec3f, rd: vec3f, h: f32) -> f32 {
    let t = (h - ro.y) / rd.y;
    return select(t, -1.0, t < 0.001);
}

struct Hit { t: f32, id: i32 }
fn scene(ro: vec3f, rd: vec3f) -> Hit {
    var best = Hit(1e9, -1);
    for (var i = 0; i < 3; i++) {
        let t = iSphere(ro, rd, SPHERES[i].xyz, SPHERES[i].w);
        if (t > 0.0 && t < best.t) { best = Hit(t, i); }
    }
    let tp = iPlane(ro, rd, 0.0);
    if (tp > 0.0 && tp < best.t) { best = Hit(tp, 3); }
    return best;
}
fn albedoOf(id: i32) -> vec3f {
    return select(vec3f(0.75, 0.72, 0.68),                     // floor (id 3)
           select(vec3f(0.9, 0.3, 0.2), vec3f(0.25, 0.5, 0.85), id == 0),  // red | blue sphere
           id < 3);
}
fn sky(rd: vec3f) -> vec3f {
    return mix(vec3f(1.6, 1.7, 1.9), vec3f(0.15, 0.25, 0.5), max(rd.y, 0.0) * 0.9);
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let uv     = fragPx * U.resolution.zw;

    let frame = U.time_frame.y;
    var r: Rng;
    r.state = u32(fragPx.x) * 1973u + u32(fragPx.y) * 9277u + u32(frame) * 26699u + 1u;

    // jittered AA: each frame samples a different sub-pixel position
    let j = vec2f(rngF32(&r), rngF32(&r)) - 0.5;
    let f = vec2f(fragPx.x, res.y - fragPx.y) + j;
    let p = (2.0 * f - res) / res.y;

    let a = 0.4 * U.time_frame.x;
    let ro = vec3f(3.4 * sin(a), 1.9, 3.4 * cos(a));
    let ta = vec3f(0.0, 0.6, 0.0);
    let ww = normalize(ta - ro);
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    // trace (inline bounce loop — see "the moving parts" above for the annotated version)
    var col = vec3f(0.0);
    var tp = vec3f(1.0);
    var org = ro; var dir = rd;
    for (var bounce = 0; bounce < 3; bounce++) {
        let hit = scene(org, dir);
        if (hit.id < 0) { col += tp * sky(dir); break; }
        let pos = org + dir * hit.t;
        var n = vec3f(0.0, 1.0, 0.0);
        if (hit.id < 3) { n = normalize(pos - SPHERES[hit.id].xyz); }
        col += tp * select(vec3f(0.0), vec3f(6.0, 5.5, 4.5), hit.id == 2) * step(0.0, dot(n, -dir));
        // emissive: third sphere is a light source
        if (hit.id == 2) { break; }
        let alb = albedoOf(hit.id);
        let disk = rngF32(&r) * 6.2831853;
        let zr = sqrt(rngF32(&r));
        let tangent = normalize(cross(select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 0.0, 1.0), abs(n.y) > 0.9), n));
        let bitan = cross(n, tangent);
        dir = normalize(tangent * (cos(disk) * sqrt(1.0 - zr * zr)) +
                        bitan * (sin(disk) * sqrt(1.0 - zr * zr)) + n * zr);
        org = pos + n * 0.002;
        tp *= alb;
        if (bounce > 0) {
            let ps = clamp(max(tp.r, max(tp.g, tp.b)), 0.05, 0.95);
            if (rngF32(&r) > ps) { break; }
            tp /= ps;
        }
    }

    // temporal accumulation: new = 1 frame, history = N-1 frames
    let prev = textureLoad(prevFrame, vec2i(fragPx), 0).rgb;
    let accumN = min(frame, 400.0);                              // ADJUST: max accumulation
    var out = (prev * accumN + col) / (accumN + 1.0);
    out = out / (1.0 + out);                                     // tonemap AFTER accumulation
    return vec4f(pow(out, vec3f(1.0 / 2.2)), 1.0);
}
```

⚠️ The camera moves with time in this template — accumulated history smears while it moves. For stills, freeze `a`; for flythroughs, reset accumulation when the camera moves (feed an `accumReset` uniform and divide by 1 when set).

## Variants

- **Direct-light sampling** (NEE): at each bounce also shoot a shadow ray to a random point on an area light — noise collapses ~10×; the standard next step.
- **Metal/glossy**: with probability `F` (Fresnel), `dir = reflect(dir, n)` and jitter by roughness; else diffuse.
- **Denoise instead of accumulate**: bilateral/atrous filters in [post-processing](post-processing.md) trade bias for instant convergence.

## Performance

- Cost = bounces × scene tests + RNG (~5 ALU/sample). The budget ceiling: 3 bounces × 4 primitives is trivial; the accumulation texture traffic dominates at high resolutions.
- `vec2i(fragPx)` history fetch is exact — no resampling blur during accumulation (that's why this doesn't use `textureSample` on history).
- Fixed-point note: `min(frame, 400)` caps the divisor so late frames keep responding to change (e.g. your one animated parameter).

## Combine with

- [multipass-buffer](multipass-buffer.md) — the ping-pong harness this requires
- [analytic-ray-tracing](analytic-ray-tracing.md) — the `scene()` and primitive intersectors
- [post-processing](post-processing.md) — tonemap + denoise after accumulation
- [volumetric-rendering](volumetric-rendering.md) — participating media as a bounce type
