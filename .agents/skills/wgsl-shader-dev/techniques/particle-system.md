# Particle Systems

GPU particles, the WebGPU way: state in a storage buffer, one compute kernel updates, and the vertex shader **pulls** directly from that buffer — no vertex buffers, no index buffers, no CPU round-trips.

## Use cases

- Sparks, embers, rain, snow, confetti
- Swarms/boids (add neighbor forces), explosions
- Splats for [fluid-simulation](fluid-simulation.md) or trail renderers

## Core idea

- **State**: `array<Particle>` in a storage buffer, where `Particle` is vec4-packed.
- **Update**: compute kernel at `workgroup_size(64)`, one invocation per particle, read/write in place (`read_write`).
- **Render**: vertex-pulling — the vertex shader derives everything from `@builtin(vertex_index)`: particle id = `vi / 6`, quad corner = `vi % 6`, position loaded from storage. Draw with `draw(6 · N)` and no GPU vertex buffers at all.

## Implementation

```wgsl
struct Sim {
    time_delta:  vec4f,    // x = dt, y = aspect, z = spawn rate, w = gravity
    emitter:     vec4f,    // xy = emit position (clip space), z = spread, w = speed
}
@group(0) @binding(0) var<uniform> sim : Sim;

struct Particle {
    pos_life: vec4f,       // xy = position (clip space), z = life remaining (s), w = max life
    vel_seed: vec4f,       // xy = velocity, z = random seed, w = size
}
@group(0) @binding(1) var<storage, read_write> particles : array<Particle>;

const COUNT = 4096u;                                  // ADJUST; must match buffer size

fn hash11(n: u32) -> f32 {                            // procedural-noise.md
    var x = n;
    x = x ^ (x >> 16u); x = x * 0x45d9f3bu; x = x ^ (x >> 16u);
    return f32(x) / 4294967296.0;
}

@compute @workgroup_size(64)
fn update(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= COUNT) { return; }
    var p = particles[gid.x];

    p.pos_life.z -= sim.time_delta.x;                 // age
    if (p.pos_life.z <= 0.0) {                        // respawn at the emitter
        let s = p.vel_seed.z;
        let spawn = sim.emitter.xy + (vec2f(hash11(s), hash11(s + 7u)) - 0.5) * sim.emitter.z;
        let spawnVel = (vec2f(hash11(s + 13u), hash11(s + 29u)) - 0.5) * sim.emitter.w
                       + vec2f(0.0, 0.3);             // ADJUST: initial velocity
        let life = 1.0 + hash11(s + 41u) * 2.0;       // ADJUST: lifetime 1–3 s
        p.pos_life = vec4f(spawn, life, life);
        p.vel_seed = vec4f(spawnVel, p.vel_seed.zw);
    }

    p.vel_seed.y -= sim.time_delta.w * sim.time_delta.x;      // gravity
    p.pos_life.x += p.vel_seed.x * sim.time_delta.x;
    p.pos_life.y += p.vel_seed.y * sim.time_delta.x;

    // bounce off screen edges (clip space):
    if (abs(p.pos_life.x) > 1.0) { p.vel_seed.x *= -0.8; p.pos_life.x = sign(p.pos_life.x) * 1.0; }
    if (abs(p.pos_life.y) > 1.0) { p.vel_seed.y *= -0.8; p.pos_life.y = sign(p.pos_life.y) * 1.0; }

    particles[gid.x] = p;
}
```

The render pass — vertex pulling:

```wgsl
struct VsOut {
    @builtin(position) pos : vec4f,
    @location(0) fade : f32,
}
@group(0) @binding(0) var<uniform> sim : Sim;              // same layout, second pipeline
@group(0) @binding(1) var<storage, read> particles : array<Particle>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
    let pi = vi / 6u;                                     // particle index
    let corner = vi % 6u;                                 // two triangles per particle
    let p = particles[pi];

    let half = p.vel_seed.w * 0.004;                      // quad half-size in clip units
    var quad = array<vec2f, 6>(
        vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(-1.0, 1.0),
        vec2f(-1.0,  1.0), vec2f(1.0, -1.0), vec2f(1.0,  1.0));
    let c = quad[corner];

    var o: VsOut;
    o.pos = vec4f(p.pos_life.xy + c * half, 0.0, 1.0);
    o.fade = clamp(p.pos_life.z / p.pos_life.w, 0.0, 1.0);
    return o;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let warm = vec3f(1.0, 0.55, 0.2);                     // ADJUST: color
    return vec4f(warm * in.fade, in.fade * in.fade);      // premultiplied alpha-ish fade
}
```

JS side:

```js
// buffers: one storage buffer, COUNT * 32 bytes (2 × vec4)
// update pass:  dispatchWorkgroups(Math.ceil(COUNT / 64));
// render pass:  pass.draw(6 * COUNT);   // vertex pulling: no vertex/index buffers bound
```

Initialize the particle buffer once with seeds (`vel_seed.z` must differ per particle or they respawn identically — fill with `i` on the CPU, or a dedicated init kernel).

## Variants

- **Boids**: each particle scans neighbors — O(N²) brute force is fine to ~4096; beyond that, spatial hash in a second buffer.
- **Attracted-to-mouse**: `vel += (mouse - pos) * k / (dist² + ε)` — instant interactivity.
- **Additive blending**: `blend: { color: { srcFactor: 'one', dstFactor: 'one' } }` on the render pipeline — glow for sparks/embers (then no sort needed).
- **Sorted alpha**: sort into bins with atomics ([reference/compute](../reference/compute.md)) — only if you need correct non-additive transparency.

## Performance

- Update is trivially parallel; the real cost is the buffer read in `vs` — 6 invocations re-read each particle. Fine to ~100k particles; beyond that render 1 vertex per particle as points or use an index buffer to reuse loads.
- Everything stays on GPU — `mapAsync` readback only for debugging.
- `rgba`-packing keeps each particle at exactly 32 bytes (2 × 16) — cache-friendly and alignment-clean ([buffers-alignment](../reference/buffers-alignment.md)).

## Combine with

- [reference/compute](../reference/compute.md) — dispatch and readback patterns
- [fluid-simulation](fluid-simulation.md) — particles as splat sources
- [multipass-buffer](multipass-buffer.md) — bloom over additive particles
- [simulation-physics](simulation-physics.md) — constraints between particles (cloth/rope)
