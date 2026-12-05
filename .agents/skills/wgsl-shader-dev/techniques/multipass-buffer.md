# Multipass & Feedback Buffers

Shadertoy's "iChannel ping-pong" and "Buffer A/B", done WebGPU-style: render to offscreen textures, feed them back, chain passes. This is the harness extension every accumulation/blurring/trail effect builds on.

## Use cases

- Temporal accumulation (path tracing, TAA, jittered volumetrics)
- Feedback trails (frame N blends frame N−1)
- Post chains: scene → bright-pass → blur → composite
- G-buffers: MRT (multiple render targets) writing albedo+normal+depth in one pass

## Core idea

The base [harness](../reference/webgpu-harness.md) draws straight to the canvas. The multipass variant adds:

1. **Offscreen target(s)**: `rgba16float` textures (HDR intermediates; keep `rgba8unorm` for the final canvas only).
2. **Two pipelines**: pass A renders the scene into the offscreen texture; pass B reads it (as `texture_2d<f32>`) and renders to the canvas.
3. **Feedback**: allocate *two* offscreen textures and swap each frame — the shader reads last frame's output. That single trick = trails, accumulation, simulations (with compute, see [reference/compute](../reference/compute.md)).

## Implementation — the two-pass feedback harness

Changes to the base harness `init()`:

```js
const [W, H] = [canvas.width, canvas.height];
const texOpts = { size: [W, H], format: 'rgba16float',
                  usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.TEXTURE_BINDING };
let texA = device.createTexture(texOpts);
let texB = device.createTexture(texOpts);

// scene pass: writes rgba16float offscreen; shader declares
//   @group(0) @binding(1) var prevFrame : texture_2d<f32>;   ← last frame (feedback)
const scenePipe = device.createRenderPipeline({
    layout: 'auto',
    vertex:   { module: vModule, entryPoint: 'vs' },
    fragment: { module: sceneModule, entryPoint: 'fs_main', targets: [{ format: 'rgba16float' }] },
    primitive: { topology: 'triangle-list' },
});
// composite pass: reads the texture, draws to the canvas
const postPipe = device.createRenderPipeline({ /* …targets: [{ format }] (canvas format)… */ });
```

Per frame:

```js
const enc = device.createCommandEncoder();

// pass 1: scene → texA (reading texB = previous frame)
const bgScene = device.createBindGroup({ layout: scenePipe.getBindGroupLayout(0),
    entries: [
        { binding: 0, resource: { buffer: uniformBuffer } },
        { binding: 1, resource: texB.createView() },      // history
    ] });
let pass = enc.beginRenderPass({ colorAttachments: [{
    view: texA.createView(), clearValue: { r: 0, g: 0, b: 0, a: 1 },
    loadOp: 'clear', storeOp: 'store' }] });
pass.setPipeline(scenePipe); pass.setBindGroup(0, bgScene); pass.draw(3); pass.end();

// pass 2: texA → canvas
const bgPost = device.createBindGroup({ layout: postPipe.getBindGroupLayout(0),
    entries: [
        { binding: 0, resource: { buffer: uniformBuffer } },
        { binding: 1, resource: texA.createView() },
        { binding: 2, resource: smp },
    ] });
pass = enc.beginRenderPass({ colorAttachments: [{
    view: context.getCurrentTexture().createView(),
    clearValue: { r: 0, g: 0, b: 0, a: 1 }, loadOp: 'clear', storeOp: 'store' }] });
pass.setPipeline(postPipe); pass.setBindGroup(0, bgPost); pass.draw(3); pass.end();

device.queue.submit([enc.finish()]);
[texA, texB] = [texB, texA];          // the feedback swap
```

Recreate both textures on resize (and recreate bind groups — views are tied to textures).

The shader-side accumulation pattern (the workhorse of [path-tracing-gi](path-tracing-gi.md)):

```wgsl
@group(0) @binding(1) var prevFrame : texture_2d<f32>;

// in fs_main:
let prev = textureLoad(prevFrame, vec2i(fragPx), 0).rgb;    // exact texel — no sampler blur
var col  = (prev * accumulationCount + newSample) / (accumulationCount + 1.0);
```

Feedback trails (the other classic):

```wgsl
var col = newContent * 0.9 + textureLoad(prevFrame, vec2i(fragPx), 0).rgb * 0.96;  // ADJUST decay
```

## Variants

- **More passes**: bright-pass → 5-level blur pyramid → composite; each pass is one more pipeline + one more render pass in the same encoder. Passes execute in order within one command buffer — intermediate textures are ready when the next pass reads them.
- **MRT / G-buffer** — one pass, many targets:

```wgsl
struct GBuffer {
    @location(0) albedo:  vec4f,
    @location(1) normal:  vec4f,      // xyz + roughness in w
}
@fragment fn fs(...) -> GBuffer { ... }

// JS: targets: [{ format: 'rgba8unorm' }, { format: 'rgba16float' }] — same pass, colorAttachments[0..1]
```

Later passes read both textures — deferred lighting, SSAO ([ambient-occlusion](ambient-occlusion.md)), SSR.

- **Compute instead of render passes** for state manipulation (simulations) — storage textures ping-pong exactly like this, minus the raster pipeline: [reference/compute](../reference/compute.md).
- **Downsampled intermediates**: half-res volumetrics/AO pass, then bilateral upsample in the composite — [post-processing](post-processing.md).

## Performance

- Each extra pass costs a full-screen texture write + read; `rgba16float` doubles bandwidth vs 8-bit — use it only where HDR/precision matters.
- Passes in one command buffer batch fine; the API overhead is per-pass, not per-frame — chain 5 passes freely.
- `textureLoad` on history (exact texel) is both faster and artifact-free vs `textureSample` when resolutions match.

## Combine with

- [path-tracing-gi](path-tracing-gi.md), [volumetric-rendering](volumetric-rendering.md) — accumulation consumers
- [post-processing](post-processing.md) — the composite pass content
- [reference/compute](../reference/compute.md) — storage-texture variant for sims
- [webgpu-harness](../reference/webgpu-harness.md) — the base this extends
