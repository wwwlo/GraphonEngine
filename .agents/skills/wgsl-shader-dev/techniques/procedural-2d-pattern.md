# Procedural 2D Patterns

Tiled patterns from folded coordinates: grids, bricks, hexes, truchet tiles. One pattern function + one hash = infinite non-repeating-looking surface.

## Use cases

- Brick walls, floor tiles, fabric weaves, circuit boards
- Hex maps (games), scales, nets
- Decorative truchet/random-connection tiling

## Core idea

Fold `uv` into a cell id + within-cell coordinate (`fract`/`floor`), evaluate the pattern per cell, optionally hash the id for per-cell variation. Every pattern below is 5–15 lines on that skeleton.

## Implementation

```wgsl
fn hash21(p: vec2f) -> f32 { /* procedural-noise.md */ }

// Square grid — the skeleton of everything:
let cell = floor(uv * density);                      // id (ADJUST: density = tiles across)
let local = fract(uv * density);                     // 0..1 inside the cell
let r = hash21(cell);                                // per-cell random

// Bricks: offset odd rows by half a brick
fn brick(uv: vec2f, density: f32) -> vec4f {         // returns (mask, brickRnd, mortarRnd, 0)
    let scaled = uv * density;
    let row = floor(scaled.y);
    let offset = select(0.0, 0.5, mod_floor(row, 2.0) == 1.0);   // NOT % — breaks on negative rows
    let x = scaled.x + offset;
    let col = floor(x);
    let local = vec2f(fract(x), fract(scaled.y));
    // mortar: distance to the brick border
    let border = min(min(local.x, 1.0 - local.x), min(local.y, 1.0 - local.y));
    let mask = smoothstep(0.04, 0.05, border);       // ADJUST: mortar width
    return vec4f(mask, hash21(vec2f(col, row)), hash21(vec2f(col * 3.7, row * 2.9)), 0.0);
}
// mod_floor is the floor-based modulo:  x - y * floor(x / y)   (defined in the hex section below)
```

Hexagons — the fold picks whichever of two offset lattices is nearer, then measures the hexagon SDF:

```wgsl
// Hex distance + id. p in hex-radius units (multiply uv by 1/size first).
fn hexCoords(p: vec2f) -> vec3f {                    // returns (edgeDist, id.x, id.y)
    let s = vec2f(1.0, 1.7320508);
    let a = vec2f(mod_floor(p.x, s.x) - 0.5 * s.x, mod_floor(p.y, s.y) - 0.5 * s.y);
    let b = vec2f(mod_floor(p.x - 0.5 * s.x, s.x) - 0.5 * s.x, mod_floor(p.y - 0.5 * s.y, s.y) - 0.5 * s.y);
    let useA = dot(a, a) < dot(b, b);
    let gv = select(b, a, useA);                     // local coordinate from hex center
    let id = p - gv;                                 // hex id
    // distance to hex edge: |gv| measured against the hexagon SDF (radius 1)
    let q = abs(gv);
    let d = max(dot(vec2f(0.8660254, 0.5), q), gv.y);   // hex SDF (r=1)
    return vec3f(d, id);
}
fn mod_floor(x: f32, y: f32) -> f32 { return x - y * floor(x / y); }   // % is wrong for negatives!
```

Truchet — tiles connected by random arcs:

```wgsl
fn truchet(uv: vec2f, density: f32) -> f32 {
    let cell = floor(uv * density);
    let local = fract(uv * density);
    let flip = step(0.5, hash21(cell));              // random diagonal orientation per tile
    var q = select(local, 1.0 - local, flip > 0.5);
    // two quarter-circle arcs, radius 0.5, centered at the tile's left/right edges:
    let d1 = abs(length(q - vec2f(0.0, 0.5)) - 0.5);
    let d2 = abs(length(q - vec2f(1.0, 0.5)) - 0.5);
    let d = min(d1, d2);
    return smoothstep(0.06, 0.03, d);                // ADJUST: line width
}
```

## Full template

Brick + hex split screen, animated, with per-cell tinting:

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
fn mod_floor(x: f32, y: f32) -> f32 { return x - y * floor(x / y); }

fn brickMask(uv: vec2f, density: f32) -> vec2f {     // (mask, per-brick rnd)
    let scaled = uv * density;
    let row = floor(scaled.y);
    let offset = select(0.0, 0.5, mod_floor(row, 2.0) == 1.0);
    let x = scaled.x + offset;
    let col = floor(x);
    let local = vec2f(fract(x), fract(scaled.y));
    let border = min(min(local.x, 1.0 - local.x), min(local.y, 1.0 - local.y));
    let mask = smoothstep(0.03, 0.045, border);
    return vec2f(mask, hash21(vec2f(col, row)));
}

fn hexCoords(p: vec2f) -> vec3f {
    let s = vec2f(1.0, 1.7320508);
    let a = vec2f(mod_floor(p.x, s.x) - 0.5 * s.x, mod_floor(p.y, s.y) - 0.5 * s.y);
    let b = vec2f(mod_floor(p.x - 0.5 * s.x, s.x) - 0.5 * s.x, mod_floor(p.y - 0.5 * s.y, s.y) - 0.5 * s.y);
    let useA = dot(a, a) < dot(b, b);
    let gv = select(b, a, useA);
    let id = p - gv;
    let q = abs(gv);
    let d = max(dot(vec2f(0.8660254, 0.5), q), gv.y);
    return vec3f(d, id);
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    var col: vec3f;
    if (p.x < 0.0) {
        let br = brickMask(p + vec2f(10.0, 10.0), 5.0);          // offset so cell ids aren't near 0
        col = mix(vec3f(0.9, 0.85, 0.8), vec3f(0.75, 0.3, 0.25) * (0.7 + 0.5 * br.y), br.x);
    } else {
        let hx = hexCoords(6.0 * p + vec2f(10.0));
        let cellRnd = hash21(hx.yz);
        let grow = smoothstep(0.9, 0.1, cellRnd);                // per-hex grow-in
        let d = hx.x + 0.6 * (1.0 - grow);
        let hex = smoothstep(0.03, 0.0, d);
        col = mix(vec3f(0.12, 0.14, 0.2), vec3f(0.3, 0.7, 0.8) * grow, hex);
    }
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Rotation per cell**: rotate `local` by `hash * τ` before evaluating the tile motif — parquet, decorative floors.
- **SDF-based tiles**: run any [sdf-2d](sdf-2d.md) shape on `local - 0.5` for perfect AA (`fwidth(d)`) — preferred over smoothstep width hacks when quality matters.
- **Weave**: two brick passes at 90°, mask = `max` of both minus a checkerboard switch.
- **Wave-displaced grids**: add `0.05 * sin(uv.y * 40 + t)` to uv before folding — "hand-drawn wobble" (same trick as [domain-warping](domain-warping.md), tiny amplitude).

⚠️ Sampling textures with tiled UVs (`fract` inside) breaks mip derivatives at the seam — use `textureSampleGrad` with your own derivatives. Details in [texture-sampling](texture-sampling.md).

## Performance

- All patterns are ≤ 30 ALU + 1 hash — free.
- Hex/truchet fold math uses `mod_floor` (3 ops) — never replace with `%` (negative coordinates break silently).
- Per-cell `if` (like `select` row offsets) is branchless; keep pattern code branch-flat for wavefront coherence.

## Combine with

- [sdf-2d](sdf-2d.md) — motifs inside cells, exact AA
- [procedural-noise](procedural-noise.md) — per-cell variation, warp
- [polar-uv-manipulation](polar-uv-manipulation.md) — radial tilings
- [color-palette](color-palette.md) — coherent per-cell coloring
