// Композитный пост-пасс (урок Flax: всё в один фуллскрин-блит):
// exposure → ACES-fit (Stephen Hill) → виньетка. Он же — источник debug views.

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,      // time, debug_view, exposure, num_point_lights
    misc: vec4f,        // near, far, aspect, 0
    sun_dir: vec4f,
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,
    fog: vec4f,         // density, height_falloff, tan_half_fov, 0
    post: vec4f,        // cas_strength, ssr, 0, 0
}

@group(0) @binding(0) var<uniform> frame: Frame;

@group(1) @binding(0) var light_buffer: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(3) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(4) var g_metal: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;
@group(1) @binding(6) var ssao_tex: texture_2d<f32>;
@group(1) @binding(7) var velocity_tex: texture_2d<f32>;
@group(1) @binding(8) var mask_tex: texture_2d<u32>;
@group(1) @binding(9) var gi_tex: texture_2d<f32>;  // косинус-иррадианс ¼-res

// ACES fitted (Stephen Hill, fit for RRT+ODT). Матрицы записаны столбцами
// транспонированной (исходной строчной) формы для column-major WGSL.
const ACES_IN = mat3x3f(
    vec3f(0.59719, 0.35458, 0.04823),
    vec3f(0.07600, 0.90834, 0.01566),
    vec3f(0.02840, 0.13383, 0.83777),
);
const ACES_OUT = mat3x3f(
    vec3f(1.60475, -0.53108, -0.07367),
    vec3f(-0.10208, 1.10813, -0.00605),
    vec3f(-0.00327, -0.07276, 1.07602),
);

fn rrt_odt_fit(v: vec3f) -> vec3f {
    let a = v * (v + 0.0245786) - 0.000090537;
    let b = v * (0.983729 * v + 0.4329510) + 0.238081;
    return a / b;
}

fn tonemap_aces(color: vec3f) -> vec3f {
    var c = ACES_IN * color;
    c = rrt_odt_fit(c);
    return clamp(ACES_OUT * c, vec3f(0.0), vec3f(1.0));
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
fn fs_composite(in: VsOut) -> @location(0) vec4f {
    let mode = i32(frame.params.y + 0.5);
    let exposure = frame.params.z;
    let hdr = textureSampleLevel(light_buffer, linear_sampler, in.uv, 0).rgb;

    var color = vec3f(0.0);
    if (mode == 0) {
        // final: exposure → ACES → виньетка → пульс аномалий по Material Mask.
        color = tonemap_aces(hdr * exposure);
        let r = length((in.uv - 0.5) * vec2f(1.0, 0.85));
        color *= 1.0 - 0.22 * r * r;

        let mask = textureLoad(mask_tex, vec2i(in.uv * vec2f(textureDimensions(mask_tex))), 0).r;
        if ((mask & 1u) != 0u) {
            // Аномальный пульс: медленное дыхание яркости на помеченных пикселях.
            let pulse = 1.0 + 0.06 * sin(frame.params.x * 3.0 + in.uv.x * 12.0 + in.uv.y * 8.0);
            color *= pulse;
        }
    } else if (mode == 1) {
        color = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0).rgb; // unlit
    } else if (mode == 2) {
        // линейная глубина (DX-стиль z∈[0,1]).
        let dims = textureDimensions(g_depth);
        let pix = vec2i(in.uv * vec2f(dims));
        let d = textureLoad(g_depth, pix, 0);
        let near = frame.misc.x;
        let far = frame.misc.y;
        let lin = near * far / max(far - d * (far - near), 1e-5);
        let v = clamp(1.0 - lin / far, 0.0, 1.0);
        color = vec3f(v);
    } else if (mode == 3) {
        color = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0).rgb; // normals
    } else if (mode == 4) {
        color = tonemap_aces(hdr * exposure); // light buffer (LDR-превью)
    } else if (mode == 5) {
        color = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 6) {
        color = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 7) {
        color = textureSampleLevel(g_metal, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 8) {
        color = vec3f(textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r);
    } else if (mode == 9) {
        // velocity — |NDC-дельта| ×8 (движущийся куб светится).
        let vel = textureSampleLevel(velocity_tex, linear_sampler, in.uv, 0).xy;
        color = vec3f(clamp(abs(vel) * 8.0, vec2f(0.0), vec2f(1.0)), 0.0);
    } else if (mode == 10) {
        // Material Mask (биты юзерских пост-эффектов).
        let m = textureLoad(mask_tex, vec2i(in.uv * vec2f(textureDimensions(mask_tex))), 0).r;
        color = vec3f(f32(m & 1u));
    } else {
        // mode 11: SSRTGI-иррадианс (¼-res, усилен для читаемости).
        color = textureSampleLevel(gi_tex, linear_sampler, in.uv, 0).rgb * 4.0;
    }
    return vec4f(color, 1.0);
}
