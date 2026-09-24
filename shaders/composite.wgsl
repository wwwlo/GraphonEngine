// Композитный пост-пасс (урок Flax: всё в один фуллскрин-блит):
// exposure → ACES-fit (Stephen Hill) → виньетка. Он же — источник debug views.

#import "common.wgsl"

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
@group(1) @binding(10) var shadow_vis: texture_2d<f32>; // накопленное поле теней
@group(1) @binding(11) var pt_display: texture_2d<f32>; // HDR-среднее path tracer'а
@group(1) @binding(12) var gi_applied_tex: texture_2d<f32>; // сцена + indirect (полное разрешение)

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
        let v = clamp(1.0 - linear_depth(d) / frame.misc.y, 0.0, 1.0);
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
    } else if (mode == 11) {
        // gi: SSRTGI-иррадианс (¼-res HDR). Тонмап для читаемости — прежний
        // ×4 клипал освещённые тексели в белый почти по всему кадру.
        color = tonemap_aces(textureSampleLevel(gi_tex, linear_sampler, in.uv, 0).rgb * exposure);
    } else if (mode == 12) {
        // shadow_vis: накопленное теневое поле (shadow TAA). 0 = тень, 1 = свет.
        color = vec3f(textureSampleLevel(shadow_vis, linear_sampler, in.uv, 0).r);
    } else if (mode == 13) {
        // Каскадные полосы: k=0 красный, 1 зелёный, 2 синий, 3 жёлтый;
        // умножены на затенённость — границы каскадов видны прямо в тени.
        let dims = textureDimensions(g_depth);
        let pix = vec2i(in.uv * vec2f(dims));
        let depth = textureLoad(g_depth, pix, 0);
        if (depth >= 1.0) {
            color = vec3f(0.02); // небо
        } else {
            let world = world_pos(in.uv, depth);
            let view_dist = -(frame.view * vec4f(world, 1.0)).z;
            let k = cascade_index(view_dist);
            var rgb = vec3f(1.0, 0.25, 0.25);
            if (k == 1u) { rgb = vec3f(0.25, 1.0, 0.25); }
            if (k == 2u) { rgb = vec3f(0.35, 0.55, 1.0); }
            if (k == 3u) { rgb = vec3f(1.0, 0.9, 0.3); }
            let vis = textureSampleLevel(shadow_vis, linear_sampler, in.uv, 0).r;
            color = rgb * (0.3 + 0.7 * vis);
        }
    } else if (mode == 14) {
        // path_trace: сойдшийся кадр path-трассировщика — тот же тонмаппинг,
        // что и final (без пульса масок), для сравнения с финалом и reference.png.
        let hdr = textureSampleLevel(pt_display, linear_sampler, in.uv, 0).rgb;
        color = tonemap_aces(hdr * exposure);
        let r = length((in.uv - 0.5) * vec2f(1.0, 0.85));
        color *= 1.0 - 0.22 * r * r;
    } else if (mode == 15 || mode == 16 || mode == 17) {
        // gi_hits / gi_rays / gi_scene: готовые viz-цвета из gi_trace
        // (пишутся прямо в ¼-буфер).
        color = textureSampleLevel(gi_tex, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 18 || mode == 19) {
        // gi_indirect / gi_raw: вклад GI из gi_apply (полное разрешение).
        color = textureSampleLevel(gi_applied_tex, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 20) {
        // indirect: изолированный вклад webray-непрямого освещения
        // (pathtrace.wgsl, mode ≠ PathTrace — накопитель копит только его).
        let hdr = textureSampleLevel(pt_display, linear_sampler, in.uv, 0).rgb;
        color = tonemap_aces(hdr * exposure);
    }
    return vec4f(color, 1.0);
}
