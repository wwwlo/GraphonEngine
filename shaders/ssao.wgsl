// SSAO: полусферическое затенение по глубине + view-нормалям (фаза 2а).
// 16 сэмплов полусферы, повёрнутых per-pixel хэшем; вывод R8 (1 = открыт).

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,      // time, debug_view, exposure, num_point_lights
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
    fog: vec4f,         // density, height_falloff, tan_half_fov, 0
    post: vec4f,        // cas_strength, ssr, 0, 0         // blend_alpha, reset, 0, 0
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var linear_sampler: sampler;

fn oct_decode(enc: vec2f) -> vec3f {
    var p = enc * 2.0 - 1.0;
    var z = 1.0 - abs(p.x) - abs(p.y);
    if (z < 0.0) {
        p = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return normalize(vec3f(p, z));
}

fn hash12(p: vec2f) -> f32 {
    var p3 = fract(vec3f(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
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

// Реконструкция view-позиции пикселя (uv флипнут — переводим в NDC).
// NDC z в WebGPU уже [0,1] — без GL-ремапа depth*2-1.
fn view_pos(uv: vec2f, depth: f32) -> vec3f {
    let ndc = vec3f(uv.x, 1.0 - uv.y, depth);
    let p = frame.inv_view_proj * vec4f(ndc, 1.0);
    let world = p.xyz / p.w;
    return (frame.view * vec4f(world, 1.0)).xyz;
}

@fragment
fn fs_ssao(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return vec4f(1.0); // небо не затеняем
    }

    let p_view = view_pos(in.uv, depth);
    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let n_view = oct_decode(g1.xy);

    // Базис вокруг нормали.
    let up = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(n_view.z) > 0.9);
    let tangent = normalize(cross(up, n_view));
    let bitangent = cross(n_view, tangent);

    let angle = hash12(vec2f(f32(pix.x), f32(pix.y))) * 6.2831853;
    let rot_cos = cos(angle);
    let rot_sin = sin(angle);

    // Радиус в view-пространстве (0.5 м — контактные тени тест-сцены).
    let radius = 0.5;
    var occlusion = 0.0;
    let sample_count = 16;

    for (var i = 0; i < sample_count; i++) {
        // Детерминированная точка полусферы (спираль Фибоначчи).
        let fi = f32(i);
        let cos_t = 1.0 - (fi + 0.5) / f32(sample_count);
        let sin_t = sqrt(max(0.0, 1.0 - cos_t * cos_t));
        let phi = fi * 2.399963 + angle;
        var dir = vec3f(cos(phi) * sin_t, sin(phi) * sin_t, cos_t);

        // Поворот в базис нормали.
        let sample_dir = normalize(tangent * dir.x + bitangent * dir.y + n_view * dir.z);
        let sample_view = p_view + sample_dir * radius;

        // Проекция сэмпла на экран: view→мир→клип (view_proj ждёт мир!).
        let world_sample = frame.inv_view * vec4f(sample_view, 1.0);
        let clip = frame.view_proj * world_sample;
        let sample_uv = vec2f(clip.x / clip.w * 0.5 + 0.5, 0.5 - clip.y / clip.w * 0.5);
        if (sample_uv.x < 0.0 || sample_uv.x > 1.0 || sample_uv.y < 0.0 || sample_uv.y > 1.0) {
            continue;
        }
        let s_pix = vec2i(sample_uv * vec2f(dims));
        let scene_depth = textureLoad(g_depth, s_pix, 0);
        if (scene_depth >= 1.0) {
            continue;
        }
        let scene_view_z = view_pos(sample_uv, scene_depth).z;

        // Сэмпл ближе поверхности → перекрыт (view z отрицательный к камере, RH).
        let range_check = abs(p_view.z - scene_view_z) < radius * 2.5;
        if (scene_view_z > sample_view.z + 0.01 && range_check) {
            occlusion += 1.0;
        }
    }

    let ao = 1.0 - occlusion / f32(sample_count);
    return vec4f(clamp(ao, 0.0, 1.0), 0.0, 0.0, 1.0);
}
