# Advanced Texture Mapping

Triplanar, parallax, environment reflections, animated UVs — the mapping layer between "a texture" and "a surface that looks like material".

## Use cases

- Texture on procedural/marching geometry with no UVs → triplanar
- Fake depth in floors/walls → parallax
- Reflective surfaces sampling a skybox → cube mapping
- Flowing water/lava → animated UVs

## Core idea

Mapping is just a function `uv = f(surface)`. Triplanar projects along the dominant axis (three samples, blended by normal weight). Parallax offsets the uv along the view direction proportional to a heightmap. Cube mapping samples a direction vector directly.

## Implementation

```wgsl
@group(0) @binding(1) var albedoTex : texture_2d<f32>;
@group(0) @binding(2) var smp : sampler;

// Triplanar — texture anything with a world position + normal (SDF scenes!)
fn triplanar(p: vec3f, n: vec3f, scale: f32) -> vec3f {
    let n2 = n * n;                                   // ADJUST: sharpen: n2 = pow(n, 4)
    let nx = textureSample(albedoTex, smp, p.zy * scale).rgb;
    let ny = textureSample(albedoTex, smp, p.xz * scale).rgb;
    let nz = textureSample(albedoTex, smp, p.xy * scale).rgb;
    return nx * n2.x + ny * n2.y + nz * n2.z;
}

// Cube environment reflection
@group(0) @binding(3) var envTex : texture_cube<f32>;
fn envReflection(rd: vec3f, n: vec3f, gloss: f32) -> vec3f {
    let r = reflect(rd, n);
    return textureSampleLevel(envTex, smp, r, (1.0 - gloss) * 6.0).rgb;   // mip by roughness
}

// Parallax (offset mapping) — cheap fake depth. h = heightmap channel
fn parallaxUv(uv: vec2f, viewDirTangent: vec3f, heightScale: f32) -> vec2f {
    let h = textureSample(albedoTex, smp, uv).a;      // height in alpha
    return uv - viewDirTangent.xy / max(viewDirTangent.z, 0.2) * h * heightScale;   // ADJUST: 0.02..0.08
}

// Steep parallax — march the heightmap; correct silhouettes at modest cost
fn steepParallax(uvIn: vec2f, v: vec3f, heightScale: f32) -> vec2f {
    var uv = uvIn;
    let layerCount = 8.0;                             // ADJUST: 4–16
    let step = vec2f(v.xy / max(v.z, 0.2) * heightScale) / layerCount;
    var layer = 1.0;
    var h = 1.0;
    for (var i = 0; i < 8; i++) {                     // keep in sync with layerCount
        h = textureSampleLevel(albedoTex, smp, uv, 0.0).a;
        if (h >= layer) { break; }
        layer -= 1.0 / layerCount;
        uv -= step;
    }
    return uv;
}

// Animated UVs — scroll, rotate, orbit:
fn scrolledUv(uv: vec2f, t: f32, speed: vec2f) -> vec2f { return fract(uv + speed * t); }
fn rotatedUv(uv: vec2f, angle: f32) -> vec2f {
    let s = sin(angle); let c = cos(angle);
    return mat2x2f(c, s, -s, c) * (uv - 0.5) + 0.5;
}
```

## Full template

Triplanar on a ray-marched scene — the practical "texture an SDF" recipe (scene march from [ray-marching](ray-marching.md)):

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var albedoTex : texture_2d<f32>;
@group(0) @binding(2) var smp : sampler;

fn map(p: vec3f) -> f32 {
    return min(length(p - vec3f(0.0, 0.8, 0.0)) - 0.8, p.y);
}
fn calcNormal(p: vec3f) -> vec3f {
    const EPS = 0.0015;
    let k = vec2f(1.0, -1.0);
    return normalize(k.xyy * map(p + k.xyy * EPS) + k.yyx * map(p + k.yyx * EPS) +
                     k.yxy * map(p + k.yxy * EPS) + k.xxx * map(p + k.xxx * EPS));
}
fn triplanar(p: vec3f, n: vec3f, scale: f32) -> vec3f {
    let n2 = n * n;
    let nx = textureSampleLevel(albedoTex, smp, p.zy * scale, 0.0).rgb;
    let ny = textureSampleLevel(albedoTex, smp, p.xz * scale, 0.0).rgb;
    let nz = textureSampleLevel(albedoTex, smp, p.xy * scale, 0.0).rgb;
    return nx * n2.x + ny * n2.y + nz * n2.z;
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let p      = (2.0 * f - res) / res.y;

    let ro = vec3f(0.0, 1.2, -3.2);
    let ww = normalize(vec3f(0.0, 0.3, 1.0));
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

    var col = vec3f(0.12, 0.15, 0.2);
    if (hit) {
        let pos = ro + rd * t;
        let n = calcNormal(pos);
        let alb = triplanar(pos, n, 1.2);            // ← the mapping: pos + n is all you need
        let sun = normalize(vec3f(0.5, 0.75, 0.4));
        let dif = clamp(dot(n, sun), 0.0, 1.0);
        col = alb * (0.25 + 0.85 * dif);
    }
    col = col / (1.0 + col);
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

Note: this template uses `textureSampleLevel(…, 0.0)` even though it's fragment-stage code — it runs after a loop and reads cleanly in any context. If you want mip-mapped triplanar, use `textureSample` per axis in uniform flow.

## Variants

- **Matcap**: sample a sphere-lit LUT with `vec2f(dot(n, right), dot(n, up)) * 0.5 + 0.5` — instant "studio lighting" for stylized 3D, one texture fetch.
- **Dominant-axis triplanar** (crisper, no blending): pick the single largest `|n|` axis with two `select`s — 1 fetch, visible axis seams.
- **Parallax occlusion with linear search + refine**: after the steep loop, interpolate between the last two layers — kills the layer stair-stepping for +4 lines.
- **Detail overlays**: `alb = base * (0.5 + detail)` with detail triplanared at 8× scale — breaks tiling repetition.

## Performance

- Triplanar = 3 fetches; fine, but skip the two axes with weight < 0.05 via branches when bandwidth-bound (divergence usually wins anyway).
- Steep parallax: 8 fetches + branch per pixel — restrict to surfaces flagged "parallax-y", or use plain offset parallax (1 fetch) at grazing-angle exclusion.
- Cube reflections: sample rough mips (`textureSampleLevel`) rather than sharpening in-shader.

## Combine with

- [ray-marching](ray-marching.md) / [sdf-3d](sdf-3d.md) — the pos+n source
- [texture-sampling](texture-sampling.md) — the fetch semantics underneath
- [lighting-model](lighting-model.md) — normals from heightmaps feed GGX
- [water-ocean](water-ocean.md) — scrolling normal maps = waves
