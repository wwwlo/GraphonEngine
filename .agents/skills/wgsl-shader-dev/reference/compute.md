# Compute Shader Patterns

Fragment shaders alone can't share state between pixels. When a technique needs feedback (fluid, particles, cellular automata, ping-pong buffers), it's a compute shader writing storage buffers or storage textures. This file is the pattern catalog; the simulation techniques build on it.

## Minimal full example — 2D state evolving in a storage texture

```wgsl
@group(0) @binding(0) var<uniform> U : Uniforms;          // same vec4-packed struct as the harness
@group(0) @binding(1) var stateIn  : texture_2d<f32>;     // read-only storage texture
@group(0) @binding(2) var stateOut : texture_storage_2d<rgba32float, write>;

@compute @workgroup_size(8, 8)
fn cs(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= u32(U.resolution.x) || gid.y >= u32(U.resolution.y)) { return; }
    let c  = vec2i(gid.xy);                    // coords accept i32 or u32
    let st = textureLoad(stateIn, c, 0);

    var acc = vec4f(0.0);
    acc += textureLoad(stateIn, c + vec2i( 1, 0), 0);
    acc += textureLoad(stateIn, c + vec2i(-1, 0), 0);
    acc += textureLoad(stateIn, c + vec2i( 0, 1), 0);
    acc += textureLoad(stateIn, c + vec2i( 0,-1), 0);
    var next = 0.5 * st + 0.125 * acc;         // toy blur/diffusion step
    next.a = st.a;                             // carry a channel untouched if it holds state

    textureStore(stateOut, c, next);
}
```

JS side per frame — two dispatches' worth of plumbing, once:

```js
const pipeline = device.createComputePipeline({ layout: 'auto',
    compute: { module, entryPoint: 'cs' } });
// two textures + two bind groups, A→B and B→A:
const bindGroups = [0, 1].map(i => device.createBindGroup({
    layout: pipeline.getBindGroupLayout(0),
    entries: [
        { binding: 0, resource: { buffer: uniformBuffer } },
        { binding: 1, resource: tex[i].createView() },
        { binding: 2, resource: tex[1 - i].createView() },
    ] }));

function step() {
    const enc = device.createCommandEncoder();
    const pass = enc.beginComputePass();
    pass.setPipeline(pipeline);
    pass.setBindGroup(0, bindGroups[ping]);
    pass.dispatchWorkgroups(Math.ceil(W / 8), Math.ceil(H / 8));
    pass.end();
    device.queue.submit([enc.finish()]);
    ping = 1 - ping;                           // swap — the ping-pong
}
```

Storage textures can't be bound read and write simultaneously for the same texture, and formats are restricted (`rgba32float`, `rgba16float`, `r32float`, `rgba8unorm`, `r32uint`, …). Readable-and-writable in one binding exists (`read_write` access + `textureBarrier`) but needs the `readonly_and_readwrite_storage_textures` feature — plain ping-pong is more portable and often faster anyway.

## Workgroup sizing and shared memory

`@workgroup_size(x, y, z)`, product ≤ 64 guaranteed portable (impls allow up to 256+; query `maxComputeWorkgroupSizeX/Y/Z`). 2D image problems: `(8,8)`. 1D particle problems: `(64)` or `(256)` if you check the limit.

```wgsl
var<workgroup> tile: array<f32, 64>;   // shared by the whole workgroup; 16 KiB budget total

@compute @workgroup_size(8, 8)
fn cs(@builtin(global_invocation_id) gid: vec3u,
      @builtin(local_invocation_id)  lid: vec3u) {
    tile[lid.y * 8 + lid.x] = textureLoad(src, vec2i(gid.xy), 0).r;
    workgroupBarrier();                                   // everyone must hit it — uniform control flow only!

    var sum = 0.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let xy = vec2i(lid.xy) + vec2i(dx, dy);
            if (xy.x >= 0 && xy.x < 8 && xy.y >= 0 && xy.y < 8) {   // edge halo reads fall back to texture:
                sum += tile[xy.y * 8 + xy.x];
            } else {
                sum += textureLoad(src, vec2i(gid.xy) + vec2i(dx, dy), 0).r;
            }
        }
    }
    workgroupBarrier();                                   // before overwriting tile for the next stage
    textureStore(dst, vec2i(gid.xy), vec4f(sum / 9.0, 0.0, 0.0, 1.0));
}
```

A `workgroupBarrier()` inside `if (somethingNonUniform)` is a **validation error**. Move the predicate outside: compute a per-invocation flag, barrier unconditionally, then branch.

## Atomics

`atomic<u32>` / `atomic<i32>` only, in `var<workgroup>` or `var<storage, read_write>`:

```wgsl
struct Histogram { counts: array<atomic<u32>, 256> }
@group(0) @binding(1) var<storage, read_write> hist: Histogram;

let bin = clamp(u32(luma * 255.0), 0u, 255u);
atomicAdd(&hist.counts[bin], 1u);
// atomicLoad, atomicStore, atomicSub, atomicMax, atomicMin,
// atomicExchange, atomicCompareExchangeWeak
```

Read atomic results back with `atomicLoad`, and remember counts are `u32` — convert for display. Global barriers between accumulation and use = separate dispatches.

## The race rules

- Writes to the same location from two invocations, or read-after-write across invocations: undefined **unless** a `workgroupBarrier()` (same workgroup) or a dispatch boundary (anything) separates them.
- Cross-workgroup communication always costs a dispatch boundary. Algorithms that need it (prefix sums, splatting) are structured as multi-pass.
- No `fence`/`memoryOrder` knobs — the model is coarse but simple.

## Overlap with rendering

Compute writing storage → fragment shader reading it in the same frame is fine (pass ordering in one command buffer guarantees visibility). This is how particle systems render: compute update, then a vertex shader *pulls* particles from the storage buffer — no vertex buffers needed (see [particle-system.md](../techniques/particle-system.md)).

## Debugging compute

- Make the compute shader write `gid`-derived colors into a storage texture and view it with the render harness — instant "where does my index math break".
- Read back storage buffers: `buffer.mapAsync(GPUMapMode.READ)` then `getMappedRange()` → `Float32Array`, log a few entries. Unbind the buffer from the pipeline (or copy to a MAP_READ staging buffer) first.
- `dispatchWorkgroups` rounds up: `Math.ceil(n / size)` — an off-by-one here means your last row never runs, or (if the shader lacks the bounds `if`) an out-of-bounds store that validation may or may not catch. Always keep the bounds check in the shader.
