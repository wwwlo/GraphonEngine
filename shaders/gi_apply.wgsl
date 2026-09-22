// Применение GI (фаза 3): reflect + косинус-иррадианс (¼ res) → gi_applied.
// Классический косинус-боссинг: indirect = irradiance × albedo × k.
// Фаза 5c (Tiny Glade §9): фильтр апсемпла усилен
//  • BRDF-lobe-проекция: радиус ядра ∝ roughness — гладкие поверхности
//    держат непрямой свет узким, шероховатые размывают шире;
//  • SSAO-гид: разрыв окклюзии останавливает фильтр (не мажем через
//    складки), а само AO примешивается к непрямому свету — плотный
//    стабильный окклюдер дополняет слепой к мелочи 1-луч.

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,
    misc: vec4f,
    sun_dir: vec4f,
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,
    fog: vec4f,         // x = плотность
    post: vec4f,        // x = cas_strength, y = ssr, z = gi
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var scene: texture_2d<f32>;   // reflect
@group(1) @binding(1) var gi: texture_2d<f32>;      // ¼ res иррадианс
@group(1) @binding(2) var g_albedo: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var linear_sampler: sampler;
@group(1) @binding(5) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(6) var ssao_tex: texture_2d<f32>;

fn oct_decode(enc: vec2f) -> vec3f {
    var p = enc * 2.0 - 1.0;
    var z = 1.0 - abs(p.x) - abs(p.y);
    if (z < 0.0) {
        p = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return normalize(vec3f(p, z));
}

// Линейная глубина по depth-буферу (для билатерального веса).
fn view_z_of(d: f32) -> f32 {
    return frame.misc.x * frame.misc.y
        / max(frame.misc.y - d * (frame.misc.y - frame.misc.x), 1e-5);
}

// Фильтр апсемпла ¼-буфера (фаза 5c): ядро 3×3 в ¼-текселях, радиус
// масштабируется BRDF-лобой (roughness), веса — глубина, нормаль (лоба),
// SSAO (гид-стоппер).
fn gi_filter(uv: vec2f, depth: f32, n_c: vec3f, ao_c: f32, rough: f32) -> vec3f {
    let gi_dims = vec2f(textureDimensions(gi));
    let texel = 1.0 / gi_dims;
    let d_dims = vec2f(textureDimensions(g_depth));
    let z_c = view_z_of(depth);
    let lobe = mix(0.6, 2.4, rough);

    var sum = vec3f(0.0);
    var total = 0.0;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let tap_uv = clamp(uv + vec2f(f32(i), f32(j)) * texel * lobe, vec2f(0.0), vec2f(1.0));
            let tap = textureSampleLevel(gi, linear_sampler, tap_uv, 0).rgb;

            let d_tap = textureLoad(g_depth, vec2i(tap_uv * d_dims), 0);
            let w_depth = 1.0 - clamp(abs(view_z_of(d_tap) - z_c) / (0.15 * max(z_c, 0.5)), 0.0, 1.0);

            let g1_t = textureSampleLevel(g_normal_rough, linear_sampler, tap_uv, 0);
            let n_t = oct_decode(g1_t.xy);
            let w_lobe = pow(max(dot(n_c, n_t), 0.0), 2.0);

            let ao_t = textureSampleLevel(ssao_tex, linear_sampler, tap_uv, 0).r;
            let w_ao = exp(-abs(ao_t - ao_c) * 6.0);

            let w = w_depth * w_lobe * w_ao;
            sum += tap * w;
            total += w;
        }
    }
    if (total < 0.01) {
        return textureSampleLevel(gi, linear_sampler, uv, 0).rgb;
    }
    return sum / total;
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

@fragment
fn fs_gi_apply(in: VsOut) -> @location(0) vec4f {
    let color = textureSampleLevel(scene, linear_sampler, in.uv, 0).rgb;
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return vec4f(color, 1.0); // небо не боссится
    }

    let albedo = textureSampleLevel(g_albedo, linear_sampler, in.uv, 0).rgb;
    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let n_c = oct_decode(g1.xy);
    let rough = clamp(g1.z, 0.045, 1.0);
    let ao = textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r;

    // Depth-aware апсемпл с лоба-радиусом и AO-гидом (фаза 5c).
    let irradiance = gi_filter(in.uv, depth, n_c, ao, rough);

    // Косинус-боссинг: k объединяет 1/π и интенсивность одного луча.
    // post.z — общий выключатель GI (GRAPHON_GI=0). AO-гид: непрямой свет
    // в окклюдированных складках темнее (1-луч их не видит).
    let indirect = irradiance * albedo * 0.35 * frame.post.z * mix(1.0, ao, 0.4);

    return vec4f(color + indirect, 1.0);
}
