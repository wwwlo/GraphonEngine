# WGSL in wgpu (Rust)

For taking a technique beyond the [webgpu-harness.md](webgpu-harness.md) into a native engine (wgpu). API names are wgpu ≥ 0.20 style; minor fields shift between versions — match your pinned one.

## Pipeline skeleton for a fullscreen pass

```rust
let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
    label: Some("composite"),
    source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/composite.wgsl").into()),
});

let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
    entries: &[
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: Some(std::num::NonZeroU64::new(48).unwrap()),
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        // sampler at binding 2 …
    ],
    label: None,
});

let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
    bind_group_layouts: &[&bgl],
    push_constant_ranges: &[],
    label: None,
});
```

Keep WGSL in real `shaders/*.wgsl` files with `include_str!` — editors, naga-based linting, and diffing all work; template literals rot. Hot-reload during development: watch the directory, `create_shader_module` + `create_render_pipeline` again, swap behind an `ArcSwap`; the old pipeline stays valid until dropped.

## Surface setup

```rust
let caps = surface.get_capabilities(&adapter);
let format = caps.formats[0];          // usually bgra8unorm / rgba8unorm — sRGB variants only if you intend them
```

⚠️ If the format is srgb (`bgra8unorm-srgb`), your shader output is treated as linear and converted — do **not** also apply gamma in the shader, or the image double-brightens. Convention: render to linear HDR (rgba16float), tone-map + gamma once in the final pass to an srgb target — see [post-processing.md](../techniques/post-processing.md).

## Validation and errors

wgpu parses WGSL with naga — the same implementation as Firefox. Errors arrive async; capture them near the creation site:

```rust
device.push_error_scope(wgpu::ErrorFilter::Validation);
let pipeline = create_something();
if let Some(err) = device.pop_error_scope().await {
    eprintln!("pipeline error: {err}");     // includes WGSL naga messages with line numbers
}
device.on_uncaptured_error(Box::new(|e| panic!("uncaptured wgpu error: {e}")));  // set once at startup
```

## Depth: NDC z is [0, 1] — not GL's [-1, 1]

WebGPU/Vulkan/D3D map near → 0, far → 1. This single convention poisons *everything* that reconstructs the world from a depth buffer if you port GL code naively:

```wgsl
// stored depth d in [0,1] → view-space distance along -Z:
fn linearize(d: f32, near: f32, far: f32) -> f32 {
    return near * far / (far - d * (far - near));
}

// full world position from depth (any projection):
let ndc    = vec3f(screenUv * 2.0 - 1.0, d);       // screenUv: 0..1, y-down — matches framebuffer origin
let viewH  = invProjView * vec4f(ndc, 1.0);
let world  = viewH.xyz / viewH.w;
```

A GL-legacy `d * 2.0 - 1.0` remap before linearization silently shifts every reconstructed position — SSAO, light marching, reflections, shadow TAA all start crawling or ghosting. (Bit us in our own engine once: it took a whole debugging saga to find.) If you must reuse a GL matrix, port the matrix, never patch the depth.

Matrix libraries:

- `glam::Mat4::perspective_rh(fov_y, aspect, near, far)` → depth **[0,1]** (WebGPU-correct). `perspective_rh_gl` → [-1,1]; don't use it with wgpu.
- `Mat4::from_cols_array_2d(&a)` treats inner arrays as **columns**. A row-major-looking literal arrives transposed; prefer `Mat4::from_cols(c0, c1, c2, c3)` or `from_translation * rotation * scale` builders.
- glam is right-handed, Y-up — matches WebGPU's "NDC y down" only after the projection flips y, which `perspective_rh` already does.

`glam::Vec3` is 12 bytes — never place it in a uniform struct (see [buffers-alignment.md](buffers-alignment.md)); use `[f32; 4]` or `Vec4`.

## Upload patterns

```rust
#[repr(C)] #[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms { resolution: [f32; 4], mouse: [f32; 4], time_frame: [f32; 4] }   // 48 bytes

queue.write_buffer(&uniform_buf, 0, bytemuck::cast_slice(&[u]));
assert_eq!(std::mem::size_of::<Uniforms>(), 48);   // keep next to the buffer creation
```

Texture from CPU data: `create_texture_with_init` (util feature) or manual staging buffer + `copy_buffer_to_texture`, minding `bytes_per_row` alignment of 256 for copies.

## Things that differ from the browser

- Native-only features: `shader-f16`, push constants (small amounts, e.g. ≤ 128 bytes guaranteed), storage texture `read_write`, timestamp queries, subgroups. Don't reach for them if the shader should also run on the web.
- `downlevel_webgl2` targets don't support storage buffers or WGSL at all — irrelevant unless you care about WebGL2 fallback.
- Default limits are the same spec-guaranteed floors, but native adapters usually grant more (`adapter.limits`).

## Rendering loop hygiene

- Recreate the surface on window resize (`surface.configure(...)`), recreate the depth texture with it — a stale depth attachment is a validation error.
- `view_formats` when using srgb views of a linear texture.
- Frame pacing: `SurfaceTexture::present()` vs manual throttling — for shader-iteration harnesses just vsync via `present_mode: Fifo`.
