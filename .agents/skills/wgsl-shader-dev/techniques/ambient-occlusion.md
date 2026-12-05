# Ambient Occlusion

The darkening in crevices and contact points that makes shaded geometry read as solid. From distance fields it's nearly free; from depth buffers it's the classic SSAO.

## Use cases

- Grounding objects (contact shadows under spheres, crevice darkening)
- Depth cues in flat-lit stylized scenes
- The ambient-term multiplier in every 3D template in this skill

## Core idea

Occlusion at `p` ≈ how much solid matter surrounds `p` in the hemisphere above the surface. The SDF answers that in 5 taps; a depth buffer answers it by sampling neighbor points and testing whether they'd see the sky.

## Implementation — SDF AO (5 taps, the standard)

```wgsl
fn calcAO(p: vec3f, n: vec3f) -> f32 {
    var occ = 0.0;
    var sca = 1.0;
    for (var i = 0; i < 5; i++) {                 // ADJUST: 5 taps is the sweet spot
        let h = 0.01 + 0.15 * f32(i) / 4.0;       // ADJUST: probe distances along the normal
        let d = map(p + h * n).x;
        occ += (h - d) * sca;                     // matter closer than the probe → occlusion
        sca *= 0.95;
    }
    return clamp(1.0 - 1.7 * occ, 0.0, 1.0);      // ADJUST: 1.7 = strength
}
```

Interpretation: march 5 points along the normal; each point whose *actual distance to geometry* is less than its height `h` is "under an overhang". Usage: `amb * calcAO(p, n)` and `dif * calcAO(p, n)` — multiplying diffuse too fakes GI cheaply (iq's trick).

## Full template

The SDF-AO against the minimal scene, with an AO-only debug output:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn map(p: vec3f) -> f32 {
    return min(length(p - vec3f(0.0, 0.7, 0.0)) - 0.7, p.y);
}
fn calcAO(p: vec3f, n: vec3f) -> f32 {
    var occ = 0.0; var sca = 1.0;
    for (var i = 0; i < 5; i++) {
        let h = 0.01 + 0.15 * f32(i) / 4.0;
        occ += (h - map(p + h * n)) * sca;
        sca *= 0.95;
    }
    return clamp(1.0 - 1.7 * occ, 0.0, 1.0);
}
fn calcNormal(p: vec3f) -> vec3f {
    const EPS = 0.0015;
    let k = vec2f(1.0, -1.0);
    return normalize(k.xyy * map(p + k.xyy * EPS) + k.yyx * map(p + k.yyx * EPS) +
                     k.yxy * map(p + k.yxy * EPS) + k.xxx * map(p + k.xxx * EPS));
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let ro = vec3f(0.0, 1.4, -3.0);
    let ww = normalize(vec3f(0.0, 0.4, 1.0));
    let uu = normalize(cross(ww, vec3f(0.0, 1.0, 0.0)));
    let vv = cross(uu, ww);
    let rd = normalize(p.x * uu + p.y * vv + 1.7 * ww);

    var t = 0.02;
    var hit = false;
    for (var i = 0; i < 96; i++) {
        let h = map(ro + rd * t);
        if (h < 0.0008 * t) { hit = true; break; }
        t += h;
        if (t > 20.0) { break; }
    }
    var col = vec3f(0.08, 0.09, 0.12);
    if (hit) {
        let pos = ro + rd * t;
        let n = calcNormal(pos);
        let ao = calcAO(pos, n);
        col = vec3f(ao);                        // debug: AO only — swap for: vec3f(0.8,0.4,0.35) * ao * lighting
    }
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## SSAO from a depth buffer (raster scenes)

Sample neighbors in screen space, reconstruct their world positions, test occlusion. Note the depth convention — WebGPU NDC z ∈ [0,1], linearize with the [wgpu-rust](../reference/wgpu-rust.md) formula:

```wgsl
@group(0) @binding(1) var depthTex : texture_depth_2d;
@group(0) @binding(2) var<uniform> cam : Camera;    // invProj, proj, camPos… CPU-provided

fn worldFromDepth(uv: vec2f) -> vec3f {
    let d = textureLoad(depthTex, vec2i(uv * cam.params.xy), 0);   // params.xy = resolution px
    let ndc = vec3f(uv * 2.0 - 1.0, d);                            // y-down uv × y-down NDC: consistent
    let h = cam.invProjView * vec4f(ndc, 1.0);
    return h.xyz / h.w;
}

fn ssao(uv: vec2f, n: vec3f) -> f32 {
    let p = worldFromDepth(uv);
    var occ = 0.0;
    const SAMPLES = 8;
    for (var i = 0; i < SAMPLES; i++) {
        let ang = f32(i) * 2.39996 + 0.7;                        // golden-angle spiral
        let rad = 0.12 * (f32(i) + 0.5) / f32(SAMPLES);          // ADJUST: radius in world units
        let offset = rad * vec2f(cos(ang), sin(ang));
        let sp = worldFromDepth(uv + offset * 0.02);             // ADJUST: 0.02 = screen radius
        let v = sp - p;
        let dist = length(v);
        let ndotv = max(dot(n, v / max(dist, 1e-4)), 0.0);
        occ += ndotv * (1.0 / (1.0 + dist * dist)) * select(0.0, 1.0, dist > 0.015);
    }
    return clamp(1.0 - 1.4 * occ / f32(SAMPLES), 0.0, 1.0);
}
```

The raw result is noisy by design — it needs the bilateral blur from [post-processing](post-processing.md) (edge-aware, so it doesn't blur across silhouettes).

## Variants

- **Horizon-based (heightfields)**: march a few azimuths along the surface, track the max elevation angle — better for terrain than tap-AO; see [terrain-rendering](terrain-rendering.md).
- **Half-res AO**: SSAO at half resolution + bilateral upsample — barely distinguishable, ~4× cheaper.
- **Fake AO by height**: for ground-plane scenes, `ao = clamp(worldPos.y / k, 0, 1)` under objects is one multiply — sometimes enough.

## Performance

- SDF AO: 5 `map` calls ≈ 5% of a 96-step march — always on.
- SSAO: dominated by `worldFromDepth` (matrix multiply + fetch) × samples; 8 samples at half-res is the standard budget.
- Temporal stabilization (reproject last frame's AO) lives in the TAA machinery of [multipass-buffer](multipass-buffer.md) — worth it once noise appears.

## Combine with

- [sdf-3d](sdf-3d.md) / [ray-marching](ray-marching.md) — hosts for field AO
- [lighting-model](lighting-model.md) — ambient multiplier, GI fake
- [normal-estimation](normal-estimation.md) — SSAO needs good normals
- [post-processing](post-processing.md) — the bilateral blur half of SSAO
