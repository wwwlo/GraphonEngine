# Cellular Automata

Grids of cells updating by local rules — Game of Life, forest fires, reaction-diffusion, cave generation. The purest use of the compute ping-pong.

## Use cases

- Game of Life and its colorful relatives (Bright Life, Day&Night)
- Reaction-diffusion (coral, animal patterns)
- Generative level design (cellular-automata cave smoothing)

## Core idea

Two identical state textures, A and B. Read from A, write rule(Neighborhood(A)) into B, swap. All state lives in the texture — no buffers needed for Moore/von-Neumann neighborhoods.

## Implementation

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var stateIn  : texture_2d<f32>;                     // r = alive, g = age
@group(0) @binding(2) var stateOut : texture_storage_2d<rgba8unorm, write>;

fn cellLoad(p: vec2i, size: vec2i) -> f32 {
    let w = (p + size) % size;                       // toroidal wrap — edges are neighbors
    return textureLoad(stateIn, w, 0).r;
}

@compute @workgroup_size(8, 8)
fn life(@builtin(global_invocation_id) gid: vec3u) {
    let size = vec2i(textureDimensions(stateOut));
    let c = vec2i(gid.xy);
    if (c.x >= size.x || c.y >= size.y) { return; }

    var n = 0.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            if (dx != 0 || dy != 0) { n += cellLoad(c + vec2i(dx, dy), size); }
        }
    }
    let me = cellLoad(c, size);

    var alive = 0.0;
    if (me > 0.5) {
        alive = select(0.0, 1.0, n == 2.0 || n == 3.0);          // survive
    } else {
        alive = select(0.0, 1.0, n == 3.0);                      // birth
    }

    let prevAge = textureLoad(stateIn, c, 0).g;
    let age = select(0.0, min(prevAge + 0.01, 1.0), me > 0.5);   // age survives with the cell
    textureStore(stateOut, c, vec4f(alive, age, 0.0, 1.0));
}
```

Rendering is a trivial fragment pass sampling the state texture with the [harness](../reference/webgpu-harness.md) conventions:

```wgsl
@group(0) @binding(1) var state : texture_2d<f32>;
@group(0) @binding(2) var smp : sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let uv = pos.xy * U.resolution.zw;               // y-down matches the grid: row 0 renders at top
    let cell = textureLoad(state, vec2i(uv * U.resolution.xy), 0);   // 1:1 cells ↔ pixels
    let hot = cell.g;                                // age → color
    return vec4f(vec3f(0.2 + 0.8 * hot, 0.9 * hot + 0.3 * cell.r, 0.4 * hot) * cell.r, 1.0);
}
```

Or without compute at all — the same rule as a fragment pass ping-ponged between two rgba8 textures (the [multipass-buffer](multipass-buffer.md) harness): keep `textureLoad` for reading neighbors (integer texel access, no sampler, no derivative worries) and write with a normal render pass — the rule code is identical.

## Seeding and interaction

Initial state via a CPU upload (`queue.writeBuffer` into a staging → copy), or in-shader:

```wgsl
// init kernel: random soup, ~25% alive
let alive = step(0.75, hash21(vec2f(c)));            // procedural-noise.md
```

Mouse interaction — paint life at the pointer (fragment/compute both fine):

```wgsl
let d = length((vec2f(c) + 0.5) - U.mouse.xy);
if (U.mouse.z > 0.0 && d < 8.0) { alive = 1.0; }
```

## Variants

- **Reaction-diffusion (Gray-Scott)**: state.r = u, state.g = v; laplacian via the 9-point stencil (weights 0.2 cross, 0.05 diag); two rate params `f`, `k` pick the pattern — coral, mitosis, waves. The most visually rewarding CA; ~30 lines beyond this file's skeleton.
- **Cave smoothing**: binary grid, 4–5 iterations of "alive if ≥5 of 8 neighbors alive" — instant dungeon walls.
- **Falling sand**: needs directional update order (down then sideways) — process rows in alternating parity dispatches to avoid directional bias.
- **Smooth-life** (continuous GoA): cells hold floats in [0,1], neighborhood = two ring integrals — organic "glider soup".

## Performance

- One texture read per neighbor: 8 reads/cell. A 32-byte workgroup tile in `var<workgroup>` cuts it to 12 (shared-memory trick from [reference/compute](../reference/compute.md)) — worth it above 2048² grids only.
- `rgba8unorm` state is fine for binary/fractional rules; reaction-diffusion wants `rgba16float` (values drift far from [0,1] mid-simulation).
- The swap is a bind-group swap, not a copy — never copy textures per frame.

## Combine with

- [reference/compute](../reference/compute.md) — the ping-pong machinery in full
- [multipass-buffer](multipass-buffer.md) — fragment-side ping-pong variant
- [procedural-noise](procedural-noise.md) — seeding, per-cell hash
- [water-ocean](water-ocean.md) — wave-equation cells are the same ping-pong with different math
