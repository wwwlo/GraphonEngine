# Terrain Rendering

Raymarched heightfields: mountains, valleys, islands. The march is different from SDF sphere-tracing (heights aren't distances), and the payoff is landscapes at zero geometry cost.

## Use cases

- Mountains, islands, canyons, dunes — still or flythrough
- Terrain-textured by height/slope ([texture-mapping-advanced](texture-mapping-advanced.md) triplanar)
- Backgrounds for [water-ocean](water-ocean.md) and [atmospheric-scattering](atmospheric-scattering.md)

## Core idea

Heightfield `h(xz)` gives height, not distance — so marching takes *conservative linear steps* (step ∝ clearance above the surface), then refines the crossing with a short binary search. Normals come from height gradients; texturing comes from height and slope; distance fades through aerial perspective.

## Implementation

```wgsl
// The landscape function — everything else serves it
fn terrainHeight(xz: vec2f) -> f32 {
    let base = 6.0 * fbm(xz * 0.06);                 // ADJUST: amplitude, freq — rolling hills
    let ridge = 4.5 * ridged(xz * 0.13 + 7.3);       // ADJUST: mountain ridges layer
    let valley = smoothstep(0.3, 0.7, fbm(xz * 0.02 + 3.1));   // large-scale rise/fall
    return base * valley + ridge * valley * valley;
}
// fbm/ridged from procedural-noise.md (≤ 6 octaves total across calls — budget!)

// The heightfield march: linear probing + binary refine
fn marchTerrain(ro: vec3f, rd: vec3f) -> f32 {
    if (rd.y >= -0.005 && ro.y > 60.0) { return -1.0; }   // above the ceiling, going up: no hit

    var t = 0.5;
    var lastT = 0.0;
    var lastH = 1e9;
    const STEPS = 180;                                    // ADJUST: ≤ 200
    for (var i = 0; i < STEPS; i++) {
        let pos = ro + rd * t;
        let h = pos.y - terrainHeight(pos.xz);
        if (h < 0.002 * t) { return t; }                  // hit — relative epsilon again
        lastT = t;
        lastH = h;
        t += max(0.05, 0.35 * h);                         // ADJUST: step ∝ clearance, bounded below
        if (rd.y > 0.0 && pos.y > 60.0) { return -1.0; }  // left the box upward
        if (t > 250.0) { break; }
    }
    // didn't get under the epsilon — refine the bracket [lastT, t] by bisection:
    var lo = lastT;
    var hi = t;
    for (var i = 0; i < 6; i++) {
        let mid = 0.5 * (lo + hi);
        let pos = ro + rd * mid;
        if (pos.y - terrainHeight(pos.xz) < 0.0) { hi = mid; } else { lo = mid; }
    }
    return 0.5 * (lo + hi);
}

fn terrainNormal(p: vec3f, t: f32) -> vec3f {             // from normal-estimation.md
    let e = max(0.02, 0.001 * t);
    let hL = terrainHeight(p.xz - vec2f(e, 0.0));
    let hR = terrainHeight(p.xz + vec2f(e, 0.0));
    let hD = terrainHeight(p.xz - vec2f(0.0, e));
    let hU = terrainHeight(p.xz + vec2f(0.0, e));
    return normalize(vec3f(hL - hR, 2.0 * e, hD - hU));
}
```

Texturing by height and slope — the standard look:

```wgsl
fn terrainAlbedo(p: vec3f, n: vec3f) -> vec3f {
    let rock = vec3f(0.35, 0.31, 0.28);
    let grass = vec3f(0.18, 0.36, 0.12);
    let snow = vec3f(0.9, 0.92, 0.95);
    let sand = vec3f(0.72, 0.64, 0.45);

    let slope = 1.0 - n.y;                                // 0 flat, 1 cliff
    var col = mix(grass, rock, smoothstep(0.15, 0.45, slope));
    col = mix(col, sand, smoothstep(2.5, 0.5, p.y));      // beach near water level
    col = mix(col, snow, smoothstep(0.6, 0.85, n.y) * smoothstep(9.0, 14.0, p.y));   // snow line
    let variation = 0.85 + 0.3 * fbm(p.xz * 0.8);         // breakup
    return col * variation;
}
```

## Full template

Complete: march, normal, albedo, sun + sky, aerial perspective (the compact form of [atmospheric-scattering](atmospheric-scattering.md)):

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

// … hash/valueNoise2/fbm/ridged (procedural-noise.md), terrainHeight, marchTerrain,
//    terrainNormal, terrainAlbedo pasted from above — the fragment below is the new part …

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let sunDir = normalize(vec3f(0.4, 0.25, 0.6));        // low sun: long shadows of light
    let ro = vec3f(U.time_frame.x * 2.0, 12.0, 0.0);      // flythrough
    let ww = normalize(vec3f(0.0, -0.06, 1.0));
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.4 * ww);

    var col = mix(vec3f(0.55, 0.7, 0.9), vec3f(0.2, 0.35, 0.65), max(rd.y, 0.0));   // sky
    col += vec3f(1.0, 0.8, 0.5) * pow(max(dot(rd, sunDir), 0.0), 32.0) * 0.8;       // sun glow

    let t = marchTerrain(ro, rd);
    if (t > 0.0) {
        let pos = ro + rd * t;
        let n = terrainNormal(pos, t);
        let alb = terrainAlbedo(pos, n);
        let dif = clamp(dot(n, sunDir), 0.0, 1.0);
        let amb = 0.5 + 0.5 * n.y;
        col = alb * (vec3f(0.3, 0.4, 0.55) * amb + vec3f(1.4, 1.1, 0.85) * dif);

        // aerial perspective: fade toward the sky color with distance
        let fog = 1.0 - exp(-pow(0.0016 * t, 1.5));       // ADJUST: density
        col = mix(col, vec3f(0.55, 0.7, 0.9), fog);
    }
    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **LOD by distance**: scale terrain octave count by `t` (near = 6 octaves, far = 3) — halve the fbm cost; the distance fog hides the cutoff.
- **Erosion look**: multiply ridges by a slowly-varying noise mask, add tiny high-frequency detail noise only near the camera.
- **Water plane**: intersect `y = waterLevel` analytically before the terrain march; shade with [water-ocean](water-ocean.md).
- **Caves (inverted)**: march inside-out with `h` negated, or switch to a 3D density + [ray-marching](ray-marching.md).
- **True aerial perspective**: replace the exp-fog with the scattering integral clipped to `t` — physically correct sunset haze.

## Performance

- The terrain function is the entire cost — march steps × octaves. Keep total fbm octaves ≤ 6 per evaluation and step counts ≤ 200; every extra octave across 180 steps is real money.
- The below-below-threshold early-out (`rd.y >= 0 && above ceiling`) rejects sky pixels before any noise evaluation — put it first.
- Binary refine (6 bisections) costs 6 height evals only on rays that *almost* hit — cheap and kills edge sparkle.

## Combine with

- [procedural-noise](procedural-noise.md) — fbm/ridged heights
- [atmospheric-scattering](atmospheric-scattering.md) — physical haze and sky
- [water-ocean](water-ocean.md) — the water plane
- [normal-estimation](normal-estimation.md) — height-gradient normals
