# WebGPU Harness — Shadertoy-style fullscreen quad

A single-file HTML harness that plays the role Shadertoy plays for GLSL: paste a fragment shader, see it run. Every *fragment-stage* technique file in this skill targets this convention. Compute-stage techniques (fluid, particles, cellular automata, multipass) extend it — see [compute.md](compute.md) and [multipass-buffer.md](../techniques/multipass-buffer.md).

## The convention all technique files assume

Uniforms are **vec4-packed** so no alignment rules can bite ([buffers-alignment.md](buffers-alignment.md)):

```wgsl
struct Uniforms {
    resolution : vec4f,   // xy: canvas size in px; zw: 1/size
    mouse      : vec4f,   // xy: px, y-down; z: held-button bitmask; w: wheel accumulator
    time_frame : vec4f,   // x: seconds; y: frame number (as f32); z,w: free for experiments
}
@group(0) @binding(0) var<uniform> U : Uniforms;
```

And every fragment entry point starts with the **Screen block**:

```wgsl
@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;                              // pixels, origin TOP-LEFT, y down
    let uv     = fragPx * U.resolution.zw;            // 0..1, y down — matches texture origin
    let f      = vec2f(fragPx.x, res.y - fragPx.y);   // y-up pixels (ShaderToy orientation)
    let p      = (2.0 * f - res) / res.y;             // centered, aspect-corrected, y up

    // ... technique code ...

    return vec4f(color, 1.0);
}
```

Orientation policy, stated once:

- **2D art, patterns, ray-marched 3D**: use `p` (y up). Scenes have +Y up, same as Shadertoy, so ports are drop-in.
- **Anything sampling textures or reading render targets**: use `uv` (y down). It matches the WebGPU texture origin exactly — no flips anywhere in the pipeline.
- Images uploaded as textures use `flipY: true` (below) so they look right when sampled with `uv`-or-`p` as you prefer; with `p` (y-up) set `flipY: false` instead. Pick one convention per shader.

## Complete harness (save as `index.html`, open in a WebGPU browser)

```html
<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>WGSL harness</title>
<style>
  html, body { margin: 0; height: 100%; overflow: hidden; background: #000; }
  canvas { width: 100vw; height: 100vh; display: block; }
  #err { position: fixed; inset: 0; overflow: auto; white-space: pre-wrap;
         color: #f88; background: #000c; font: 13px monospace; padding: 12px; }
</style>
</head>
<body>
<canvas id="c"></canvas>
<script>
// ---------- shader code ----------
const PREAMBLE = /*wgsl*/`
struct Uniforms {
    resolution : vec4f,
    mouse      : vec4f,
    time_frame : vec4f,
}
@group(0) @binding(0) var<uniform> U : Uniforms;
`;

const VERT = /*wgsl*/`
struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0)       uv : vec2f,
}
@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
    var p = array<vec2f,3>(vec2f(-1.0,-1.0), vec2f(3.0,-1.0), vec2f(-1.0,3.0));
    var o: VsOut;
    o.pos = vec4f(p[vi], 0.0, 1.0);
    o.uv  = p[vi] * 0.5 + vec2f(0.5);      // 0..1, y down (native)
    return o;
}
`;

const FRAG = /*wgsl*/`
fn palette(t: f32) -> vec3f {
    let a = vec3f(0.5, 0.5, 0.5); let b = vec3f(0.5, 0.5, 0.5);
    let c = vec3f(1.0, 1.0, 1.0); let d = vec3f(0.0, 0.33, 0.67);
    return a + b * cos(6.28318 * (c * t + d));
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let uv     = fragPx * U.resolution.zw;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    var col = 0.5 + 0.5 * cos(U.time_frame.x + p.xyx + vec3f(0.0, 2.0, 4.0));
    return vec4f(col, 1.0);
}
`;
// ---------- end shader code ----------

const canvas = document.getElementById('c');

function showError(msg) {
    let el = document.getElementById('err');
    if (!el) { el = document.createElement('pre'); el.id = 'err'; document.body.appendChild(el); }
    el.textContent += msg + '\n';
}

async function compileShader(device, code) {
    const m = device.createShaderModule({ code });
    const info = await m.getCompilationInfo();
    for (const msg of info.messages) {
        const line = code.slice(0, msg.offset).split('\n').length;
        const text = `shader line ${line} [${msg.type}]: ${msg.message}`;
        if (msg.type === 'error') { showError(text); } else { console.warn(text); }
    }
    if (info.messages.some(x => x.type === 'error')) throw new Error('shader compilation failed');
    return m;
}

async function init() {
    if (!navigator.gpu) { showError('WebGPU is not available (needs Chrome/Edge 113+, Firefox 141+).'); return; }
    const adapter = await navigator.gpu.requestAdapter();
    const device  = await adapter.requestDevice();
    device.addEventListener('uncapturederror', e => showError('GPU error: ' + (e.error.message || e.error)));
    const context = canvas.getContext('webgpu');
    const format  = navigator.gpu.getPreferredCanvasFormat();
    context.configure({ device, format, alphaMode: 'opaque' });

    const vModule  = await compileShader(device, VERT);
    const fModule  = await compileShader(device, PREAMBLE + FRAG);
    const pipeline = device.createRenderPipeline({
        layout: 'auto',
        vertex:   { module: vModule, entryPoint: 'vs' },
        fragment: { module: fModule, entryPoint: 'fs_main', targets: [{ format }] },
        primitive: { topology: 'triangle-list' },
    });

    const uniformBuffer = device.createBuffer({
        size: 48, usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST });
    const bindGroup = device.createBindGroup({
        layout: pipeline.getBindGroupLayout(0),
        entries: [{ binding: 0, resource: { buffer: uniformBuffer } }] });

    // ----- uniforms: 12 floats = 48 bytes, one source of truth -----
    const U = new Float32Array(12);
    //  [0]=resX [1]=resY [2]=1/resX [3]=1/resY
    //  [4]=mouseX [5]=mouseY [6]=buttons [7]=wheel
    //  [8]=time(s) [9]=frame [10],[11]=free
    let buttons = 0;
    const toCanvasPx = e => {
        const r = canvas.getBoundingClientRect();
        const kx = canvas.width / r.width, ky = canvas.height / r.height;
        U[4] = (e.clientX - r.left) * kx;
        U[5] = (e.clientY - r.top)  * ky;   // stays y-down like clientY
    };
    canvas.addEventListener('pointermove', toCanvasPx);
    canvas.addEventListener('pointerdown', e => { buttons |= (1 << e.button); toCanvasPx(e); });
    window.addEventListener('pointerup',   e => { buttons &= ~(1 << e.button); });
    canvas.addEventListener('wheel', e => { U[7] += Math.sign(e.deltaY); e.preventDefault(); }, { passive: false });

    const resize = () => {
        const dpr = Math.min(window.devicePixelRatio || 1, 2);   // cap cost on 4K
        canvas.width  = Math.max(1, Math.floor(canvas.clientWidth  * dpr));
        canvas.height = Math.max(1, Math.floor(canvas.clientHeight * dpr));
    };
    new ResizeObserver(resize).observe(canvas); resize();

    let frame = 0;
    function tick(tms) {
        U[0] = canvas.width;  U[1] = canvas.height;
        U[2] = 1 / canvas.width; U[3] = 1 / canvas.height;
        U[6] = buttons;
        U[8] = tms * 0.001;  U[9] = frame++;
        device.queue.writeBuffer(uniformBuffer, 0, U);

        const enc  = device.createCommandEncoder();
        const pass = enc.beginRenderPass({ colorAttachments: [{
            view: context.getCurrentTexture().createView(),
            clearValue: { r: 0, g: 0, b: 0, a: 1 },
            loadOp: 'clear', storeOp: 'store' }] });
        pass.setPipeline(pipeline);
        pass.setBindGroup(0, bindGroup);
        pass.draw(3);                       // one fullscreen triangle, no vertex buffers
        pass.end();
        device.queue.submit([enc.finish()]);
        requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
}
init().catch(e => showError(e.stack || String(e)));
</script>
</body>
</html>
```

