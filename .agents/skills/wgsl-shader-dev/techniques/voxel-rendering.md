# Voxel Rendering

DDA grid traversal (Amanatides & Woo): step the ray cell-by-cell through a voxel grid — exact voxel hits in `size` steps max, sharp faces, and a world that's just data (a function, a bitmask, or a 3D texture).

## Use cases

- Minecraft-style worlds, level previews
- Damage/crunch effects on grids
- Traversing sparse volume data (smoke caches, SDF bricks)

## Core idea

Walk the ray through the grid lattice: each step advances to the next voxel boundary along the axis where the ray exits first. The traversal needs only adds and compares — no marching loop, no step-size tuning. Hit normal = minus the step direction of the last axis.

## Implementation

```wgsl
struct DdaHit { hit: bool, cell: vec3i, normal: vec3i, t: f32 }

// world: any function cell → bool (swap in a storage-buffer lookup for real worlds)
fn worldCell(c: vec3i) -> bool {
    let inRoom = all(abs(c) < vec3i(8)) && any(abs(c) >= vec3i(7));
    let floor_ = c.y == -3;
    return inRoom || floor_;
}

// Traversal from ro toward rd (normalized), up to maxDist.
// Grid cells are unit cubes centered at integer coordinates.
fn dda(ro: vec3f, rd: vec3f, maxDist: f32) -> DdaHit {
    var h: DdaHit;
    h.hit = false;

    let rdSafe = sign(rd) * max(abs(rd), vec3f(1e-5));   // never divide by zero
    let delta = abs(1.0 / rdSafe);                       // t to cross one full cell per axis
    var cell = vec3i(floor(ro));
    let stepDir = vec3i(sign(rd));                       // ±1 per axis

    // initial tMax — t at which the ray crosses the first boundary per axis.
    // This is the classic bug site: compute it from the boundary plane explicitly.
    var tMax = vec3f(
        (select(f32(cell.x), f32(cell.x + 1), stepDir.x > 0) - ro.x) / rdSafe.x,
        (select(f32(cell.y), f32(cell.y + 1), stepDir.y > 0) - ro.y) / rdSafe.y,
        (select(f32(cell.z), f32(cell.z + 1), stepDir.z > 0) - ro.z) / rdSafe.z);

    var normal = vec3i(0);
    var t = 0.0;
    for (var i = 0; i < 64; i++) {                       // ADJUST: steps ≥ grid diameter
        if (worldCell(cell)) {
            h.hit = true; h.cell = cell; h.normal = normal; h.t = t;
            return h;
        }
        // advance along the axis whose boundary is nearest:
        if (tMax.x < tMax.y && tMax.x < tMax.z) {
            cell.x += stepDir.x; t = tMax.x; tMax.x += delta.x; normal = vec3i(-stepDir.x, 0, 0);
        } else if (tMax.y < tMax.z) {
            cell.y += stepDir.y; t = tMax.y; tMax.y += delta.y; normal = vec3i(0, -stepDir.y, 0);
        } else {
            cell.z += stepDir.z; t = tMax.z; tMax.z += delta.z; normal = vec3i(0, 0, -stepDir.z);
        }
        if (t > maxDist) { break; }
    }
    return h;
}
```

Note the initial-`tMax` arithmetic: `select(cell, cell+1, dir>0)` picks the boundary plane being crossed first, and dividing by `rdSafe` handles axis-parallel rays (they get a huge `tMax` and simply never step). Zero components of `stepDir` make those axes inert.

## Full template

Complete, self-contained — a hollow room you orbit, lit by a sun, faces shaded by normal:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn worldCell(c: vec3i) -> bool {
    let shell = max(max(abs(c.x), abs(c.y)), abs(c.z));
    let room = shell == 7;                                       // hollow cube shell
    let floor_ = c.y == -7;
    let pillars = (c.x * c.x + c.z * c.z < 4) && c.y == -6;      // a low round plinth
    return room || floor_ || pillars;
}

fn hash11i(n: u32) -> f32 {
    var x = n;
    x = x ^ (x >> 16u); x = x * 0x45d9f3bu; x = x ^ (x >> 16u);
    return f32(x) / 4294967296.0;
}

struct DdaHit { hit: bool, cell: vec3i, normal: vec3i, t: f32 }

