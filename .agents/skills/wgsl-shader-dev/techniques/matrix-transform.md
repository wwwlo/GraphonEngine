# Matrix Transforms & Cameras

Rotations, look-at cameras, projection, and the column-major mental model — the math every 3D technique stands on. WGSL keeps GLSL conventions (column-major storage, `m * v` with `v` as a column), so most GLSL matrix code ports verbatim *once you write the constructors correctly*.

## Use cases

- Orbit/first-person cameras for ray-marched scenes
- Orienting SDF primitives (rotated boxes, tilted discs)
- Transform pipelines in engine code (model → view → projection)

## Core idea

- `mat4x4f(c0, c1, c2, c3)` takes **columns** as arguments. Writing what visually looks like "the matrix" row-by-row into the constructor transposes it silently — the classic porting bug.
- `m[c]` is column `c`. `m * v` is the usual transform; `v * m` is the transposed multiply (rarely what you want).
- There is **no** matrix-from-matrix constructor: `mat3x3f(m4)` is invalid — extract columns explicitly.
- Clip space in WebGPU: x right, **y down**, **z ∈ [0, 1]**. Projection matrices differ from GL accordingly.

## Implementation

```wgsl
fn rotX(a: f32) -> mat4x4f {
    let s = sin(a); let c = cos(a);
    return mat4x4f(vec4f(1.0, 0.0, 0.0, 0.0), vec4f(0.0, c, s, 0.0),
                   vec4f(0.0, -s, c, 0.0), vec4f(0.0, 0.0, 0.0, 1.0));
}
fn rotY(a: f32) -> mat4x4f {
    let s = sin(a); let c = cos(a);
    return mat4x4f(vec4f(c, 0.0, -s, 0.0), vec4f(0.0, 1.0, 0.0, 0.0),
                   vec4f(s, 0.0,  c, 0.0), vec4f(0.0, 0.0, 0.0, 1.0));
}
fn rotZ(a: f32) -> mat4x4f {
    let s = sin(a); let c = cos(a);
    return mat4x4f(vec4f(c, s, 0.0, 0.0), vec4f(-s, c, 0.0, 0.0),
                   vec4f(0.0, 0.0, 1.0, 0.0), vec4f(0.0, 0.0, 0.0, 1.0));
}

// Rotation about an arbitrary axis (Rodrigues), axis must be normalized:
fn rotAxis(axis: vec3f, a: f32) -> mat3x3f {
    let s = sin(a); let c = cos(a); let t = 1.0 - c;
    let x = axis.x; let y = axis.y; let z = axis.z;
    return mat3x3f(
        vec3f(t*x*x + c,   t*x*y + s*z, t*x*z - s*y),
        vec3f(t*x*y - s*z, t*y*y + c,   t*y*z + s*x),
        vec3f(t*x*z + s*y, t*y*z - s*x, t*z*z + c));
}

// Right-handed look-at VIEW matrix (camera looks down -Z). Matches glam::Mat4::look_at_rh.
fn lookAtView(eye: vec3f, aim: vec3f, up: vec3f) -> mat4x4f {
    let w = normalize(eye - aim);
    let u = normalize(cross(up, w));
    let v = cross(w, u);
    return mat4x4f(
        vec4f(u.x, v.x, w.x, 0.0),
        vec4f(u.y, v.y, w.y, 0.0),
        vec4f(u.z, v.z, w.z, 0.0),
        vec4f(-dot(u, eye), -dot(v, eye), -dot(w, eye), 1.0));
}

// Perspective for WebGPU: right-handed view, depth range [0, 1] (NOT GL's [-1,1]!)
fn perspectiveWebgpu(fovY: f32, aspect: f32, near: f32, far: f32) -> mat4x4f {
    let f = 1.0 / tan(fovY * 0.5);
    return mat4x4f(
        vec4f(f / aspect, 0.0, 0.0, 0.0),
        vec4f(0.0, f, 0.0, 0.0),
        vec4f(0.0, 0.0, far / (near - far), -1.0),
        vec4f(0.0, 0.0, far * near / (near - far), 0.0));
}

fn mat3FromMat4(m: mat4x4f) -> mat3x3f {          // replaces GLSL mat3(m)
    return mat3x3f(m[0].xyz, m[1].xyz, m[2].xyz);
}
```

Cheaper for ray marching — the basis-vector form (no matrix allocation at all):

```wgsl
// orbit camera: rd from screen p (harness Screen block, y up)
let a = 1.5 + 0.2 * U.time_frame.x;
let ro = vec3f(3.0 * sin(a), 1.6, 3.0 * cos(a));
let ta = vec3f(0.0, 0.8, 0.0);
let ww = normalize(ta - ro);                       // forward
let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));   // right — degenerate if ww ∥ up!
let vv = cross(uu, ww);                            // up
let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);    // 1.7 = focal length ADJUST
```

## Variants

- **First-person camera** (yaw/pitch): build `ww` from angles — `ww = vec3f(cos(pitch)*sin(yaw), sin(pitch), cos(pitch)*cos(yaw))` — then the same cross-product basis. Clamps: pitch ∈ (−1.55, 1.55) to avoid the `up` singularity.
- **Roll**: rotate `uu`/`vv` around `ww` by `rotAxis(ww, roll)` after construction.
- **Fisheye**: `rd = normalize(p.x*uu + p.y*vv + focal*ww)` where `p` is scaled so `length(p)` reaches the edge at `radius`; see [camera-effects](camera-effects.md).
- **Framing a point**: `ta` at the subject, `ro = ta - dist * viewDirWorld` keeps composition while orbiting.
- **Instancing**: `worldPos = (model * vec4f(localPos, 1.0)).xyz`; normals with rigid transforms: `mat3FromMat4(model) * n` (normalize after — scale breaks lengths; non-uniform scale needs the inverse-transpose, computed on the CPU since WGSL has no `inverse()`).

## Transform pipeline order

```wgsl
let clip = proj * view * model * vec4f(pos, 1.0);      // applied right-to-left
```

Depth lands in [0,1] with `perspectiveWebgpu`; linearize with the formula in [wgpu-rust.md](../reference/wgpu-rust.md) — never `depth * 2 - 1` (that's the GL remap and it silently corrupts everything).

## Performance

- Basis-vector camera ≈ 20 ALU ops; matrices are fine too but never construct static matrices per-pixel — hoist to uniform buffers or `const`/`override` math when possible.
- `sin/cos` pairs for one angle: compute once, reuse (the builders above already do).

## Combine with

- [ray-marching](ray-marching.md) — where the camera feeds
- [normal-estimation](normal-estimation.md) — transform normals correctly
- [wgpu-rust.md](../reference/wgpu-rust.md) — glam equivalents and the from_cols trap
- [shadow-techniques](shadow-techniques.md) — light-view matrices
