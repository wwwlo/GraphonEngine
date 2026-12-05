# GLSL → WGSL Translation Dictionary

For porting Shadertoy / GLSL / WebGL shaders. Combined with [webgpu-harness.md](webgpu-harness.md) this covers 95% of mechanical port work. Non-obvious *semantic* differences are marked ⚠️.

## ShaderToy → harness mapping

| ShaderToy | This skill's harness |
|---|---|
| `void mainImage(out vec4 C, in vec2 F)` | `@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f` |
| `gl_FragCoord.xy` | `pos.xy` (pixels, **y-down**); ShaderToy orientation: `vec2f(pos.x, U.resolution.y - pos.y)` |
| `iResolution` | `U.resolution.xy` |
| `iTime` | `U.time_frame.x` |
| `iTimeDelta` | subtract across frames, or add to uniforms |
| `iFrame` | `u32(U.time_frame.y)` |
| `iMouse.xy` | `U.mouse.xy` (pixels, y-down); y-up port: `vec2f(U.mouse.x, U.resolution.y - U.mouse.y)` |
| `iMouse.z > 0.0` (dragging) | `U.mouse.z > 0.0` (button bitmask) |
| `iChannel0..3` | declare your own `texture_2d<f32>` bindings; upload assets in JS |
| `#iChannel0"file.jpg"` | `device.createTexture` + `createTextureViewFromTexture` in the harness |

## Types

| GLSL | WGSL |
|---|---|
| `float` / `int` / `uint` / `bool` | `f32` / `i32` / `u32` / `bool` |
| `vec2`, `vec3`, `vec4` | `vec2f`, `vec3f`, `vec4f` |
| `ivec3`, `uvec2`, `bvec4` | `vec3i`, `vec2u`, `vec4<bool>` |
| `mat2`…`mat4` | `mat2x2f` … `mat4x4f` |
| `sampler2D` | `texture_2d<f32>` + `sampler` (two bindings) |
| `isampler2D` / `usampler2D` | `texture_2d<i32>` / `texture_2d<u32>` (sample with `textureLoad`) |
| `samplerCube` | `texture_cube<f32>` + `sampler` |
| `sampler2DShadow` | `texture_depth_2d` + `sampler_comparison` |

## Syntax

| GLSL | WGSL |
|---|---|
| `const float K = 1.0;` | `const K = 1.0;` (no per-variable type keyword) |
| `#define K 1.0` | `const K = 1.0;` — no preprocessor at all; for "functions-as-macros" use `fn` |
| `#ifdef` variants | separate modules or `override` + pipeline constants |
| `float a[4] = …;` | `var a = array<f32,4>(…);` |
| `for (int i = 0; …; i++)` | `for (var i = 0; i < n; i++)` — identical |
| `in float x` (function param) | plain `x: f32` (always by value) |
| `inout` / `out` params | `x: ptr<function, f32>`, call with `&v`, deref `*x` |
| `cond ? a : b` | ⚠️ `select(b, a, cond)` — **argument order is false, true, condition** |
| `f(x, y)` function-before-use requirement | not needed; WGSL modules are order-free |
| function overloading | not available — rename or differentiate by parameters |
| `struct S { float a; };` | `struct S { a: f32 }` — no semicolon after brace, comma between members |
| `const int N = 4; float x[N];` | same; but note `const`-array indexing with a runtime index is legal (may materialize the array into registers/local storage) |

## Builtins and operators

