# Fluid Simulation

Eulerian grid fluid (the "stable fluids" scheme) on the GPU: velocity advects itself and a dye field, pressure projection keeps it incompressible. All compute — see [reference/compute](../reference/compute.md) for the dispatch/ping-pong plumbing.

## Use cases

- Smoke, ink, blood-mist, portal effects
- Interactive paint (mouse stirs the fluid)
- Input to [volumetric-rendering](volumetric-rendering.md) — the density field IS a medium

## Core idea

Per frame, four compute passes over `N×N` float textures:

1. **Advect**: each cell's velocity/dye moves by its own velocity (semi-Lagrangian backtrace — unconditionally stable).
2. **Divergence**: measure how much each velocity cell "pumps" (compressibility error).
3. **Jacobi solve**: iteratively relax pressure so the gradient of pressure cancels divergence (≤ 24 iterations — accuracy here is visual, not scientific).
4. **Project**: subtract ∇pressure from velocity; add external forces (mouse) and dye.

## Implementation

One module, five entry points (multiple entry points are fine in WGSL — build one pipeline each):

```wgsl
struct Sim {
    dt_grid:  vec4f,   // x = dt, y = grid size, z = dissipation, w = free
    mouse:    vec4f,   // xy = position (grid coords), z = force strength, w = radius
}
@group(0) @binding(0) var<uniform> sim : Sim;

// each pass binds: (1) uniform, (2) state-in texture, (3) state-out storage texture
@group(0) @binding(1) var src : texture_2d<f32>;                    // rgba: (vx, vy, dye, pressure)
@group(0) @binding(2) var dst : texture_storage_2d<rgba32float, write>;

fn load(c: vec2i) -> vec4f { return textureLoad(src, c, 0); }
fn vel(c: vec2i) -> vec2f { return load(c).xy; }

// bilinear sample of the velocity/dye field by normalized uv
fn sampleField(f: vec2f) -> vec4f {
    let size = f32(textureDimensions(dst).x);      // square grid
    let g = f * size - 0.5;
    let i = floor(g); let t = g - i;
    let c0 = vec2i(i);
    let a = mix(load(c0).xy, load(c0 + vec2i(1, 0)).xy, t.x);
    let b = mix(load(c0 + vec2i(0, 1)).xy, load(c0 + vec2i(1, 1)).xy, t.x);
    return vec4f(mix(a, b, t.y), 0.0, 0.0);
}

@compute @workgroup_size(8, 8)
fn advect(@builtin(global_invocation_id) gid: vec3u) {
    let c = vec2i(gid.xy);
    let size = f32(textureDimensions(dst).x);
    // backtrace: where did this cell's fluid come from?
    let pos = (vec2f(c) + 0.5) / size;
    let back = pos - vel(c) * sim.dt_grid.x / size * 2.0;       // ADJUST: 2.0 = speed scale
    let v = sampleField(back);
    let prev = load(c);
    let dye = prev.z * sim.dt_grid.z;                            // dissipation (0.999-ish)
    textureStore(dst, c, vec4f(v.xy, dye, 0.0));
}

@compute @workgroup_size(8, 8)
fn addForces(@builtin(global_invocation_id) gid: vec3u) {
    let c = vec2i(gid.xy);
    let size = f32(textureDimensions(dst).x);
    var v = load(c);
    let d = (vec2f(c) + 0.5) - sim.mouse.xy;
    let r2 = dot(d, d);
    let splat = exp(-r2 / (sim.mouse.w * sim.mouse.w));          // gaussian brush
    v = vec4f(v.xy + sim.mouse.z * splat * vec2f(1.0, 0.3), v.zw);   // ADJUST: stir direction
    textureStore(dst, c, v);
}
```

The pressure passes (divergence → Jacobi → gradient subtract) follow the same binding pattern with dedicated in/out pairs; their kernels:

```wgsl
// divergence: 0.5 * (right.x - left.x + up.y - down.y), stored in channel .w
// jacobi:     p = (left + right + up + down - divergence) / 4      — run ≤ 24 dispatches
// project:    v -= 0.5 * vec2f(pRight - pLeft, pUp - pDown)
```

Neighbor loads with `textureLoad` and toroidal wrap:

```wgsl
fn wrap(c: vec2i, n: i32) -> vec2i {
    return vec2i((c.x + n) % n, (c.y + n) % n);
}
```

## JS orchestration (per frame)

```js
advect(srcA → tmp); addForces(srcA → tmp);   // or fold forces into advect
// pressure: copy old pressure (or zeros), then:
for (let i = 0; i < 24; i++) jacobi(pressurePing → pressurePong), swap;
project(velocity+pressure → velocityOut);
swap A/B; render: sample the dye channel in a fragment shader
```

Pass count per frame ≈ 28 — each is trivially parallel; even 512² runs comfortably at 60fps.

## Variants

- **Curl noise instead of full fluid**: add `curl = ∇×noise` to velocity each frame — 90% of the look, 5% of the work; combine with [volumetric-rendering](volumetric-rendering.md).
- **SPH/particles**: Lagrangian fluid for splashy, discrete behavior — build on [particle-system](particle-system.md) (more complex neighbor search; grids are simpler and usually look better for smoke).
- **Obstacles**: zero the velocity inside an SDF mask each projection pass — walls appear in the flow.
- **3D**: same scheme with `rgba32float` 3D textures and 6-tap stencils; cost grows ×N per axis — start 2D.

## Performance

- Jacobi iterations are the budget dial: 24 looks good, 12 looks "wobbly but alive", 40 is wasted on a visual effect.
- `rgba32float` storage textures need no extra feature; if bandwidth-bound, `rgba16float` is usually sufficient (velocity range is small).
- Keep the grid square and ≤ 1024; non-square means two uniform factors and off-by-one bugs in every stencil.

## Combine with

- [reference/compute](../reference/compute.md) — the ping-pong skeleton this assumes
- [multipass-buffer](multipass-buffer.md) — rendering the dye channel with bloom
- [volumetric-rendering](volumetric-rendering.md) — light the dye as a medium
- [procedural-noise](procedural-noise.md) — curl-noise variant
