# Lighting Models

From diffuse-and-a-light to physically-plausible shading: Blinn-Phong for stylized work, a compact GGX for realism, multi-light loops with correctly laid-out uniform arrays.

## Use cases

- Shading any hit point — ray-marched, analytic, or rasterized
- Stylized looks (toon, soft) as reduced forms of the same model
- The `shade()` in every 3D template in this skill

## Core idea

Three terms compose: **diffuse** (`N·L`), **specular** (lobe around the reflection direction), **ambient** (sky/indoor guess). Physically-based shading = sharper formulas for the specular term + energy conservation + Fresnel — but the structure stays identical.

## Implementation

```wgsl
// Blinn-Phong — stylized workhorse
fn shadeBlinnPhong(n: vec3f, v: vec3f, l: vec3f, albedo: vec3f, shininess: f32) -> vec3f {
    let h = normalize(l + v);
    let dif = max(dot(n, l), 0.0);
    let spe = pow(max(dot(n, h), 0.0), shininess) * select(0.0, 1.0, dif > 0.0);  // no light → no spec
    return albedo * dif + vec3f(0.04 * spe);
}

// Compact GGX direct light — 90% of "PBR look" with none of the machinery.
// v = to camera, l = to light, both unit; rough in [0.04, 1]
fn shadeGgx(n: vec3f, v: vec3f, l: vec3f, albedo: vec3f, rough: f32, metallic: f32) -> vec3f {
    let h = normalize(v + l);
    const PI = 3.14159265;
    let a = rough * rough;
    let a2 = a * a;
    let NdotL = max(dot(n, l), 0.0);
    let NdotV = max(dot(n, v), 0.0);
    let NdotH = max(dot(n, h), 0.0);
    let VdotH = max(dot(v, h), 0.0);

    let d = NdotH * NdotH * (a2 - 1.0) + 1.0;                 // GGX distribution
    let D = a2 / (PI * d * d);
    let k = a * 0.5;                                          // Smith-Schlick approx
    let G = (NdotL / (NdotL * (1.0 - k) + k)) * (NdotV / (NdotV * (1.0 - k) + k));
    let F0 = mix(vec3f(0.04), albedo, metallic);              // dielectric 4% → metal albedo
    let F = F0 + (1.0 - F0) * pow(1.0 - VdotH, 5.0);          // Schlick Fresnel

    let spec = D * G * F / max(4.0 * NdotL * NdotV, 1e-4);
    let kd = (1.0 - F) * (1.0 - metallic);
    return (kd * albedo / PI + spec) * NdotL;
}

// Hemisphere ambient — sky above, bounce light below; replaces flat 0.2 constants
fn ambientHemisphere(n: vec3f, skyCol: vec3f, groundCol: vec3f) -> vec3f {
    return mix(groundCol, skyCol, 0.5 + 0.5 * n.y);
}
```

## Multi-light with a uniform array (alignment-safe)

Pack every field into `vec4`s — zero alignment surprises ([buffers-alignment](../reference/buffers-alignment.md)):

```wgsl
struct Light {
    pos_intensity: vec4f,     // xyz = position, w = intensity
    color_radius:  vec4f,     // rgb = color, a = radius (0 = directional-ish)
}
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var<uniform> lights : array<Light, 4>;     // stride = 32, clean
@group(0) @binding(2) var<uniform> config : vec4f;               // x = light count

fn shadeScene(p: vec3f, n: vec3f, v: vec3f, albedo: vec3f, rough: f32, metal: f32) -> vec3f {
    var sum = ambientHemisphere(n, vec3f(0.35, 0.45, 0.6), vec3f(0.25, 0.2, 0.16)) * albedo;
    let count = min(i32(config.x), 4);
    for (var i = 0; i < 4; i++) {
        if (i >= count) { break; }
        let L = lights[i];
        let toL = L.pos_intensity.xyz - p;            // p = world position of the shaded point
        let dist = length(toL);
        let l = toL / dist;
        let atten = L.pos_intensity.w / (1.0 + 0.3 * dist + 0.3 * dist * dist);   // ADJUST falloff
        sum += shadeGgx(n, v, l, albedo, rough, metal) * L.color_radius.rgb * atten;
    }
    return sum;
}
```

## Variants

```wgsl
// Toon: quantize diffuse into bands
let band = floor(dif * 3.0) / 3.0;                    // ADJUST: band count

// Soft fake subsurface (wrap lighting) — warm skin/wax without translucency machinery:
let wrap = clamp((dot(n, l) + 0.4) / 1.4, 0.0, 1.0);

// Rim light — reads as "ambient glow" for stylized scenes:
let rim = pow(1.0 - max(dot(n, v), 0.0), 3.0);

// Metallic workflow quick guide:
//   metal=0: F0=0.04, albedo is diffuse color;  metal=1: F0=albedo, no diffuse term
```

Directional sun (the common 3D scene case) skips attenuation:

```wgsl
let sunDir = normalize(vec3f(0.55, 0.7, 0.35));
let sun = shadeGgx(n, v, sunDir, albedo, rough, metal) * vec3f(1.0, 0.92, 0.78) * 2.2;
// multiply by the shadow term from shadow-techniques.md
```

## Performance

- GGX ≈ 30 ALU — fine even inside march loops for 1–2 lights. The multi-light loop multiplies; hoist what you can.
- `pow(…, 5.0)` in Fresnel is the classic hot spot: `F5(x) = x*x*x*x*x` via multiplies is faster on some GPUs; compilers often do this for you.
- Inside ray-marched scenes, shade *after* the march, not per step — the only exception is volumetrics ([volumetric-rendering](volumetric-rendering.md)).

## Combine with

- [shadow-techniques](shadow-techniques.md) — multiply the direct terms by visibility
- [ambient-occlusion](ambient-occlusion.md) — scale the ambient term
- [post-processing](post-processing.md) — HDR output + tonemap makes lighting punchy
- [texture-mapping-advanced](texture-mapping-advanced.md) — where albedo/rough/metal come from
