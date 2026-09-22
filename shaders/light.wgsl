// Deferred-освещение: фуллскрин-пасс, аддитивно копит свет в LightBuffer
// (где уже лежит emissive из GBuffer-пасса — приём Flax).
// Фаза 1: направленный + цикл до 8 точечных; кластеризация — фаза 3.

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,      // time, debug_view, exposure, num_point_lights
    misc: vec4f,        // near, far, aspect, 0
    sun_dir: vec4f,     // xyz = to-light, w = intensity
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,  // split_far ×4
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,
    fog: vec4f,         // density, height_falloff, tan_half_fov, 0
    post: vec4f,        // cas_strength, ssr, 0, 0         // blend_alpha, reset, 0, 0
}

struct PointLight {
    pos_radius: vec4f,  // xyz позиция, w радиус
    color: vec4f,       // rgb = цвет×интенсивность
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;
@group(0) @binding(2) var<storage, read> light_clusters: array<u32>;

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var g_metal: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var shadow_atlas: texture_depth_2d;
@group(1) @binding(5) var linear_sampler: sampler;
@group(1) @binding(6) var shadow_sampler: sampler_comparison;
@group(1) @binding(7) var ssao_tex: texture_2d<f32>;

fn oct_decode(enc: vec2f) -> vec3f {
    var p = enc * 2.0 - 1.0;
    var z = 1.0 - abs(p.x) - abs(p.y);
    if (z < 0.0) {
        p = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return normalize(vec3f(p, z));
}

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> VsOut {
    var p = array<vec2f, 3>(vec2f(-1.0, -3.0), vec2f(3.0, 1.0), vec2f(-1.0, 1.0));
    let xy = p[vi];
    var out: VsOut;
    out.pos = vec4f(xy, 0.0, 1.0);
    out.uv = vec2f(xy.x * 0.5 + 0.5, 0.5 - xy.y * 0.5);
    return out;
}

// 4-tap PCF по каскадному атласу 2×2 (Unigine: до 4 каскадов).
// debug_out: xy = uv внутри каскада, z = pos.z, w = индекс каскада.
fn sample_shadow(world: vec3f, n: vec3f, view_dist: f32, debug_out: ptr<function, vec4f>) -> f32 {
    // Выбор каскада (if-chain — предсказуемо для всех бэкендов).
    var idx = 3;
    if (view_dist <= frame.csm_splits.x) { idx = 0; }
    else if (view_dist <= frame.csm_splits.y) { idx = 1; }
    else if (view_dist <= frame.csm_splits.z) { idx = 2; }

    var vp = frame.csm[0];
    if (idx == 1) { vp = frame.csm[1]; }
    if (idx == 2) { vp = frame.csm[2]; }
    if (idx == 3) { vp = frame.csm[3]; }

    var tile = vec2f(0.0);
    if (idx == 1) { tile = vec2f(0.5, 0.0); }
    if (idx == 2) { tile = vec2f(0.0, 0.5); }
    if (idx == 3) { tile = vec2f(0.5, 0.5); }

    let radii = frame.csm_radii;
    let texel_world = 2.0 * radii[idx] / 1024.0;
    // Normal-offset против self-shadow acne (крупные каскады — крупнее сдвиг).
    let shifted = world + n * texel_world * 1.2;

    let pos = vp * vec4f(shifted, 1.0);
    // v-флип: NDC y=+1 ↔ верх тайла (viewport v-down), как в фуллскрин-пассах.
    let uv = pos.xy * 0.5 + 0.5;
    // Vulkan/WGSL семантика textureSampleCompare: `ref OP texel`.
    // Less → 1.0 когда ref < texel, т.е. пиксель ВИДЕН (не перекрыт).
    // Биас углубляет ref против self-shadow acne.
    let z_ref = pos.z + 0.0015;

    *debug_out = vec4f(uv, pos.z, f32(idx));

    let texel = 1.0 / 2048.0;
    let uv_tile = uv * 0.5 + tile;
    var visibility = 0.0;
    visibility += textureSampleCompare(shadow_atlas, shadow_sampler, uv_tile, z_ref);
    visibility += textureSampleCompare(shadow_atlas, shadow_sampler, uv_tile + vec2f(texel, 0.0), z_ref);
    visibility += textureSampleCompare(shadow_atlas, shadow_sampler, uv_tile + vec2f(0.0, texel), z_ref);
    visibility += textureSampleCompare(shadow_atlas, shadow_sampler, uv_tile + vec2f(texel, texel), z_ref);
    return visibility * 0.25;
}

// GGX: D — Trowbridge-Reitz, V — Smith separable, F — Schlick.
fn g1_smith(n_dot_x: f32, a2: f32) -> f32 {
    return 2.0 * n_dot_x / (n_dot_x + sqrt(a2 + (1.0 - a2) * n_dot_x * n_dot_x));
}

fn shade(n: vec3f, l: vec3f, v: vec3f, f0: vec3f, rough: f32, albedo: vec3f, metal: f32) -> vec3f {
    let h = normalize(l + v);
    let n_dot_l = max(dot(n, l), 0.0);
    if (n_dot_l <= 0.0) { return vec3f(0.0); }
    let n_dot_v = max(dot(n, v), 1e-4);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);

    let a = rough * rough;
    let a2 = a * a;
    let d = a2 / (3.14159265 * pow(n_dot_h * n_dot_h * (a2 - 1.0) + 1.0, 2.0));
    let vis = (g1_smith(n_dot_l, a2) * g1_smith(n_dot_v, a2)) / (4.0 * n_dot_l * n_dot_v);
    let f = f0 + (vec3f(1.0) - f0) * pow(1.0 - v_dot_h, 5.0);

    let specular = d * vis * f;
    let kd = (vec3f(1.0) - f) * (1.0 - metal);
    let diffuse = kd * albedo / 3.14159265;
    return (diffuse + specular) * n_dot_l;
}

@fragment
fn fs_deferred_light(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return vec4f(0.0); // небо заполнит стадия sky
    }

