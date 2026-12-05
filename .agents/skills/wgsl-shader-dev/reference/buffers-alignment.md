# Buffer Layout & Alignment

The #1 source of WGSL porting bugs. Uniform buffers have stricter layout rules than storage buffers, and the GPU-side struct must match the CPU-side struct byte-for-byte. When sizes disagree you get a validation error (`minBindingSize`) — when *alignment* disagrees you get silently corrupted data, which is far worse.

## Alignment and size table (f32-family)

| Type | Align (bytes) | Size (bytes) |
|---|---|---|
| `i32`, `u32`, `f32` | 4 | 4 |
| `vec2<f32>` | 8 | 8 |
| `vec3<f32>` | **16** | **12** ⚠️ |
| `vec4<f32>` | 16 | 16 |
| `matCxR<f32>` | 16 | `C * 16` (each column is padded to 16) |
| `array<T, N>` | align of `T` | `N * stride` |
| `struct S` | max member align | `roundUp(align, sum)` |

`vec3` is the trap: it is **16-aligned but only 12 bytes long**, so `struct { a: vec3f, b: f32 }` puts `b` at offset 16, not 12 — one 4-byte hole.

## Uniform vs storage — the two rules that differ

1. **`vec3` alignment is 16 in both spaces** — the famous rule, unchanged.
2. **Array element stride in the uniform address space rounds up to 16.**

```wgsl
// ⚠️ In var<uniform>: stride of this array is 16, total 128 bytes — NOT 32.
array<f32, 8>
// In var<storage>: stride is 4, total 32 bytes. Same type, different stride!
```

If you truly need a compact `f32` array in a uniform buffer, force the stride the other way:

```wgsl
struct PaddedF32 { @size(16) v: f32 }   // exactly 16 bytes, align 4 → array stride 16
var<uniform> table: array<PaddedF32, 8>;   // 128 bytes, matches array<f32,8> uniform layout
```

Prefer the simplest policy: **pack everything as `vec4`s in uniform structs** and unpack in the shader. Zero alignment surprises, and `vec4` math is what GPUs like anyway:

```wgsl
struct Light {
    pos_intensity: vec4f,   // xyz = position, w = intensity       (offset 0)
    dir_range:     vec4f,   // xyz = direction, w = range          (offset 16)
    color_params:  vec4f,   // rgb = color, a = type/kind flag     (offset 32)
}                            // total 48, align 16 — clean
var<uniform> lights: array<Light, 4>;
```

## Worked example — offsets in a uniform struct

```wgsl
struct Camera {                 // offset  size  note
    position:     vec3f,        //    0    12
    pad0:         f32,          //   12     4   ← required hole, make it explicit
    view:         mat4x4f,      //   16    64   aligned to 16 automatically
    near_far:     vec2f,        //   80     8
    fov_aspect:   vec2f,        //   88     8
}                               // total  96 (roundUp(16, 96) = 96, already multiple of 16)
```

Uniform buffer **total size rounds up to a multiple of 16**. If a struct's size isn't a multiple of 16 (e.g. `struct { time: f32 }` = 4 bytes → buffer of 16), allocate the buffer rounded up; `device.limits.minUniformBufferOffsetAlignment` (256 on most impls) governs dynamic offsets.

## Runtime-sized arrays

Legal only as the last member of a storage struct:

```wgsl
struct Particles {
    count: u32,                       // you manage the length yourself
    _pad:  vec3f,
    data:  array<Particle>,           // stride = size of Particle rounded to its align
}
var<storage, read> particles_in:  Particles;
var<storage, read_write> particles_out: Particles;
```

`arrayLength(&particles_in.data)` gives the declared length. In storage space strides are the "natural" ones from the table (no 16-rounding).

## Matching the CPU side

### JavaScript

```js
const N = 12;                                   // vec4 count
const buf = new Float32Array(N);                // write members at fixed offsets
buf.set([x, y, z, 0,  ...], 0);
device.queue.writeBuffer(uniformBuffer, 0, buf);
```

Keep a single source of truth for the layout — a comment block or a small packing helper — and never `writeBuffer` a struct literal object.

### Rust (wgpu + bytemuck)

```rust
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CameraUniform {          // must byte-match the WGSL struct above
    position: [f32; 4],         // glam::Vec3 is 12 bytes — NOT buffer-safe; use [f32;4]
    view: [[f32; 4]; 4],        // or glam::Mat4 (16-aligned, column-major like WGSL)
    near_far: [f32; 2],
    fov_aspect: [f32; 2],
}
```

glam notes (bit us in our own engine more than once):

- `glam::Vec3`/`Vec3A` — `Vec3` is 12 bytes, don't put it in a uniform struct; use `[f32; 4]` or two `Vec4`s.
- `Mat4::from_cols_array_2d(&arr)` treats each inner array as a **column**. If you typed the array reading a math book (row-major), your matrix silently arrives transposed. Prefer `Mat4::from_cols(c0, c1, c2, c3)`.
- `Mat4::perspective_rh(...)` produces WebGPU depth range **[0,1]**; `perspective_rh_gl` produces GL's [-1,1]. In wgpu use the non-`_gl` one.

## Reading validation errors

- `minBindingSize` mismatch: your WGSL struct is bigger than the bound buffer — usually a missing pad or the 16-byte array stride rule.
- Data looks scrambled but renders: struct matches in *size* but a `vec3` field shifted a member — recheck offsets against the table.
- On the Rust side, enable debug asserts: `assert_eq!(size_of::<CameraUniform>(), 96)` next to the buffer creation, or `wgpu::util::DeviceExt::create_buffer_init` will happily take any byte soup.

## See also

- [language.md](language.md) — address spaces overview
- WGSL spec: "Alignment and Size" and "Address Spaces" sections are normative
- [wgpu-rust.md](wgpu-rust.md) — full wgpu binding setup
