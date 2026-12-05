# Atmospheric Scattering

Rayleigh + Mie single scattering: the physically-derived sky — blue zenith, warm horizon, believable sunsets, aerial perspective on distant objects. Replaces every `mix(topColor, horizonColor, …)` sky with math that composes correctly.

## Use cases

- Sky backdrops with correct sun-position-dependent color
- Aerial perspective (distance haze) on ray-marched terrain/scenes
- Planet atmospheres (change scale heights and gas constants)

## Core idea

Light from the sun scatters off air molecules (Rayleigh — strongly wavelength-dependent → blue sky, red sunsets) and aerosols (Mie — wavelength-neutral → white glow around the sun). Integrating scattering along the view ray through an exponentially-dense atmosphere gives the sky color; doing the same to the segment between camera and a hit point gives aerial perspective.

## Implementation

```wgsl
// Planet/atmosphere constants (Earth-like); ADJUST the lengths for stylized planets
const PLANET_R = 6371e3;
const ATMO_R = 6471e3;                // 100 km atmosphere
const BETA_R = vec3f(5.5e-6, 13.0e-6, 22.4e-6);   // Rayleigh scattering coef (per m, RGB)
const BETA_M = vec3f(21e-6);                      // Mie coef
const H_R = 8e3;                      // Rayleigh scale height
const H_M = 1.2e3;                    // Mie scale height

fn raySphere(ro: vec3f, rd: vec3f, c: vec3f, r: f32) -> vec2f {   // (tNear, tFar), valid if x<y
    let oc = ro - c;
    let b = dot(oc, rd);
    let cq = dot(oc, oc) - r * r;
    var h = b * b - cq;
    if (h < 0.0) { return vec2f(1e9, -1e9); }
    h = sqrt(h);
    return vec2f(-b - h, -b + h);
}

fn densityAt(p: vec3f) -> vec2f {                 // (rayleigh, mie) densities
    let h = max(length(p) - PLANET_R, 0.0);
    return vec2f(exp(-h / H_R), exp(-h / H_M));
}

fn scatter(ro: vec3f, rd: vec3f, sunDir: vec3f, sunIntensity: f32) -> vec3f {
    // clip the ray to the atmosphere
    let atmo = raySphere(ro, rd, vec3f(0.0), ATMO_R);
    if (atmo.x > atmo.y) { return vec3f(0.0); }
    let ground = raySphere(ro, rd, vec3f(0.0), PLANET_R);
    var tMax = atmo.y;
    if (ground.x > 0.0) { tMax = ground.x; }      // hit the planet → stop there
    let tStart = max(atmo.x, 0.0);

    const VIEW_STEPS = 10;                        // ADJUST: 8–16
    const LIGHT_STEPS = 5;                        // ADJUST: 4–8
    let stepLen = (tMax - tStart) / f32(VIEW_STEPS);

    var totalR = vec3f(0.0);
    var totalM = 0.0;
    var odR = 0.0;                                // optical depth accumulated so far
    var odM = 0.0;

    let mu = dot(rd, sunDir);
    let phaseR = 3.0 / (16.0 * 3.14159265) * (1.0 + mu * mu);
    let g = 0.76;                                 // ADJUST: Mie anisotropy
    let phaseM = 3.0 / (8.0 * 3.14159265)
               * ((1.0 - g * g) * (1.0 + mu * mu)) / ((2.0 + g * g) * pow(1.0 + g * g - 2.0 * g * mu, 1.5));

    for (var i = 0; i < VIEW_STEPS; i++) {
        let p = ro + rd * (tStart + (f32(i) + 0.5) * stepLen);
        let dens = densityAt(p);
        odR += dens.x * stepLen;
        odM += dens.y * stepLen;

        // light optical depth from this sample to the sun
        let sunHit = raySphere(p, sunDir, vec3f(0.0), ATMO_R);
        let sunSteps = (sunHit.y - sunHit.x) / f32(LIGHT_STEPS);
        var sunR = 0.0; var sunM = 0.0;
        var blocked = false;
        let groundHit = raySphere(p, sunDir, vec3f(0.0), PLANET_R);
        if (groundHit.x > 0.0) { blocked = true; }     // sun below the horizon for this sample
        if (!blocked) {
            for (var j = 0; j < LIGHT_STEPS; j++) {
                let sp = p + sunDir * (sunHit.x + (f32(j) + 0.5) * sunSteps);
                let sd = densityAt(sp);
                sunR += sd.x * sunSteps;
                sunM += sd.y * sunSteps;
            }
            // Beer-Lambert with combined optical depth, then phase × inscatter
            let tau = BETA_R * (odR + sunR) + BETA_M * 1.1 * (odM + sunM);
            let att = exp(-tau);
            totalR += att * dens.x * stepLen;
            totalM += (att.x + att.y + att.z) / 3.0 * dens.y * stepLen;   // grayscale approx for Mie
        }
    }
    return sunIntensity * (totalR * BETA_R * phaseR + totalM * BETA_M * phaseM);
}
```