fn dda(ro: vec3f, rd: vec3f, maxDist: f32) -> DdaHit {
    var h: DdaHit;
    h.hit = false;
    let rdSafe = sign(rd) * max(abs(rd), vec3f(1e-5));
    let delta = abs(1.0 / rdSafe);
    var cell = vec3i(floor(ro));
    let stepDir = vec3i(sign(rd));

    var tMax = vec3f(
        (select(f32(cell.x), f32(cell.x + 1), stepDir.x > 0) - ro.x) / rdSafe.x,
        (select(f32(cell.y), f32(cell.y + 1), stepDir.y > 0) - ro.y) / rdSafe.y,
        (select(f32(cell.z), f32(cell.z + 1), stepDir.z > 0) - ro.z) / rdSafe.z);

    var normal = vec3i(0);
    var t = 0.0;
    for (var i = 0; i < 64; i++) {
        if (worldCell(cell)) {
            h.hit = true; h.cell = cell; h.normal = normal; h.t = t;
            return h;
        }
        if (tMax.x < tMax.y && tMax.x < tMax.z) {
            cell.x += stepDir.x; t = tMax.x; tMax.x += delta.x; normal = vec3i(-stepDir.x, 0, 0);
        } else if (tMax.y < tMax.z) {
            cell.y += stepDir.y; t = tMax.y; tMax.y += delta.y; normal = vec3i(0, -stepDir.y, 0);
        } else {
            cell.z += stepDir.z; t = tMax.z; tMax.z += delta.z; normal = vec3i(0, 0, -stepDir.z);
        }
        if (t > maxDist) { break; }
    }
    return h;
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let a = 0.4 * U.time_frame.x;
    let ro = vec3f(4.2 * sin(a), 2.2, 4.2 * cos(a));             // inside the room
    let ww = normalize(vec3f(0.0, -1.0, 0.0) - ro);
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    let hit = dda(ro, rd, 40.0);
    var col = vec3f(0.06, 0.08, 0.12);
    if (hit.hit) {
        let n = vec3f(hit.normal);
        let sun = normalize(vec3f(0.5, 0.8, 0.3));
        let dif = clamp(dot(n, sun), 0.0, 1.0);
        // slight per-cell tint so grid structure reads:
        let ci = u32(hit.cell.x * 3 + hit.cell.y * 5 + hit.cell.z * 7);
        let tint = 0.9 + 0.1 * hash11i(ci);
        col = vec3f(0.75, 0.7, 0.62) * tint * (0.35 + 0.65 * dif);
    }
    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Real worlds from buffers**: pack the grid into a storage buffer of `u32` bitmasks and replace `worldCell` with bit tests — a 64³ world fits in 16 KiB chunks; lookups: `cell >> 5` for the word index, bit `(cell & 31)` via `(words[idx] >> bit) & 1u`.
- **3D textures**: `texture_3d<u32>` + `textureLoad` for larger, cache-friendly worlds; mips give distance LOD for free.
- **Color per voxel**: parallel buffer or pack color into 3 bits per axis + palette.
- **Shadows/AO**: cast a short DDA toward the sun per hit (hard voxel shadows, ≤ 20 steps); AO by testing the 8 corner-neighbors of the hit face — classic Minecraft-style AO, nearly free.
- **Empty-space skipping**: mip-level traversal or distance-field-accelerated grids for huge worlds (the ray-marching [ray-marching](ray-marching.md) trick applied hierarchically).

## Performance

- Traversal steps scale with grid diameter, not scene complexity: 64 steps covers a 64³ grid exactly. Compare with a 96-step SDF march for the same space — DDA usually wins and never overshoots surfaces.
- The branchy axis-pick compiles to branchless selects on most GPUs; don't micro-optimize before profiling.
- Big wins come from data layout: bitmask worlds (cache) beat per-voxel function calls (ALU).

## Combine with

- [ray-marching](ray-marching.md) — hybrid: DDA coarse cells, SDF detail inside
- [normal-estimation](normal-estimation.md) — face normal comes free here (step axis)
- [simulation-physics](simulation-physics.md) — voxel collision via the same `worldCell`
- [procedural-noise](procedural-noise.md) — hash-tinted voxels, procedural worlds
