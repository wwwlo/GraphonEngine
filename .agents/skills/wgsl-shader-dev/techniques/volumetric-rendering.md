# Volumetric Rendering

Fog, smoke, clouds, god rays: integrate light along the ray through participating media instead of stopping at a surface. The signature "light in the air" look.

## Use cases

- Height fog and aerial depth in any 3D scene
- Smoke/fire columns, cloud flythroughs
- God rays / crepuscular light (shadow-mapped light shafts)

## Core idea

March the ray in fixed steps through the medium. Each step: sample density, compute how much light reaches that sample (a mini shadow march toward the light), accumulate

- **extinction**: `T *= exp(-density · σt · step)` — how much visibility remains
- **inscatter**: `col += T · density · lighting · σs · step` — light added from the medium

Jitter the start position by one step (per-pixel, re-randomized per frame) to turn banding into noise the eye tolerates.

## Implementation

```wgsl
// Beer-Lambert transmittance helpers
fn transmittance(density: f32, sigmaT: f32, dist: f32) -> f32 {
    return exp(-density * sigmaT * dist);
}
// "Powder" darkening — edges of dense media look darker before scattering kicks in
fn powder(d: f32) -> f32 { return 1.0 - exp(-2.0 * d); }

struct MarchResult { color: vec3f, transmittance: f32 }
```

The loop (fog+god-rays through a procedural medium, over any scene):

```wgsl
fn volumetric(ro: vec3f, rd: vec3f, tMaxScene: f32, sunDir: vec3f, seed: u32) -> MarchResult {
    var res: MarchResult;
    res.color = vec3f(0.0);
    res.transmittance = 1.0;

    let dist = min(tMaxScene, 20.0);              // ADJUST: medium extent
    const STEPS = 48;                             // ADJUST: ≤ 64
    let stepLen = dist / f32(STEPS);

    // blue-noise-ish jitter: hash of pixel + frame (re-jitter every frame → temporal AA smears it)
    var rnd = seed * 9781u;
    rnd = rnd ^ (rnd << 13u); rnd = rnd ^ (rnd >> 17u); rnd = rnd ^ (rnd << 5u);
    let jitter = f32(rnd % 1024u) / 1024.0;

    var t = stepLen * jitter;
    for (var i = 0; i < STEPS; i++) {
        let pos = ro + rd * t;

        let density = mediumDensity(pos);          // your medium, below
        if (density > 0.001) {
            // light transmittance: short march toward the sun (shadowed smoke)
            var lt = 0.1; var vis = 0.0;
            for (var j = 0; j < 4; j++) {          // ADJUST: 3–6 light steps
                vis += mediumDensity(pos + sunDir * lt);
                lt += 0.35;
            }
            let lightE = exp(-vis * 0.35) ;        // shadowing of this sample
            let sun = vec3f(1.0, 0.93, 0.8) * 2.0;
            let cosT = dot(rd, sunDir);
            let g = 0.55;                          // ADJUST: forward-scatter amount
            let hg = (1.0 - g * g) / (12.5663706 * pow(1.0 + g * g - 2.0 * g * cosT, 1.5));
            //       ^ Henyey-Greenstein phase

            let sigmaS = density * 0.9;            // ADJUST: scattering coeff
            let sigmaT = density * 1.1;            // ADJUST: extinction coeff (≥ σs)
            res.color += res.transmittance * sun * lightE * hg * sigmaS * stepLen;
            res.transmittance *= exp(-sigmaT * stepLen);
            if (res.transmittance < 0.01) { break; }   // early-out: opaque already
        }
        t += stepLen;
    }
    return res;
}
```

A medium is any density function; two staples:

```wgsl
// Height fog — analytic, no march needed (see Variants)
// Smoke column: noise wrapped by a shape falloff
fn mediumDensity(p: vec3f) -> f32 {
    let r = length(p.xz - vec2f(0.0));
    let shape = smoothstep(1.2, 0.2, r) * smoothstep(4.0, 1.0, p.y);   // vertical column
    let t = U.time_frame.x;
    let n = 0.6 * valueNoise3(p * 1.5 + vec3f(0.0, -t * 0.8, 0.0))
          + 0.4 * valueNoise3(p * 3.1 + vec3f(0.0, -t * 1.6, 7.0));    // rising, curling
    return clamp(shape * (n * 1.6 - 0.25), 0.0, 1.0);
}
```

## Full template

Scene + god rays, self-contained (paste `hash`/`valueNoise3` from [procedural-noise](procedural-noise.md) if not using the stub below):

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn hash13(p: vec3f) -> f32 {
    let q = vec3u(vec3i(floor(p)));
    var h = q.x ^ (q.y * 193u) ^ (q.z * 83492791u);
    h = h ^ (h >> 16u); h = h * 0x7feb352du; h = h ^ (h >> 15u); h = h * 0x846ca68bu; h = h ^ (h >> 16u);
    return f32(h) / 4294967296.0;
}
fn valueNoise3(p: vec3f) -> f32 {
    let i = floor(p); let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let n000 = hash13(i + vec3f(0.0, 0.0, 0.0)); let n100 = hash13(i + vec3f(1.0, 0.0, 0.0));
    let n010 = hash13(i + vec3f(0.0, 1.0, 0.0)); let n110 = hash13(i + vec3f(1.0, 1.0, 0.0));
    let n001 = hash13(i + vec3f(0.0, 0.0, 1.0)); let n101 = hash13(i + vec3f(1.0, 0.0, 1.0));
    let n011 = hash13(i + vec3f(0.0, 1.0, 1.0)); let n111 = hash13(i + vec3f(1.0, 1.0, 1.0));
    return mix(mix(mix(n000, n100, u.x), mix(n010, n110, u.x), u.y),
               mix(mix(n001, n101, u.x), mix(n011, n111, u.x), u.y), u.z);
}

