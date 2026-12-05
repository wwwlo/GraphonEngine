# Camera Effects

Depth of field, motion blur, chromatic aberration, fisheye — the physical-camera layer. These are the difference between "a render" and "a shot".

## Use cases

- DOF for focus storytelling / miniature looks
- Motion blur for speed and energy
- CA + vignette + grain for the "lens" feel (with [post-processing](post-processing.md))

## Core idea

A real camera integrates light over an aperture (DOF), over time (motion blur), and through imperfect glass (CA). GPU equivalents: jitter rays across the aperture (DOF), jitter across time (blur), offset channels radially (CA).

## Implementation

```wgsl
// Thin-lens DOF on primary rays — jitter the ray origin on a disc, aim at the focus plane.
// aperture: 0 = pinhole; focusDist: distance to the sharp plane
fn dofRay(ro: vec3f, rd: vec3f, u: vec3f, v: vec3f, seed: f32, aperture: f32, focusDist: f32)
       -> vec4f {                                                            // (origin, direction)
    let a = seed * 6.2831853;
    let r = aperture * sqrt(fract(seed * 7.31));                             // cheap disc jitter
    let offset = (u * cos(a) + v * sin(a)) * r;
    let focalPoint = ro + rd * focusDist;                                     // sharp plane point
    return vec4f(ro + offset, normalize(focalPoint - (ro + offset)));
}

// Chromatic aberration (post): radial channel offsets, stronger at edges
fn chromatic(uv: vec2f, tex: texture_2d<f32>, smp: sampler, amount: f32) -> vec3f {
    let dir = uv - 0.5;
    let r = textureSampleLevel(tex, smp, uv - dir * amount, 0.0).r;
    let g = textureSampleLevel(tex, smp, uv, 0.0).g;
    let b = textureSampleLevel(tex, smp, uv + dir * amount, 0.0).b;
    return vec3f(r, g, b);
}

// Motion blur (post): radial blur from a center (zoom/turn-table shots)
fn radialBlur(uv: vec2f, tex: texture_2d<f32>, smp: sampler, center: vec2f, strength: f32) -> vec3f {
    var col = vec3f(0.0);
    const TAPS = 8;
    for (var i = 0; i < TAPS; i++) {
        let t = f32(i) / f32(TAPS - 1) - 0.5;                                // −0.5..0.5
        col += textureSampleLevel(tex, smp, uv - (uv - center) * strength * t, 0.0).rgb;
    }
    return col / f32(TAPS);
}
```

Camera models (projections themselves live in [matrix-transform](matrix-transform.md)):

```wgsl
// Fisheye: angle-preserving hemisphere view — rd from screen radius directly
let r = length(p);                                    // p scaled so the image edge = desired FOV
let rd = normalize(p.x * uu + p.y * vv + ww * cos(1.2 * r));   // ADJUST: 1.2 ≈ half-FOV

// Roll shutter (cheap): offset time per scanline — things lag toward the top/bottom
let tLine = U.time_frame.x + uv.y * 0.05;             // ADJUST: 0.05 = lag
```

## Full template

A ray-marched scene with thin-lens DOF, then CA+vignette inline. Focus follows the mouse-y:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn map(p: vec3f) -> f32 {
    let s = length(p - vec3f(0.0, 0.6, 0.0)) - 0.6;
    let b = length(max(abs(p - vec3f(1.4, 0.3, -0.4)) - vec3f(0.3), vec3f(0.0))) - 0.05;
    return min(min(s, b), p.y);
}
fn hash11(v: u32) -> f32 {
    var x = v;
    x = x ^ (x >> 16u); x = x * 0x45d9f3bu; x = x ^ (x >> 16u);
    return f32(x) / 4294967296.0;
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let ro = vec3f(2.8, 1.4, -2.8);
    let ta = vec3f(0.0, 0.5, 0.0);
    let ww = normalize(ta - ro);
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd0 = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    let aperture = 0.06 * clamp(1.0 - U.mouse.y / max(res.y, 1.0), 0.0, 1.0);   // mouse-y = aperture
    let focusDist = 2.2;                                                         // ADJUST: focus plane

    var col = vec3f(0.0);
    const SAMPLES = 8;                                                // ADJUST: 4–16
    for (var s = 0; s < SAMPLES; s++) {
        let jitter = hash11(u32(fragPx.x) + 131u * u32(fragPx.y) + 17u * u32(s) + u32(U.time_frame.y));
        let a = (jitter + f32(s)) / f32(SAMPLES) * 6.2831853;
        let rr = aperture * fract(jitter * 13.7);
        let org = ro + (uu * cos(a) + vv * sin(a)) * rr;
        let rd = normalize(ro + rd0 * focusDist - org);               // aim at the focal plane

        var t = 0.02;
        var hitC = vec3f(0.10, 0.12, 0.18);
        for (var i = 0; i < 72; i++) {
            let h = map(org + rd * t);
            if (h < 0.0008 * t) {
                let sun = normalize(vec3f(0.5, 0.8, 0.3));
                let ddx = 0.5 + 0.5 * (org + rd * t).y;               // fake gradient shading
                hitC = mix(vec3f(0.35, 0.4, 0.5), vec3f(0.9, 0.45, 0.3), ddx) * (0.3 + 0.7 * ddx * dot(rd, sun));
                break;
            }
            t += h;
            if (t > 16.0) { break; }
        }
        col += hitC;
    }
    col /= f32(SAMPLES);

    // vignette
    let d = length((p) * vec2f(0.6, 0.5));
    col *= 1.0 - smoothstep(0.9, 1.8, d) * 0.35;
    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Temporal DOF** (the pro version): 1 jittered sample per frame + accumulation ([multipass-buffer](multipass-buffer.md)) — smooth for free after a second.
- **Bokeh shapes**: clamp the aperture offset to a polygon (hexagon: `offset = clampToHex(offset)`) — out-of-focus highlights take the shape.
- **Screen-space DOF**: blur radius from a depth difference (CoC) — cheaper, works on raster scenes; needs depth in post ([multipass-buffer](multipass-buffer.md) MRT).
- **Zoom/pan blur**: the radialBlur with center at the vanishing point.
- **Anamorphic flare**: horizontal-only radial streak from the brightest pixel (bright-pass, [post-processing](post-processing.md)).

## Performance

- DOF multiplies the scene cost by SAMPLES — 8× a march is heavy. Budget: 4 samples + temporal accumulation, or screen-space DOF for raster scenes.
- CA and vignette are 3 fetches and ALU-only — free.
- Radial blur taps: 8–16; at half resolution it's usually indistinguishable.

## Combine with

- [matrix-transform](matrix-transform.md) — the camera basis this builds on
- [ray-marching](ray-marching.md) — the scene under the lens
- [post-processing](post-processing.md) — CA/vignette/grain as the final pass
- [multipass-buffer](multipass-buffer.md) — temporal DOF and accumulation
