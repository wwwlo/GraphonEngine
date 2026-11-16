// SSR (фаза 3): screen-space отражения. Мапч отражённого луча по глубине
// + бинарный рефайн; цвет — из LightBuffer (сцена до тумана). Выход:
// reflect = scene + отражение (френель по f0/metal из GBuffer2).
// Roughness-гейт: отражают только гладкие поверхности (< 0.35).
// Фаза 5c (Tiny Glade §9): вторым таргетом пишется маска промахов —
// compute-компакция собирает их в список, и BVH-фолбэк трассирует только
// промахи (см. ssr_fallback.wgsl).

#import "common.wgsl"

@group(1) @binding(0) var scene: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var g_metal: texture_2d<f32>;
@group(1) @binding(4) var linear_sampler: sampler;
// g0 нужен для шероховатости в режимах RG16/RGB10A2 (там она в g0.a —
// общий декод g1_rough; в режиме 0 читается g1.b, g0 не используется).
@group(1) @binding(5) var g_albedo_ao: texture_2d<f32>;

struct SsOut {
    @location(0) color: vec4f,   // reflect = scene + отражение
    @location(1) miss: f32,      // маска промахов для BVH-фолбэка
};

@fragment
fn fs_ssr(in: VsOut) -> SsOut {
    var out: SsOut;
    out.color = vec4f(0.0);
    out.miss = 0.0;

    let color = textureSampleLevel(scene, linear_sampler, in.uv, 0).rgb;
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0 || frame.post.y < 0.5) {
        out.color = vec4f(color, 1.0);
        return out; // небо/выключен: passthrough
    }

    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let rough = g1_rough(textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0), g1);
    if (rough > 0.35) {
        out.color = vec4f(color, 1.0);
        return out; // шероховатое не отражает
    }

    let p_view = view_pos(in.uv, depth);
    let n_view = g1_normal(g1);
    let v_dir = normalize(-p_view);
    let r_dir = normalize(reflect(-v_dir, n_view));
    if (r_dir.z > -0.05) {
        // Отражённый луч от камеры — кандидат на BVH-фолбэк.
        out.color = vec4f(color, 1.0);
        out.miss = 1.0;
        return out;
    }

    // Мапч: квадратичный шаг; толщина полосы попадания растёт с дистанцией.
    var hit_uv = vec2f(-1.0);
    var march = p_view;
    for (var i = 1; i <= 32; i++) {
        let t = 0.04 * f32(i * i);
        let prev = march;
        march = p_view + r_dir * t;
        let uv = project_to_uv(march);
        if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
            break;
        }
        let sp = vec2i(uv * vec2f(dims));
        let sd = textureLoad(g_depth, sp, 0);
        if (sd >= 1.0) {
            continue;
        }
        let sz = view_pos(uv, sd).z;
        // Пересечение: луч перешёл через поверхность (знак разности сменился),
        // не улетев дальше полосы толщины.
        let band = 0.5 + 0.05 * t;
        if ((prev.z - sz) * (march.z - sz) < 0.0 && abs(march.z - sz) < band) {
            hit_uv = uv;
            break;
        }
    }

    // Бинарный рефайн: 5 итераций между последним шагом и промахом.
    if (hit_uv.x >= 0.0) {
        var lo = p_view;
        var hi = march;
        for (var i = 0; i < 5; i++) {
            let mid = (lo + hi) * 0.5;
            let uv = project_to_uv(mid);
            let sp = vec2i(uv * vec2f(dims));
            let sd = textureLoad(g_depth, sp, 0);
            var sz = -1e5;
            if (sd < 1.0) {
                sz = view_pos(uv, sd).z;
            }
            if (mid.z > sz) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hit_uv = project_to_uv((lo + hi) * 0.5);
    }

    var reflection = vec3f(0.0);
    out.miss = 1.0; // марч не нашёл попадание — фолбэк разберётся
    if (hit_uv.x >= 0.0) {
        out.miss = 0.0;
        let g2 = textureSampleLevel(g_metal, linear_sampler, in.uv, 0);
        let metal = g2.r;
        let f0 = mix(vec3f(0.04), vec3f(1.0), metal);
        // Френель Шлика по углу взгляда.
        let cos_theta = clamp(dot(n_view, v_dir), 0.0, 1.0);
        let fresnel = fresnel_schlick(cos_theta, f0);

        let reflected = textureSampleLevel(scene, linear_sampler, hit_uv, 0).rgb;
        reflection = reflected * fresnel * edge_fade(hit_uv, 6.0);
    }

    out.color = vec4f(color + reflection, 1.0);
    return out;
}