fn mediumDensity(p: vec3f) -> f32 {
    let t = U.time_frame.x;
    let r = length(p.xz);
    let shape = smoothstep(1.1, 0.15, r) * smoothstep(4.0, 1.2, p.y);
    let n = 0.6 * valueNoise3(p * 1.5 + vec3f(0.0, -t * 0.8, 0.0))
          + 0.4 * valueNoise3(p * 3.1 + vec3f(0.0, -t * 1.6, 7.0));
    return clamp(shape * (n * 1.7 - 0.3), 0.0, 1.0);
}

fn sceneT(ro: vec3f, rd: vec3f) -> f32 {          // hard scene depth: ground plane
    let t = (0.0 - ro.y) / rd.y;
    return select(t, 1e9, t < 0.05);
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let ro = vec3f(0.0, 0.6, -4.2);
    let ww = normalize(vec3f(0.0, 0.25, 1.0));
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    let sunDir = normalize(vec3f(0.35, 0.5, 0.45));
    let tScene = sceneT(ro, rd);

    // hard scene color
    var sceneCol = mix(vec3f(0.5, 0.6, 0.75), vec3f(0.2, 0.3, 0.5), max(rd.y, 0.0));
    if (tScene < 1e8) {
        let pos = ro + rd * tScene;
        sceneCol = vec3f(0.35, 0.33, 0.3) * (0.4 + 0.6 * clamp(dot(vec3f(0.0, 1.0, 0.0), sunDir), 0.0, 1.0));
    }

    // volumetric march (the loop from above, inlined)
    const STEPS = 48;
    let dist = min(tScene, 18.0);
    let stepLen = dist / f32(STEPS);
    var rnd = (u32(fragPx.x) * 1973u + u32(fragPx.y) * 9277u + u32(U.time_frame.y) * 26699u) | 1u;
    rnd = rnd ^ (rnd << 13u); rnd = rnd ^ (rnd >> 17u); rnd = rnd ^ (rnd << 5u);
    var t = stepLen * f32(rnd % 1024u) / 1024.0;

    var volCol = vec3f(0.0);
    var trans = 1.0;
    for (var i = 0; i < STEPS; i++) {
        let pos = ro + rd * t;
        let density = mediumDensity(pos);
        if (density > 0.001) {
            var lt = 0.1; var vis = 0.0;
            for (var j = 0; j < 4; j++) { vis += mediumDensity(pos + sunDir * lt); lt += 0.35; }
            let lightE = exp(-vis * 0.35);
            let cosT = dot(rd, sunDir);
            let g = 0.55;
            let hg = (1.0 - g * g) / (12.5663706 * pow(1.0 + g * g - 2.0 * g * cosT, 1.5));
            let sigmaS = density * 0.9;
            let sigmaT = density * 1.1;
            volCol += trans * vec3f(1.0, 0.93, 0.8) * 2.0 * lightE * hg * sigmaS * stepLen;
            trans *= exp(-sigmaT * stepLen);
            if (trans < 0.01) { break; }
        }
        t += stepLen;
    }

    var col = sceneCol * trans + volCol;
    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

```wgsl
// Analytic height fog — NO march; integrates exp fog along the ray exactly:
fn heightFog(ro: vec3f, rd: vec3f, tHit: f32, densityBase: f32, falloff: f32) -> f32 {
    let a = ro.y; let b = rd.y;
    let t0 = 0.0; let t1 = tHit;
    // integral of densityBase * exp(-falloff * height) over the segment (closed form)
    let ea = exp(-falloff * (a + b * t0));
    let eb = exp(-falloff * (a + b * t1));
    let fogAmount = (densityBase / falloff) * select(-(eb - ea) / b, eb * (t1 - t0), abs(b) < 1e-4);
    return 1.0 - exp(-fogAmount);
}

// Cloud layers: 2-3 stacked slabs, each 24 steps, sampled at half-res
// Volumetric fire: density = shape * (noise animated upward), blackbody color by density
// Light-shaft-only (cheap "god rays" post effect): march in SCREEN space away from the
// sun position sampling a masked bright-pass — see post-processing.md
```

## Performance

- Total cost = steps × (density + lightSteps × density) ≈ 48 × 5 = 240 density evals — the heaviest per-pixel technique here. Levers: half-res volumetrics + bilateral upsample; early `trans < 0.01` break; reuse density between light and view samples.
- Jitter + temporal accumulation ([multipass-buffer](multipass-buffer.md)) converts banding → grain → smooth, and buys a 2× step reduction.
- The HG phase term is 3 multiplies — free; use it (forward-scattering `g > 0` is what makes backlit smoke glow).

## Combine with

- [ray-marching](ray-marching.md) — `tScene` for the hard scene, then the volumetric march in front
- [procedural-noise](procedural-noise.md) — real media noise
- [atmospheric-scattering](atmospheric-scattering.md) — physically-based sky behind the medium
- [multipass-buffer](multipass-buffer.md) — half-res pass + upsample + accumulation
