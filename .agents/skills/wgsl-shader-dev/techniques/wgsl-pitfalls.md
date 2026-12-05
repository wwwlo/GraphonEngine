# WGSL Pitfalls

The error catalogue — every way WGSL/WebGPU differs from GLSL/WebGL in ways that bite. Each item: symptom → cause → fix. The reference counterparts: [glsl-to-wgsl](../reference/glsl-to-wgsl.md) (translation dictionary) and [buffers-alignment](../reference/buffers-alignment.md) (layout deep-dive).

## Coordinate conventions

**Y direction.** `@builtin(position)` in the fragment stage and every texture origin are **top-left, y down**. Symptom: ShaderToy ports render upside down; textures sampled with y-up UVs flip. Fix: flip once in the harness Screen block (`vec2f(pos.x, res.y - pos.y)`), never per-effect.

**NDC z ∈ [0, 1].** Symptom: everything reconstructed from depth (SSAO, SSR, light marching, shadow TAA) crawls, ghosts, or sits in the wrong place — especially in motion. Cause: GL-legacy `depth * 2 - 1` remap. Fix: linearize with `near·far / (far - d·(far-near))` and use `perspective_rh` (not `_gl`) matrices — [wgpu-rust](../reference/wgpu-rust.md).

**dpdy sign.** Screen y-down flips the handedness of derivative-based normals. Symptom: `cross(dpdx(p), dpdy(p))` normals point inward; lighting reads "from the wrong side". Fix: `cross(dpdy(p), dpdx(p))` or orient-toward-camera with `select`.

## Validation errors (the compile-time classics)

**`textureSample` in non-uniform control flow.** Symptom: "must only be called from uniform control flow". Cause: sampling inside `if (varying > …)` — implicit derivatives need all invocations in the quad to agree. Fix: `textureSampleLevel(…, 0.0)`, or hoist the sample out of the branch. Same rule for `dpdx/dpdy/fwidth` and `workgroupBarrier`.

**Integer varyings without `@interpolate(flat)`.** Symptom: pipeline creation fails with interpolation mismatch. Fix: `@location(n) @interpolate(flat) id: i32`.

**`select` argument order.** Not an error — a silent logic bug. `select(falseValue, trueValue, condition)`: `cond ? a : b` → `select(b, a, cond)`. Symptom: inverted conditions that "should obviously work".

**`workgroupBarrier` under divergent flow.** Symptom: validation error, or a hang on some drivers. Fix: predicate first, barrier unconditionally, branch after — pattern in [compute](../reference/compute.md).

**minBindingSize mismatch.** Symptom: bind group creation fails. Cause: WGSL struct bigger than the buffer — usually the uniform 16-byte array-stride rule or a missing pad. Fix: [buffers-alignment](../reference/buffers-alignment.md).

## Silent corruption (the runtime classics)

**`vec3` alignment.** `vec3<f32>` is 16-aligned, 12 long. `struct { v: vec3f, f: f32 }` has `f` at offset 16. Symptom: members arrive scrambled though sizes match. Fix: pack uniforms as `vec4`s.

**Uniform array stride = 16.** `array<f32, 8>` in `var<uniform>` occupies 128 bytes, not 32. Symptom: half the buffer looks like garbage. Fix: wrap in `struct { @size(16) v: f32 }` or use `vec4` packing.

**`%` is not `mod`.** `x % y` = `x - y·trunc(x/y)`; GLSL `mod` floors. Symptom: patterns break on negative coordinates (mirrored UVs, wraps). Fix: `x - y * floor(x / y)`.

**No implicit conversions.** `f32Var * intVar` is a hard error; `u32(i32)` truncates; `i32(2.7)` = 2, not 3. Only *literals* (`1`, `2.0`) convert freely.

**sin-hashes.** `fract(sin(dot(p, …)) * 43758.5)` differs across GPUs (large-argument sin precision) and dies at big coordinates. Fix: integer hashes — [procedural-noise](procedural-noise.md).

**Out-of-bounds `textureLoad` returns zero** (no crash, no clamp). Symptom: black edges from `vec2i(uv * res)` at exactly uv=1. Fix: clamp indices or accept the border.

**Uninitialized nothing.** Everything is zero-initialized — including the bug where you *accidentally* rely on a zero (`age` starts at 0, `count` at 0) and it works until it doesn't.

## Compute traps

**Races across workgroups.** Results of another workgroup's writes are invisible until the next dispatch. Symptom: algorithms work at small sizes (one workgroup) and break at large. Fix: restructure as multi-pass.

**Reading and writing the same storage texture in one dispatch** is undefined. Fix: ping-pong (two textures, swap bind groups).

**`atomic<T>` only on `i32`/`u32`**, only in storage (`read_write`) or workgroup vars. Symptom: "cannot declare atomic of type f32" — accumulate in fixed point or bins.

**Bounds-check every invocation** — `dispatchWorkgroups(ceil(n/64))` overshoots; the guard `if (gid.x >= n) { return; }` is mandatory, not optional.

## Porting traps (GLSL habits that misfire)

- `mat3(mat4)` / matrix-from-matrix constructors don't exist — `mat3x3f(m[0].xyz, m[1].xyz, m[2].xyz)`.
- `inverse()` doesn't exist; `transpose()` and `determinant()` do.
- `atan2(y, x)` not `atan(y, x)`; `inverseSqrt` not `inversesqrt`.
- Chained swizzles (`v.xyz.xy`) are invalid — intermediate `let`.
- **Swizzle assignment doesn't exist**: `v.xy = p;` and `v.xy += p;` are errors (GLSL allows both). Write components one by one, or rebuild: `v = vec3f(p.x, p.y, v.z);`.
- No preprocessor at all: `#define` → `const`, variants → `override` + pipeline constants.
- Function order doesn't matter (no forward declarations needed); user overloading doesn't exist.
- `for`/`while` are the same; do-while becomes `loop { … continuing { break if !cond; } }`.
- `textureSize` → `textureDimensions` (returns `u32` vectors — cast before float math).
- `sampler2D` is two things: a `texture_2d<f32>` binding + a `sampler` binding.

## Environment quirks

- **Chrome (Tint) vs Firefox (naga) can disagree** on edge cases — if you distribute, test both; `getCompilationInfo()` prints per-implementation messages.
- **`f16` needs the `shader-f16` feature** and explicit request; silent precision assumptions break otherwise.
- **Storage texture formats are restricted** (no plain `rgba8unorm` sampling-and-writing in one pass; check the format list) and `read`/`read_write` access needs features on some impls.
- **Workgroup size ≤ 64** is the guaranteed-portable product (8×8, 4×4×4); larger works on most hardware but query limits.
- **First frame failures are async**: shader/pipeline errors surface via error scopes and `uncapturederror`, not exceptions — the [harness](../reference/webgpu-harness.md) wiring is non-optional.

## The 60-second port checklist

1. `mainImage` → `fs_main` with the Screen block (y-flip included).
2. `iTime/iResolution/iMouse/iFrame` → the `U` struct fields.
3. Run the type pass: every int→float cast explicit, `atan`→`atan2`, `mod`→`mod_floor`.
4. Ternaries → `select` (mind the order).
5. Hashes → integer versions.
6. Textures: separate sampler bindings, `flipY` at upload, `textureSampleLevel` in any doubt.
7. Uniform data → vec4-packed struct; recompute the byte size; fix the JS/Rust writer.
8. Validate with `getCompilationInfo()` before first draw.
