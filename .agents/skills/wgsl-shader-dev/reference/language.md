# WGSL Language Quick Reference

The whole language you need for shader work, in one page. Normative source: the [WGSL spec](https://www.w3.org/TR/WGSL/). All technique files in this skill assume the conventions defined here and in [webgpu-harness.md](webgpu-harness.md).

## Types and literals

| GLSL-ish | WGSL | Notes |
|---|---|---|
| `float` | `f32` | also `f16` behind the `shader-f16` feature |
| `int` / `uint` | `i32` / `u32` | |
| `bool` | `bool` | never convertible to/from numbers |
| `vec2`…`vec4` | `vec2f`, `vec3f`, `vec4f` | aliases of `vecN<f32>`; same pattern: `vec2i`, `vec3u`, `vec4<bool>` |
| `mat3`, `mat4` | `mat3x3f`, `mat4x4f` | general form `matCxR<f32>`; **column-major** |

- Literals: `1.0` (abstract float), `1` (abstract int), `1u`, `1i`, `1.0e-3`, `0x7feb352du`.
- Abstract-typed literals convert automatically to whatever the context needs (`let x: f32 = 1;` is fine, `loop { var i = 0; ... }` makes `i` an `i32`).
- **Concrete types never convert implicitly.** `f32(someU32)`, `u32(someF32)` (truncates toward zero), `bitcast<f32>(u)` (reinterpret bits) are explicit.
- Constructors: `vec3f(1.0)` splat, `vec3f(x, y, z)`, `vec3f(v.xy, 0.0)`, `mat4x4f()` is the identity, `mat3x3f(c0, c1, c2)` takes **columns** as arguments.

## Declarations

```wgsl
let  a = f32(b) * 2.0;          // immutable, function scope or anywhere in a function
var  b = 0.0;                    // mutable, function scope
var  c: f32;                     // zero-initialized (all of WGSL is zero-init by default)
const  PI = 1.5707963;           // compile-time constant, usable in const contexts
override STEPS: i32 = 64;        // module-scope; pipeline-overridable via constants map
```

Module scope only allows `const`, `override`, `var<uniform>`, `var<storage>`, `var<private>`, `var<workgroup>`, `alias`, structs, functions. A plain `var` exists only inside functions. Declaration order does **not** matter — you can call a function defined later in the module (no GLSL-ES "declare before use").

```wgsl
alias Vec3Arr = array<vec3f, 8>;   // type alias
```

## Address spaces (where `var`s live)

| Space | Syntax | R/W scope |
|---|---|---|
| function (default) | `var x: T` | per-invocation scratch |
| private | `var<private> x: T` | per-invocation, module scope |
| uniform | `var<uniform> x: T` | read-only, host-written buffer, **strict layout** |
| storage | `var<storage, read_write> x: T` | compute read/write buffers; `read` for read-only |
| workgroup | `var<workgroup> x: T` | shared within one workgroup (compute only) |
| handle | `var t: texture_2d<f32>`, `var s: sampler` | bound resources (implicitly handle) |

Runtime-sized arrays (`array<T>`) are legal **only** as the last member of a storage-buffer struct. Get their length with `arrayLength(&buf.items)`.

## Functions

```wgsl
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}
```

- No overloading of user functions. No default arguments.
- Everything is pass-by-value. In/out parameters use pointers:

```wgsl
fn accumulate(sum: ptr<function, f32>, x: f32) { *sum += x; }
// call:  accumulate(&total, 3.0);
```

- Pointer rules: `ptr<function, T>` for locals, `ptr<storage, T>` / `ptr<workgroup, T>` for buffer vars; `&v` takes an address, `*p` dereferences. No pointer arithmetic.

## Control flow

```wgsl
if (h < 0.001) { return t; } else { t += h; }

for (var i = 0; i < 128; i++) {          // i++ is a statement, i is i32
    if (t > maxDist) { break; }
    if (hit) { continue; }
}

var i = 0;
loop {                                    // do-while equivalent
    body(i);
    i = i + 1;
    continuing { break if i >= n; }       // condition evaluated AFTER the body
}

while (t < maxDist) { t += step(); }
```

- `switch` exists with `case 0, 1: {}` and `default: {}`.
- No early `return` inside `continuing`.

## Vectors, swizzles, indexing

```wgsl
fn swizzleDemo(v: vec3f, d: i32) -> f32 {
    let a = v.xzy;                    // read swizzles: up to 4 letters, repeats allowed (v.xyy too)
    let b = v[0];                     // index access
    var w = v;
    w.x = a.z;                        // single-component write — fine
    // w.xy = a.xy;                  // ILLEGAL: WGSL has NO swizzle assignment (unlike GLSL!)
    //                                // assign the whole vector instead: w = vec3f(a.y, a.x, w.z);
    let c = w[d];                     // dynamic indexing is legal; may be slower on some backends
    return b + c;
}
```

⚠️ **No swizzle on the left of `=` or `+=`** — a swizzle is a value, not a reference. Write components one at a time, or rebuild the vector. (GLSL allows `v.xy = p;` — this is a real porting trap.)

`vec2f` supports `.x`, `.y` swizzles of any length ≤ 4 (`e.xyy` is legal). The chained swizzle `v.xyz.xy` is **not** legal — bind an intermediate.

## Matrices

Column-major, like GLSL. `m[c]` or `m.c` is column `c` (a vector). `m * v` treats `v` as a column vector (the usual transform); `v * m` is the transposed multiply. `transpose(m)`, `determinant(m)` (square float matrices) are builtins — **there is no `inverse()` builtin**; hand-code Gauss-Jordan or precompute on the CPU.

```wgsl
fn rotY(a: f32) -> mat4x4f {           // building from columns
    let s = sin(a); let c = cos(a);
    return mat4x4f(vec4f(c, 0.0, -s, 0.0), vec4f(0.0, 1.0, 0.0, 0.0),
                   vec4f(s, 0.0, c, 0.0), vec4f(0.0, 0.0, 0.0, 1.0));
}
```

## Entry points and I/O

```wgsl
struct VsOut {
    @builtin(position) pos: vec4f,     // clip-space in vertex stage
    @location(0)       uv:  vec2f,
}

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VsOut { ... }

@fragment
fn fs(in: VsOut,
      @builtin(front_facing) ff: bool) -> @location(0) vec4f { ... }

@compute @workgroup_size(8, 8)
fn cs(@builtin(global_invocation_id) gid: vec3u) { ... }
```

- `@builtin(position)` is `vec4<f32>` in **both** stages. In the fragment stage `.xy` = framebuffer pixel coordinates, origin **top-left**, centers at +0.5, `.z` = depth.
- Integer varyings between vertex and fragment **must** be `@interpolate(flat)` (uniform per-primitive).
- Other builtins: `vertex_index`, `instance_index`, `local_invocation_id`, `workgroup_id`, `num_workgroups`, `sample_index`, `sample_mask`, `front_facing`, `frag_depth` (output).
- Multiple entry points per module are fine; each gets its own pipeline.

## Textures and samplers

Separate handles, unlike GLSL's fused `sampler2D`:

```wgsl
@group(0) @binding(0) var  tex: texture_2d<f32>;
@group(0) @binding(1) var  smp: sampler;
@group(0) @binding(2) var  dtex: texture_depth_2d;
@group(0) @binding(3) var  dsmp: sampler_comparison;
@group(0) @binding(4) var  outTex: texture_storage_2d<rgba8unorm, write>;  // compute/store
```

```wgsl
textureSample(tex, smp, uv)                 // fragment stage only, implicit derivatives
textureSampleLevel(tex, smp, uv, 0.0)       // explicit mip level; usable anywhere
textureSampleGrad(tex, smp, uv, dpdx(uv), dpdy(uv))   // explicit derivatives (fixes tiling seams)
textureSampleCompare(dtex, dsmp, uv, depthRef)        // shadow maps (PCF)
textureLoad(tex, coords, level)             // texel fetch; coords i32 or u32; OOB returns zero
textureStore(outTex, coords, value)         // compute; coords i32 or u32
textureDimensions(tex) -> vec2<u32>
textureGather(tex, smp, uv)                 // 4 taps of one channel
```

**Uniformity rule:** `textureSample`, `dpdx`, `dpdy`, `fwidth` and `workgroupBarrier` are only legal in *uniform control flow*. Sampling inside `if (v.x > 0.5) { … }` is a **validation error**, not a warning — restructure to sample both branches, or use `textureSampleLevel(…, 0.0)`.

## Uniformity of workgroup barriers

`workgroupBarrier()` inside divergent control flow is a validation error. Every invocation of the workgroup must reach the same barriers the same number of times:

```wgsl
if (shouldProcess) {          // BAD: barrier inside conditional
    workgroupBarrier();
}
var process = shouldProcess;  // GOOD: predicate outside, barrier uniform
workgroupBarrier();
if (process) { ... }
```

## Numeric builtins you'll actually use

`abs, min, max, clamp, saturate(e)` (clamps to 0..1), `mix(a,b,t)`, `select(falseVal, trueVal, cond)`, `step(edge,x)`, `smoothstep(e0,e1,x)`, `floor, ceil, round, trunc, fract, sign, sqrt, inverseSqrt, pow, exp, exp2, log, log2, sin, cos, tan, asin, acos, atan(x), atan2(y,x), sinh…, radians, degrees, fma, modf` (returns `struct {fract, whole}`), `dot, cross, length, distance, normalize, reflect, refract, faceForward, transpose, determinant`, bit ops `countOneBits, reverseBits, firstLeadingBit, extractBits, insertBits`, packing `pack2x16float/unorm/snorm`, derivative intrinsics `dpdx, dpdy, fwidth, dpdxCoarse, dpdyCoarse, ddpdx…` (fragment only).

**There is no `mod()` for floats.** `%` is the trunc-remainder (`x - y*trunc(x/y)`), which differs from GLSL's floor-based `mod` for negative `x`. Portable replacement:

```wgsl
fn mod_floor(x: f32, y: f32) -> f32 { return x - y * floor(x / y); }
```

**`select` argument order is `select(falseValue, trueValue, condition)`** — the opposite of the C ternary reading order. `cond ? a : b` ports to `select(b, a, cond)`.

## Compile-time values: const / override

```wgsl
const HALF_TAU = 3.14159265;                 // pure compile-time
override QUALITY: i32 = 2;                    // per-pipeline constant:
// JS: { constants: { QUALITY: 3 } } in createComputePipeline / createRenderPipeline
```

`override` is ideal for step counts / octave counts: one shader module, several quality tiers, no recompiles.

## Debugging facts

- No `printf`. Surface intermediate values as colors, or read back storage buffers with `buffer.mapAsync` from JS.
- `module.getCompilationInfo()` (JS) returns naga/Tint messages with line/column — always surface these in your harness ([webgpu-harness.md](webgpu-harness.md) does).
- Everything is zero-initialized; there are no uninitialized reads, but also no warnings for accidentally relying on it.

## Limits worth knowing

- `maxComputeWorkgroupStorageSize` default-guaranteed: 16384 bytes of `var<workgroup>` per workgroup.
- Function-scope (`var`) footprint is bounded (~8192 bytes guaranteed); huge local arrays belong in workgroup/storage.
- `maxTextureDimension2D` ≥ 8192; `maxBufferSize` ≥ 128 MiB on modern impls.

## See also

- [glsl-to-wgsl.md](glsl-to-wgsl.md) — porting table GLSL → WGSL
- [buffers-alignment.md](buffers-alignment.md) — uniform/storage layout rules (the #1 source of porting bugs)
- [webgpu-harness.md](webgpu-harness.md) — the harness convention every technique file targets