Notes:

- The fragment module is `PREAMBLE + FRAG`, so technique code never repeats the `Uniforms` struct — keep that split when you swap shaders.
- `getCompilationInfo()` surfaces WGSL errors with line numbers *before* pipeline creation; naga (Firefox's implementation) and Tint (Chrome's) disagree on some edge cases, so test in both if you distribute.
- Run from a local server (`python -m http.server` / `npx serve`) if you add image or data loading — WebGPU itself works from `file://`, but texture fetches don't.

## Adding a texture (iChannel-style)

Declare in the fragment module:

```wgsl
@group(0) @binding(1) var sceneTex: texture_2d<f32>;
@group(0) @binding(2) var texSmp:   sampler;
```

Extend `init()` after the bind group creation (and pass the extra entries):

```js
async function loadImageTexture(device, url) {
    const img = new Image(); img.src = url; await img.decode();
    const bmp = await createImageBitmap(img);
    const tex = device.createTexture({
        size: [bmp.width, bmp.height], format: 'rgba8unorm',
        usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST });
    device.queue.copyExternalImageToTexture(
        { source: bmp, flipY: true },        // see orientation policy above
        { texture: tex }, [bmp.width, bmp.height]);
    return tex;
}
const imgTex = await loadImageTexture(device, 'photo.jpg');
const smp = device.createSampler({ magFilter: 'linear', minFilter: 'linear',
                                   mipmapFilter: 'linear', addressModeU: 'repeat', addressModeV: 'repeat' });
const bindGroup = device.createBindGroup({
    layout: pipeline.getBindGroupLayout(0),
    entries: [
        { binding: 0, resource: { buffer: uniformBuffer } },
        { binding: 1, resource: imgTex.createView() },
        { binding: 2, resource: smp },
    ] });
```

`layout: 'auto'` picks up whatever the module declares, so bindings only need to appear in the shader *and* the bind group together.

## Speed dial for iteration

- Hot-reload: put `FRAG` in a separate `.wgsl` file, `fetch()` it, recompile, swap the pipeline on a keystroke — 20 lines on top of this harness.
- Render-to-file for CI-style visual checks: draw to an offscreen `rgba8unorm` texture, `copyTextureToBuffer` with 256-byte row alignment, `mapAsync` → PNG. (Same trick is how you unit-test shaders.)