    // Реконструкция NDC: uv флипнут (текстурная ориентация), переводим обратно.
    let ndc_uv = vec2f(in.uv.x, 1.0 - in.uv.y);
    let ndc = vec3f(ndc_uv * 2.0 - 1.0, depth * 2.0 - 1.0);
    let p4 = frame.inv_view_proj * vec4f(ndc, 1.0);
    let world = p4.xyz / p4.w;

    let g0 = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0);
    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let g2 = textureSampleLevel(g_metal, linear_sampler, in.uv, 0);

    let albedo = g0.rgb;
    // AO приходит из SSAO-пасса (фаза 2а); g0.a зарезервирован под запечённый AO.
    let ao = textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r;
    let n_view = oct_decode(g1.xy);
    let n = normalize((frame.inv_view * vec4f(n_view, 0.0)).xyz);
    let rough = clamp(g1.z, 0.045, 1.0);
    let metal = g2.r;
    let f0 = mix(vec3f(0.04), albedo, metal);

    let v = normalize(frame.camera_pos.xyz - world);
    let view_dist = -(frame.view * vec4f(world, 1.0)).z;

    var result = vec3f(0.0);

    // Солнце + CSM-тени.
    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        var shadow_debug_pos = vec4f(0.0);
        let shadow = sample_shadow(world, n, view_dist, &shadow_debug_pos);
        // Диагностика (misc.w): 1 — видимость, 2 — каскадный z, 3 — uv/каскад.
        let dbg = frame.misc.w;
        if (dbg > 0.5 && dbg < 1.5) {
            return vec4f(vec3f(shadow), 1.0);
        }
        if (dbg >= 1.5 && dbg < 2.5) {
            return vec4f(vec3f(clamp(shadow_debug_pos.z, 0.0, 1.0)), 1.0);
        }
        if (dbg >= 2.5) {
            return vec4f(shadow_debug_pos.xy, shadow_debug_pos.w * 0.25, 1.0);
        }
        let radiance = frame.sun_color.rgb * frame.sun_dir.w;
        result += shade(n, l, v, f0, rough, albedo, metal) * radiance * shadow;
    }

    // Точечные света через кластеры (фаза 3, приём Bevy): пиксель шейдит
    // только огни своего кластера 16×16×16 (битовая маска до 32).
    let dist_frag = frame.misc.x * frame.misc.y
        / max(frame.misc.y - depth * (frame.misc.y - frame.misc.x), 1e-5);
    let nd = clamp((dist_frag - frame.misc.x) / (frame.misc.y - frame.misc.x), 0.0, 0.9999);
    let slice = i32(nd * 16.0);
    let cx = min(i32(in.uv.x * 16.0), 15);
    let cy = min(i32(in.uv.y * 16.0), 15);
    let bits = light_clusters[(slice * 16 + cy) * 16 + cx];

    for (var j = 0u; j < 32u; j++) {
        if ((bits & (1u << j)) == 0u) {
            continue;
        }
        let pl = point_lights[j];
        let to_light = pl.pos_radius.xyz - world;
        let dist = length(to_light);
        let r = pl.pos_radius.w;
        if (dist < r) {
            let l = to_light / dist;
            let x = 1.0 - pow(dist / r, 2.0);
            let attenuation = x * x;
            result += shade(n, l, v, f0, rough, albedo, metal) * pl.color.rgb * attenuation;
        }
    }

    // Полусферный ambient.
    let hemi = mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, n.y * 0.5 + 0.5);
    result += hemi * albedo * ao;

    return vec4f(result, 1.0);
}
