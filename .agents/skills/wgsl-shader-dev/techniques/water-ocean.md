# Water & Ocean

Sum-of-sines (or Gerstner) waves for shape, analytic normals, Fresnel between sky and deep water, sun glints, foam on crests. The classic raymarched ocean — one of the most satisfying scenes to tune.

## Use cases

- Open ocean, lakes, rivers viewed from above
- Island scenes with [terrain-rendering](terrain-rendering.md)
- Stylized toon water (same structure, flatter waves, quantized bands)

## Core idea

Heightfield from a handful of directional waves; the normal comes from the *analytic* gradient computed in the same pass (never finite-difference — that's 3× the evaluations). Color = Fresnel blend of sky reflection and deep water, plus a sharp specular sun glint. March like any heightfield ([terrain-rendering](terrain-rendering.md)).

## Implementation

```wgsl
// Wave set as data: (dir.x, dir.y, frequency k, amplitude). dir must be normalized.
// Returns height; writes the analytic gradient through an out-param.
fn waveH(p: vec2f, t: f32, grad: ptr<function, vec2f>) -> f32 {
    var waves = array<vec4f, 4>(
        vec4f( 0.958, 0.287, 0.16, 0.45),       // ADJUST: dir, k, amp per wave
        vec4f(-0.659, 0.753, 0.19, 0.35),
        vec4f( 0.832, -0.555, 0.38, 0.20),
        vec4f(-0.406, -0.914, 0.74, 0.10));
    var h = 0.0;
    var g = vec2f(0.0);
    for (var i = 0; i < 4; i++) {
        let w = waves[i];
        let speed = 4.0 + 0.5 * f32(i);          // ADJUST: phase speed per wave
        let ph = w.z * (dot(w.xy, p) - speed * t);
        h += w.w * sin(ph);
        g += w.w * w.z * w.xy * cos(ph);         // dh/dp = Σ amp·k·dir·cos
    }
    *grad = g;
    return h;
}

// Gerstner sharpening (optional): also displace horizontally toward crests.
// Add per wave:  disp.xz += (steepness/k) · dir · cos(ph)   and gradient terms —
// pointier peaks; keep Σ steepness < 1 or loops self-intersect.
```

Marching is the terrain pattern (linear probe, waves are smooth so it converges fast) — intersect before any terrain so the water clips the land:

```wgsl
// inside the per-pixel flow:
var g = vec2f(0.0);
var hit = false;
var hitPos = vec3f(0.0);
for (var i = 0; i < 80; i++) {                    // ADJUST: ≤ 100 steps
    let t = 1.0 + f32(i) * 0.25;
    let pos3 = ro + rd * t;
    if (pos3.y < -2.0) { break; }                 // below the troughs: miss
    let h = waveH(pos3.xz, t, &g);
    if (pos3.y < h) { hit = true; hitPos = pos3; break; }
}
```

## Full template

Self-contained: sky, Fresnel water, sun glint, foam on crests:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn hash21(p: vec2f) -> f32 {
    let q = vec2u(vec2i(floor(p)));
    return f32(hash_u(q.x ^ hash_u(q.y))) / 4294967296.0;
}
fn hash_u(x: u32) -> u32 {
    var h = x;
    h = h ^ (h >> 16u); h = h * 0x7feb352du;
    h = h ^ (h >> 15u); h = h * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return h;
}

fn waveH(p: vec2f, t: f32, grad: ptr<function, vec2f>) -> f32 {
    var waves = array<vec4f, 4>(
        vec4f( 0.958, 0.287, 0.16, 0.45),
        vec4f(-0.659, 0.753, 0.19, 0.35),
        vec4f( 0.832, -0.555, 0.38, 0.20),
        vec4f(-0.406, -0.914, 0.74, 0.10));
    var h = 0.0;
    var g = vec2f(0.0);
    for (var i = 0; i < 4; i++) {
        let w = waves[i];
        let speed = 4.0 + 0.5 * f32(i);
        let ph = w.z * (dot(w.xy, p) - speed * t);
        h += w.w * sin(ph);
        g += w.w * w.z * w.xy * cos(ph);
    }
    *grad = g;
    return h;
}

fn skyColor(rd: vec3f, sun: vec3f) -> vec3f {
    let horizon = vec3f(0.65, 0.75, 0.88);
    let zenith = vec3f(0.15, 0.3, 0.6);
    return mix(horizon, zenith, max(rd.y, 0.0))
         + vec3f(1.2, 1.0, 0.7) * pow(max(dot(rd, sun), 0.0), 64.0);
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let t = U.time_frame.x;
    let sun = normalize(vec3f(-0.4, 0.3, 0.5));
    let ro = vec3f(0.0, 2.5, -6.0);
    let ww = normalize(vec3f(0.0, -0.25, 1.0));
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    // march
    var hit = false;
    var g = vec2f(0.0);
    var hitPos = vec3f(0.0);
    for (var i = 0; i < 80; i++) {
        let tt = 1.0 + f32(i) * 0.25;
        let pos3 = ro + rd * tt;
        if (pos3.y < -2.0) { break; }
        let h = waveH(pos3.xz, t, &g);
        if (pos3.y < h) { hit = true; hitPos = pos3; break; }
    }

    var col = skyColor(rd, sun);
    if (hit) {
        let h = waveH(hitPos.xz, t, &g);
        let n = normalize(vec3f(-g.x, 1.0, -g.y));
        let refl = reflect(rd, n);
        let skyRef = skyColor(vec3f(refl.x, abs(refl.y), refl.z), sun);   // abs: don't reflect the void

        let fres = 0.02 + 0.98 * pow(1.0 - max(dot(n, -rd), 0.0), 5.0);   // water F0 = 0.02
        let deep = vec3f(0.02, 0.12, 0.18) * (0.5 + 0.5 * sun.y);
        var water = mix(deep, skyRef, fres);

        // sun glint
        water += vec3f(1.5, 1.2, 0.8) * pow(max(dot(refl, sun), 0.0), 400.0) * 3.0;

        // foam on sharp crests
        let crest = smoothstep(0.55, 0.9, length(g));
        let foamNoise = hash21(hitPos.xz * 8.0);
        water = mix(water, vec3f(0.9), crest * smoothstep(0.3, 0.7, foamNoise) * 0.6);

        col = water;
    }
    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Gerstner sharpening**: displace horizontally toward crests per wave (`disp.xz += (steepness/k)·dir·cos(ph)`); keep Σ steepness < 1 or the surface self-intersects.
- **Detail gradients near camera**: add 2 scrolling high-frequency noise octaves to `g` when `t < 20` — sparkle without extra march steps.
- **Toon water**: quantize `fres` and `crest` into 3 bands with `floor` — flat color steps, outline where height crosses band planes.
- **Underwater**: when `ro.y < waveH(ro.xz)`, invert the march; depth-attenuated blue + animated voronoi caustics ([voronoi-cellular-noise](voronoi-cellular-noise.md)).
- **Rain ripples**: expanding rings from hash-selected points added to the height — [procedural-2d-pattern](procedural-2d-pattern.md) machinery.

## Performance

- 4 waves × 80 steps ≈ 320 sin/cos per pixel worst case — the standard budget. Drop the highest-frequency wave beyond `t > 40` for free LOD.
- The analytic gradient rides along free (same sines); finite differencing the height would triple wave evaluations.
- The whole template is fetch-free — pure ALU. Good first test on weak GPUs.

## Combine with

- [terrain-rendering](terrain-rendering.md) — islands, beaches, cliffs
- [atmospheric-scattering](atmospheric-scattering.md) — real sky behind the reflections
- [texture-mapping-advanced](texture-mapping-advanced.md) — scrolling detail normals
- [volumetric-rendering](volumetric-rendering.md) — sea mist and spray