| GLSL | WGSL |
|---|---|
| `mod(x, y)` | ⚠️ result differs from `%` for negative `x`. Portable: `x - y * floor(x / y)` |
| `x % y` (floats) | legal in WGSL but it's the trunc-remainder, not GLSL `mod` |
| `inversesqrt(x)` | `inverseSqrt(x)` |
| `atan(y, x)` | `atan2(y, x)` |
| `fract(x)` | `fract(x)` — same |
| `mix(a, b, t)` | `mix(a, b, t)` — same; `t` may be scalar with vector `a,b` |
| `clamp`, `step`, `smoothstep`, `min`, `max`, `abs` | identical |
| `sign(x)` | identical |
| `texture(tex, uv)` | `textureSample(tex, smp, uv)` — sampler passed explicitly |
| `textureLod(tex, uv, lod)` | `textureSampleLevel(tex, smp, uv, lod)` |
| `textureGrad(tex, uv, dp, dy)` | `textureSampleGrad(tex, smp, uv, dp, dy)` |
| `texelFetch(tex, ij, lod)` | `textureLoad(tex, ij, lod)` (coords i32 or u32; OOB returns zero, no crash) |
| `textureOffset` | not available — offset the UV yourself |
| `textureSize(tex, lod)` | `vec2f(textureDimensions(tex, lod))` (dimensions are `u32`) |
| `dFdx` / `dFdy` / `fwidth` | `dpdx` / `dpdy` / `fwidth` — ⚠️ **`dpdy` sign is flipped** vs GL (screen y-down); affects `cross(dpdx(p), dpdy(p))` normals → use `cross(dpdy(p), dpdx(p))` or negate |
| `gl_FrontFacing` | `@builtin(front_facing)` parameter |
| `discard;` | `discard;` — same (fragment only) |
| `gl_FragDepth` | return struct member `@builtin(frag_depth)` |
| `inverse(m)` | **not available** — precompute on CPU, or hand-code the small matrix you need |
| `transpose(m)`, `determinant(m)` | identical (determinant on square float matrices) |
| `glsl `s `modf`, `ldexp`, `fma` | `modf` (returns `struct{fract, whole}`), `ldexp`, `fma` |
| `floatBitsToUint` / `uintBitsToFloat` | `bitcast<u32>(f)` / `bitcast<f32>(u)` |
| `int(x)`, `float(x)` | `i32(x)`, `f32(x)` — truncation toward zero, no rounding; add `+ 0.5` / `floor` first if you need rounding |

## Swizzles and vector rules

| GLSL | WGSL |
|---|---|
| `v.xyzw`, repeats `v.xxyy` | same, only `xyzw` / `rgba` letters (no `stpq`) |
| `v.xyz.xy` (chained swizzle) | invalid — use an intermediate `let` |
| `v.xy = p;` (swizzle write) | ⚠️ **not allowed** — write components one by one (`v.x = p.x; v.y = p.y;`) or rebuild the vector |
| `v.x = 1.0;` (single component) | fine |
| `vec4(v.xyz, w)` | `vec4f(v.xyz, w)` |
| `v.swizzle` on rvalues | same |
| implicit `int → float` | ⚠️ never: `f32(i)` explicitly. Unsuffixed *literals* (`1`, `2.0`) convert freely |

## Stage I/O

| GLSL | WGSL |
|---|---|
| `in vec2 uv;` (fragment) | `@location(0) uv: vec2f` in the input struct (must match vertex output locations) |
| `in int id;` (flat) | `@location(1) @interpolate(flat) id: i32` — **flat required for any integer varying** |
| `attribute` / `in` (vertex) | `@location(n)` inputs of `@vertex` fn |
| `gl_Position` | `@builtin(position)` member of the vertex output struct |
| `gl_FragColor` | return value `-> @location(0) vec4f` |
| `layout(location = 1) out vec4 B;` (MRT) | second returned member `@location(1)` |
| `#version 300 es` | nothing — no directives at all |

## Common porting traps (quick list)

1. **`mod()` and `%`** — negative coordinates (mirrored UVs, reflections) diverge.
2. **`select` argument order.**
3. **y direction** — WGSL framebuffer/texture origin is top-left; flip once for ShaderToy port: `let f = vec2f(pos.x, U.resolution.y - pos.y);`. Textures meant to appear upright also need `flipY` at upload.
4. **No implicit conversions** — every `int`→`float` needs `f32(...)`.
5. **`textureSample` in non-uniform control flow** is a validation error; use `textureSampleLevel(…, 0.0)`.
6. **Uniform buffer layout** — `vec3` has alignment 16 and array strides round to 16 in uniform space. See [buffers-alignment.md](buffers-alignment.md).
7. **sin-based hashes** (`fract(sin(dot(p, vec2(12.9898,78.233)))*43758.5453)`) behave differently across GPUs (large-argument `sin` precision) and break at big coordinates. Replace with integer hashes — see [procedural-noise.md](../techniques/procedural-noise.md).
8. **Loop unrolling assumptions** — constant loop bounds still allowed, but don't `break` out of `textureSample`-containing branches (see trap 5).
9. **`atan(y,x)` → `atan2`** — easy to miss because `atan` also exists (single-arg).
10. **`inverse()`** — doesn't exist; matrices usually arrive from the CPU anyway.
