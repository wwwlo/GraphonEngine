// TAA: сглаживание накоплением истории. Джиттер применяется к проекции на CPU
// (Гальтон 2/3, 8 фаз); репроекция — по prev_view_proj; история клампится в
// 3×3 min/max окрестность текущего кадра (Salvi-style bounding box).
// Ping-pong: history(A) → out(B), на следующем кадре наоборот.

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
@group(1) @binding(0) var current: texture_2d<f32>;
@group(1) @binding(1) var history: texture_2d<f32>;
@group(1) @binding(2) var taa_sampler: sampler;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var velocity_tex: texture_2d<f32>;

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
fn fs_taa(in: VsOut) -> @location(0) vec4f {
    let cur = textureSampleLevel(current, taa_sampler, in.uv, 0);
    let alpha = frame.taa.x;

    // Репроекция: для геометрии — velocity-буфер (движущиеся объекты),
    // для неба — камерная (prev_view_proj на дальней точке).
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);

    var prev_uv: vec2f;
    if (depth < 1.0) {
        // Геометрия: velocity хранит NDC-дельту (текущий − прошлый клип).
        let vel = textureLoad(velocity_tex, pix, 0).xy;
        let ndc_now = vec2f(in.uv.x, 1.0 - in.uv.y) * 2.0 - 1.0;
        let ndc_prev = ndc_now - vel;
        prev_uv = vec2f(ndc_prev.x * 0.5 + 0.5, 0.5 - ndc_prev.y * 0.5);
    } else {
        // Небо: реконструкция дальней точки луча.
        let ndc = vec3f(in.uv.x, 1.0 - in.uv.y, 1.0);
        let p4 = frame.inv_view_proj * vec4f(ndc, 1.0);
        let world = p4.xyz / p4.w;
        let prev_clip = frame.prev_view_proj * vec4f(world, 1.0);
        prev_uv = vec2f(
            prev_clip.x / prev_clip.w * 0.5 + 0.5,
            0.5 - prev_clip.y / prev_clip.w * 0.5,
        );
    }

    // История валидна только внутри экрана и при включённом TAA.
    if (alpha >= 1.0 || prev_uv.x < 0.0 || prev_uv.x > 1.0 || prev_uv.y < 0.0 || prev_uv.y > 1.0) {
        return cur;
    }
    var hist = textureSampleLevel(history, taa_sampler, prev_uv, 0);

    // Клампинг истории в 3×3 min/max текущего кадра — против гостинга.
    var min_c = cur.rgb;
    var max_c = cur.rgb;
    let texel = vec2f(1.0) / vec2f(textureDimensions(current));
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let c = textureSampleLevel(current, taa_sampler, in.uv + vec2f(f32(x), f32(y)) * texel, 0).rgb;
            min_c = min(min_c, c);
            max_c = max(max_c, c);
        }
    }
    // WGSL не позволяет присваивание в свиззл — пересобираем vec4.
    let clamped = clamp(hist.rgb, min_c - vec3f(0.02), max_c + vec3f(0.02));
    hist = vec4f(clamped, hist.a);

    return vec4f(mix(hist.rgb, cur.rgb, alpha), cur.a);
}
