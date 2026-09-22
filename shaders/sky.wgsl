// Небо: пишется поверх LightBuffer там, где глубина == far (ручная проверка
// вместо depth-attachment — проще и без конфликтов биндингов).
// Фаза 1: процедурный градиент + солнечный диск; кубмапа/LUT — фаза 2.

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
    fog: vec4f,         // density, height_falloff, tan_half_fov, 0
    post: vec4f,        // cas_strength, ssr, 0, 0
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var g_depth: texture_depth_2d;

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
fn fs_sky(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth < 1.0) {
        discard;
    }

    // Направление луча через дальнюю плоскость (uv флипнут — переводим в NDC).
    let ndc = vec3f(in.uv.x, 1.0 - in.uv.y, 1.0) * 2.0 - 1.0;
    let p4 = frame.inv_view_proj * vec4f(ndc, 1.0);
    let far_point = p4.xyz / p4.w;
    let dir = normalize(far_point - frame.camera_pos.xyz);

    let t = clamp(dir.y * 0.5 + 0.5, 0.0, 1.0);
    let horizon = vec3f(0.72, 0.80, 0.90);
    let zenith = vec3f(0.16, 0.36, 0.72);
    var color = mix(horizon, zenith, pow(t, 0.65));

    // Солнечный диск + мягкое гало.
    let sun_dir = normalize(frame.sun_dir.xyz);
    let cos_angle = max(dot(dir, sun_dir), 0.0);
    color += frame.sun_color.rgb * (pow(cos_angle, 420.0) * 24.0 + pow(cos_angle, 10.0) * 0.06);

    return vec4f(color, 1.0);
}
