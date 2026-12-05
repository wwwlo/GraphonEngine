# Fractal Rendering

Escape-time fractals in 2D (Mandelbrot/Julia) and 3D (Mandelbulb/Mandelbox via distance estimators). Infinite detail from five lines of iteration — and a masterclass in coloring.

## Use cases

- Mandelbrot/Julia zoom art, kaleidoscopic IFS patterns
- 3D alien geometry via distance-estimated marching
- Orbit-trap texturing (organic patterns from iteration paths)

## Core idea

Iterate `z = f(z) + c`, count iterations until |z| escapes a radius. The iteration count maps to color; "smooth" coloring interpolates the fractional part so bands disappear. In 3D, the *distance estimate* — derived from the derivative of the iteration — plugs straight into the [ray-marching](ray-marching.md) loop.

## Implementation — 2D escape-time

```wgsl
struct Frac {
    iter: f32,            // smooth iteration count
    trap: f32,            // orbit-trap value (min |z| component) — texture for free
}

fn mandelbrot(c0: vec2f, maxIter: i32) -> Frac {
    var z = vec2f(0.0);
    var c = c0;
    var trap = 1e9;
    var i = 0;
    for (var k = 0; k < maxIter; k++) {               // ADJUST: ≤ 256 for deep zooms
        z = vec2f(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + c;
        trap = min(trap, length(z));                  // orbit trap: min distance to origin
        if (dot(z, z) > 256.0) { break; }             // escaped (radius² = 16²: room for smoothing)
        i = k;
    }
    // smooth coloring: fractional iteration from the final |z| (smooth is a RESERVED word!)
    let sn = log2(log2(dot(z, z)) * 0.5);             // = log2(|z|)
    let smoothN = f32(i) + 1.0 - sn;                  // ADJUST: the +1−sn is the standard correction
    var out: Frac;
    out.iter = select(f32(maxIter), smoothN, dot(z, z) > 256.0);
    out.trap = trap;
    return out;
}
```

Julia: same loop, fixed `c` (a point on the Mandelbrot boundary picks interesting ones), `z` starts at the pixel coordinate.

Coloring — the difference between "fractal-looking" and "stunning":

```wgsl
fn palette(t: f32) -> vec3f {                          // iq's cosine palette — color-palette.md
    let a = vec3f(0.5); let b = vec3f(0.5); let c = vec3f(1.0); let d = vec3f(0.263, 0.416, 0.557);
    return a + b * cos(6.2831853 * (c * t + d));
}
// usage:
let n = f32(mandel(c0, 128).iter);
let col = palette(sqrt(n) * 0.08);                     // ADJUST: sqrt compresses the busy boundary
```

## Full template

Julia with animated `c`, orbit-trap shading:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn palette(t: f32) -> vec3f {
    let a = vec3f(0.5); let b = vec3f(0.5); let c = vec3f(1.0);
    let d = vec3f(0.263, 0.416, 0.557);
    return a + b * cos(6.2831853 * (c * t + d));
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let t = U.time_frame.x;
    let zoom = 2.2 / (1.0 + 0.5 * U.mouse.w);         // wheel zooms
    let c0 = p * zoom + vec2f(0.0, 0.0);              // center ADJUST: pan here

    let jc = 0.7885 * vec2f(cos(t * 0.13), sin(t * 0.13));   // animated Julia seed
    var z = c0;
    var trap = 1e9;
    var i = 0;
    for (var k = 0; k < 128; k++) {                   // ADJUST: iterations ≤ 256
        z = vec2f(z.x * z.x - z.y * z.y, 2.0 * z.x * z.y) + jc;
        trap = min(trap, length(z - jc));             // trap around the seed: organic filaments
        if (dot(z, z) > 64.0) { break; }
        i = k;
    }

    var col: vec3f;
    if (i == 127) {
        col = vec3f(0.0);                             // interior
    } else {
        let sn = f32(i) + 1.0 - log2(log2(dot(z, z)) * 0.5);
        col = palette(sqrt(max(sn, 0.0)) * 0.09);
        col = mix(col, vec3f(1.0, 0.9, 0.7), exp(-3.0 * trap));   // trap glow
    }
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants — 3D distance-estimated fractals

The Mandelbox distance estimator drops into any `map(p) -> f32` from [ray-marching](ray-marching.md):

```wgsl
fn deMandelbox(p0: vec3f, scale: f32) -> f32 {        // ADJUST: scale ≈ −1.5..3.0 (2 = classic)
    var p = p0;
    var dr = 1.0;                                     // running derivative magnitude
    for (var i = 0; i < 12; i++) {                    // ADJUST: iterations ≤ 15
        // box fold:
        p = clamp(p, vec3f(-1.0), vec3f(1.0)) * 2.0 - p;
        // sphere fold:
        let r2 = dot(p, p);
        let minR2 = 0.25; let fixedR2 = 1.0;          // ADJUST: radii
        if (r2 < minR2) { p = p * (fixedR2 / minR2); dr = dr * (fixedR2 / minR2); }
        else if (r2 < fixedR2) { p = p * (fixedR2 / r2); dr = dr * (fixedR2 / r2); }
        // scale:
        p = p * scale + p0;
        dr = dr * abs(scale) + 1.0;
    }
    return length(p) / abs(dr);                       // distance estimate
}
// march with a step scale of ~0.5–1.0 (DEs under-estimate near fractal detail).
// Mandelbulb: z = z^8 + c in spherical coords, power ADJUST 6..10 — same DE pattern.
```

Zoom precision: f32 mantissa (24 bits) dies around ×10⁴–10⁵ zoom in 2D. Options: emulate double-double arithmetic (2× ALU, ~10⁷), or frame the zoom limit as art (fly *through* and respawn). Deep-zoom shaders are a specialized craft — budget accordingly.

## Performance

- Per-pixel iteration counts vary wildly (boundary pixels burn the full budget). The early-exit radius matters: `dot(z,z) > 256` escapes later than `> 4` — pick per fractal.
- Interior pixels need no color math — branch first on `i == maxIter-1`.
- 3D DEs: 12 iterations × 96 march steps is the expensive end; render fractal shots at half-res and upsample — detail hides it completely.

## Combine with

- [ray-marching](ray-marching.md) — the 3D DE host loop
- [color-palette](color-palette.md) — cosine palettes are the fractal look
- [domain-warping](domain-warping.md) — trap fields as warp sources
- [post-processing](post-processing.md) — deep color grading on palettes