## Full template

Sky + sun disk, animated by mouse-x as time of day:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

// … constants + raySphere + densityAt + scatter() from above …
// (paste them here — the fragment below is the only new code)

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    // camera rays straight ahead (rotate uu/vv/ww for an orbit camera — matrix-transform.md)
    let rd = normalize(p.x * vec3f(1.0, 0.0, 0.0) + p.y * vec3f(0.0, 1.0, 0.0) + 1.7 * vec3f(0.0, 0.0, 1.0));

    // sun elevation driven by mouse-x: 0 = midnight, 1 = noon
    let dayT = clamp(U.mouse.x / max(res.x, 1.0), 0.0, 1.0);
    let elev = mix(-0.15, 0.9, dayT);               // ADJUST: elevation range (rad-ish)
    let sunDir = normalize(vec3f(0.35, elev, 0.87));

    let ro = vec3f(0.0, PLANET_R + 500.0, 0.0);     // camera 500 m above the surface
    var col = scatter(ro, rd, sunDir, 22.0);

    // sun disk: sharp solid angle around the sun direction
    let sunCos = dot(rd, sunDir);
    col += vec3f(1.0, 0.85, 0.6) * smoothstep(0.9998, 0.99995, sunCos) * 80.0;

    col = col / (1.0 + col);                        // tonemap; the sky is HDR-scale
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

The camera-ray line is the only scaffolding; swap it for an orbit camera from [matrix-transform](matrix-transform.md) when you need one.

## Variants

- **Aerial perspective** (fog on a ray-marched scene): run the same integral but limit the view march to the scene hit distance `tScene`, then blend: `finalCol = sceneCol * transmittance + skyInscatter`. This is the physically-correct fog — see [terrain-rendering](terrain-rendering.md).
- **Sunset boost**: at low sun elevations the light marches through more atmosphere → natural reddening falls out of the math for free; don't fake it with color ramps.
- **Night sky**: add a star field where transmittance is high and the sun is far below the horizon — hash-based stars from [procedural-noise](procedural-noise.md).
- **Stylized planets**: scale `H_R`/`H_M` up for thick alien skies; tint `BETA_R` for non-Earth gases (e.g. swap R/B channels for a Mars-like butterscotch).

## Performance

- VIEW_STEPS × LIGHT_STEPS ≈ 50 density evals + exp() per step — comparable to one volumetric pass ([volumetric-rendering](volumetric-rendering.md)).
- Sky pixels don't need per-frame recompute if the sun is static: bake to a texture once (render-to-texture, [multipass-buffer](multipass-buffer.md)).
- The Mie grayscale approximation (`(att.x+att.y+att.z)/3`) saves a vec3 exp; visually indistinguishable.

## Combine with

- [terrain-rendering](terrain-rendering.md) — aerial perspective over marching
- [volumetric-rendering](volumetric-rendering.md) — clouds in front of the physical sky
- [analytic-ray-tracing](analytic-ray-tracing.md) — `sky()` replacement with correct physics
- [post-processing](post-processing.md) — the sun disk is HDR; tonemap handles it
