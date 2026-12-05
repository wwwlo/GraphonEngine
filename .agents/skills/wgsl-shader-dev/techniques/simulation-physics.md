# Simulation Physics

Verlet integration + position constraints — the stable, GPU-friendly way to do ropes, cloth, and soft blobs without an equation solver. Same storage-buffer compute pattern as [particle-system](particle-system.md), plus *constraints between* particles.

## Use cases

- Ropes, chains, cables (the demo here)
- Cloth: rope × rope grid, shear + bend constraints
- Jellies/soft bodies: constraints to rest-shape neighbors

## Core idea

Verlet: store position and previous position; velocity is implicit. Each step: `newPos = pos + (pos - prevPos)·damping + a·dt²`, then satisfy constraints by *moving points* — position-based dynamics. Constraint iterations compensate for the explicit integration; 8 passes look solid.

On the GPU, constraints that share points can't run sequentially in one dispatch. The trick: **alternating parity** — dispatch constraint updates for even (i, i+1) pairs, then odd pairs, in separate dispatches; the dispatch boundary is the barrier. Each pair set is conflict-free.

## Implementation

```wgsl
struct Rope {
    dt_gravity: vec4f,    // x = dt, y = gravity, z = iterations hint, w = segment rest length
    pins:       vec4f,    // xy = pin 0 position (mouse-driven), z = pinned?, w = point count
}
@group(0) @binding(0) var<uniform> rope : Rope;
@group(0) @binding(1) var<storage, read_write> pts : array<vec4f>;  // xy = pos, zw = prevPos

const N = 64u;                        // ADJUST: rope points (buffer sized to match)

@compute @workgroup_size(64)
fn integrate(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= N) { return; }
    let p = pts[gid.x].xy;
    let prev = pts[gid.x].zw;
    var vel = (p - prev) * 0.995;                     // damping ADJUST: 0.98..0.999
    var next = p + vel + vec2f(0.0, -rope.dt_gravity.y) * rope.dt_gravity.x * rope.dt_gravity.x;
    if (gid.x == 0u && rope.pins.z > 0.5) { next = rope.pins.xy; }   // pin 0 follows the mouse
    pts[gid.x] = vec4f(next, p);
}

// one parity step: i and i+1 pulled toward rest distance by half each
@compute @workgroup_size(64)
fn constrainEven(@builtin(global_invocation_id) gid: vec3u) {
    solvePair(gid.x * 2u);
}
@compute @workgroup_size(64)
fn constrainOdd(@builtin(global_invocation_id) gid: vec3u) {
    solvePair(gid.x * 2u + 1u);
}

fn solvePair(i: u32) {
    if (i + 1u >= N) { return; }
    let a = pts[i];
    let b = pts[i + 1u];
    let d = b.xy - a.xy;
    let len = max(length(d), 1e-5);
    let diff = (len - rope.dt_gravity.w) / len * 0.5;  // half correction per endpoint
    var na = a; var nb = b;
    na.x += d.x * diff;  na.y += d.y * diff;           // no swizzle assignment in WGSL —
    nb.x -= d.x * diff;  nb.y -= d.y * diff;           // write components one at a time
    if (i == 0u && rope.pins.z > 0.5) { na = vec4f(rope.pins.xy, a.zw); }   // pinned end stays
    pts[i] = na;
    pts[i + 1u] = nb;
}
```

Render — lines by vertex pulling (two vertices per segment), points optional:

```wgsl
@group(0) @binding(1) var<storage, read> ptsR : array<vec4f>;   // render pipeline binding

struct VsOut { @builtin(position) pos: vec4f, @location(0) t: f32 }
@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
    let seg = vi / 2u;
    let end = vi % 2u;
    let p = ptsR[min(seg + end, N - 1u)].xy;
    var o: VsOut;
    o.pos = vec4f(p, 0.0, 1.0);
    o.t = f32(seg) / f32(N - 1u);
    return o;
}
// pipeline primitive topology: 'line-list',  draw(2 * (N - 1))
```

## Per-frame JS

```js
dispatch(integrate);
for (let i = 0; i < 8; i++) {           // ADJUST: constraint iterations
    dispatch(constrainEven);
    dispatch(constrainOdd);
}
render: draw(2 * (N - 1)) with line-list
```

8 iterations = 16 tiny dispatches — launch overhead dominates, which is fine: each is 64 invocations.

## Variants

- **Cloth**: same solver, points in a grid, constraint pass per direction (horizontal even/odd, vertical even/odd) = 4 dispatches per iteration. Pin the top corners; tear by disabling constraints over a stretch threshold (store a `rest` and kill the pair if `len > 2·rest`).
- **Soft blob**: add constraints from every point to the blob centroid (a second read_write buffer with one atomic average — [reference/compute](../reference/compute.md)).
- **Collision**: after constraints, push points out of SDFs (`if (d < 0) pos += n·(-d)`) — SDF collision is 1 `map()` call per point ([sdf-3d](sdf-3d.md)).
- **Rigid bodies**: don't — position-based dynamics gets wobbly; use one implicit shape + the SDF collision above, or keep rigid bodies on the CPU.

## Performance

- All passes are embarrassingly small; the pattern scales to 100k-point cloth grids before you need workgroup-local tricks.
- Verlet + constraints is unconditionally stable at any `dt` — errors show as springiness, never explosions. This is why it's the GPU default.
- Keep positions as `vec4f` (pos.xy + prevPos.zw): one buffer, one alignment story ([buffers-alignment](../reference/buffers-alignment.md)).

## Combine with

- [particle-system](particle-system.md) — the render-side vertex pulling (quads vs lines)
- [reference/compute](../reference/compute.md) — dispatch boundaries as barriers
- [sdf-3d](sdf-3d.md) — collision volumes
- [ray-marching](ray-marching.md) — collide rope points against procedural scenes for free
