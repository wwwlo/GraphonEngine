# Normal Estimation

Surface normals from an SDF, a heightfield, or a depth buffer. Wrong normals are the #1 reason a ray-marched scene looks "off" — this file collects the recipes and the WebGPU-specific sign traps.

## Use cases

- SDF scenes: normals per hit point (this file's core)
- Heightfield terrain: normals from height gradients
- Rasterized scenes: normals reconstructed from depth in post passes (SSAO, SSR)

## Core idea

The gradient of a scalar field is its normal. Estimate the gradient with central differences (6 field evals) or the tetrahedron trick (4 evals, usually indistinguishable after lighting).

## Implementation — SDF normals

```wgsl
// Central differences — 6 taps. map() is the scene function (sdf-3d.md)
fn calcNormal6(p: vec3f) -> vec3f {
    const EPS = 0.0015;                        // ADJUST: ~0.5–2 px of world size
    let e = vec3f(EPS, 0.0, 0.0);
    return normalize(vec3f(map(p + e.xyy).x - map(p - e.xyy).x,
                           map(p + e.yxy).x - map(p - e.yxy).x,
                           map(p + e.yyx).x - map(p - e.yyx).x));
}

// Tetrahedron — 4 taps, the default choice:
fn calcNormal4(p: vec3f) -> vec3f {
    const EPS = 0.0015;
    let k = vec2f(1.0, -1.0);
    return normalize(k.xyy * map(p + k.xyy * EPS).x +
                     k.yyx * map(p + k.yyx * EPS).x +
                     k.yxy * map(p + k.yxy * EPS).x +
                     k.xxx * map(p + k.xxx * EPS).x);
}
```

⚠️ `e.xyy` on a `vec3f` is fine (repeat + extend allowed); but on a `vec2f` swizzles may also extend — still, declare `e`/`k` as `vec3f`/`vec2f` as written; it's the portable classic form.

**Epsilon choice matters more than method:**

- Too small → aliasing and Faceting on far surfaces; too big → rounded, puffy details.
- Distance-scaled eps: `let eps = max(0.0005, 0.001 * t);` where `t` is the hit distance — far surfaces get cheaper, smoother normals (free LOD).
- Displaced/warped SDFs ([sdf-tricks](sdf-tricks.md)): the field is a bound, but gradients of bounds still point the right way — same recipes work.

## Full template

Drop-in replacement for the `calcNormal` in the [sdf-3d](sdf-3d.md) template, with distance-scaled eps and a debug view:

```wgsl
fn map(p: vec3f) -> f32 {
    return min(length(p - vec3f(0.0, 0.8, 0.0)) - 0.8, p.y);   // blob on a plane
}

fn calcNormal(p: vec3f, t: f32) -> vec3f {
    let eps = max(0.0005, 0.001 * t);
    let k = vec2f(1.0, -1.0) * eps;
    return normalize(k.xyy * map(p + k.xyy) +
                     k.yyx * map(p + k.yyx) +
                     k.yxy * map(p + k.yxy) +
                     k.xxx * map(p + k.xxx));
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let ro = vec3f(0.0, 1.0, -3.0);
    let ww = normalize(vec3f(0.0, 0.6, 1.0));
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.6 * ww);

    var t = 0.0;
    for (var i = 0; i < 96; i++) {
        let h = map(ro + rd * t);
        if (h < 0.0008 * t || t > 20.0) { break; }
        t += h;
    }
    var col = vec3f(0.1, 0.12, 0.16);
    if (t < 20.0) {
        let n = calcNormal(ro + rd * t, t);
        col = 0.5 + 0.5 * n;                    // debug view: normals as colors
    }
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Heightfield normals

For `p.y - h(p.xz)` terrain, don't pay for generic differencing — differentiate the height function:

```wgsl
fn terrainNormal(p: vec3f, t: f32) -> vec3f {
    let e = max(0.02, 0.05 * t);               // ADJUST: larger than SDF eps — terrain is low-frequency
    let hL = terrainHeight(p.xz - vec2f(e, 0.0));
    let hR = terrainHeight(p.xz + vec2f(e, 0.0));
    let hD = terrainHeight(p.xz - vec2f(0.0, e));
    let hU = terrainHeight(p.xz + vec2f(0.0, e));
    return normalize(vec3f(hL - hR, 2.0 * e, hD - hU));
}
```

## Depth-buffer normals — the WebGPU sign trap

Raster scenes reconstruct normals in view space from depth. In GL you'd write `normalize(cross(dpdx(v), dpdy(v)))`. **In WebGPU screen y points down**, so `dpdy` is sign-flipped versus GL and the cross product's handedness flips with it:

```wgsl
let n = normalize(cross(dpdy(viewPos), dpdx(viewPos)));   // WebGPU order (y down)
// GL was: cross(dpdx, dpdy). If you port verbatim, normals point inward —
// everything lit from the wrong side, SSAO halos.
// Robust against either convention — orient toward the camera:
let toCam = -normalize(viewPos);
let n2 = select(n, -n, dot(n, toCam) < 0.0);
```

The `select` flip is the version worth writing in engine code: it survives copy-paste between APIs.

## Variants

- **Normal-smoothing for stylized looks**: average `calcNormal4` over a jittered 4-tap neighborhood — soft bevels nearly free.
- **Bump mapping**: perturb the estimated normal with the gradient of a texture or noise — see [texture-mapping-advanced](texture-mapping-advanced.md); estimate the base normal once, add `k * vec3f(dhx, 0, dhz)`.
- **Face normals for voxel/DDA scenes**: the step axis *is* the normal — see [voxel-rendering](voxel-rendering.md) (no differencing at all).

## Performance

- 4-tap vs 6-tap: 33% fewer `map` calls — meaningful when `map` is expensive (warps, repetition).
- Cache: shadow and AO rays reuse normals; compute once per pixel, pass down.
- `fwidth`-based screen-space eps ties quality to zoom for free when a `t` isn't handy.

## Combine with

- [sdf-3d](sdf-3d.md), [ray-marching](ray-marching.md) — hosts for these functions
- [lighting-model](lighting-model.md), [shadow-techniques](shadow-techniques.md) — what consumes normals
- [ambient-occlusion](ambient-occlusion.md) — also gradient-based, shares the eps story
- [terrain-rendering](terrain-rendering.md) — heightfield variant in context
