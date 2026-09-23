// SSR (фаза 3): screen-space отражения. Мапч отражённого луча по глубине
// + бинарный рефайн; цвет — из LightBuffer (сцена до тумана). Выход:
// reflect = scene + отражение (френель по f0/metal из GBuffer2).
// Roughness-гейт: отражают только гладкие поверхности (< 0.35).
// Фаза 5c (Tiny Glade §9): вторым таргетом пишется маска промахов —
// compute-компакция собирает их в список, и BVH-фолбэк трассирует только
// промахи (см. ssr_fallback.wgsl).

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,
    misc: vec4f,        // near, far, aspect, shadow_debug
    sun_dir: vec4f,
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,
    fog: vec4f,
    post: vec4f,        // x = cas_strength, y = ssr
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var scene: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var g_metal: texture_2d<f32>;
@group(1) @binding(4) var linear_sampler: sampler;

fn oct_decode(enc: vec2f) -> vec3f {
    var p = enc * 2.0 - 1.0;
    var z = 1.0 - abs(p.x) - abs(p.y);
    if (z < 0.0) {
        p = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return normalize(vec3f(p, z));
}

// NDC z в WebGPU уже [0,1] — без GL-ремапа depth*2-1.
fn view_pos(uv: vec2f, depth: f32) -> vec3f {
    let ndc = vec3f(uv.x, 1.0 - uv.y, depth);
    let p = frame.inv_view_proj * vec4f(ndc, 1.0);
    let world = p.xyz / p.w;
    return (frame.view * vec4f(world, 1.0)).xyz;
}

// Проекция view-точки в экранные uv (текстурная ориентация, v вниз).
fn project_to_uv(view_p: vec3f) -> vec2f {
    let clip = frame.view_proj * frame.inv_view * vec4f(view_p, 1.0);
    let ndc = clip.xy / clip.w;
    return vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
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
    let rough = clamp(g1.z, 0.045, 1.0);
    if (rough > 0.35) {
        out.color = vec4f(color, 1.0);
        return out; // шероховатое не отражает
    }

    let p_view = view_pos(in.uv, depth);
    let n_view = oct_decode(g1.xy);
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
        let fresnel = f0 + (vec3f(1.0) - f0) * pow(1.0 - cos_theta, 5.0);

        let reflected = textureSampleLevel(scene, linear_sampler, hit_uv, 0).rgb;
        // Затухание к краям экрана (промахи за кадром дают швы).
        let edge = clamp(min(min(hit_uv.x, 1.0 - hit_uv.x), min(hit_uv.y, 1.0 - hit_uv.y)) * 6.0, 0.0, 1.0);
        reflection = reflected * fresnel * edge;
    }

    out.color = vec4f(color + reflection, 1.0);
    return out;
}
