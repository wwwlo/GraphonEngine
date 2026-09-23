// Теневой TAA (Tiny Glade, фаза 5b): накопление сырой видимости марча
// с длинной историей. Репроекция — prev_view_proj по приёмнику из главной
// глубины; призраки на дизокклюзиях давятся клампом к min/max 3×3 сырого
// кадра (статистика окрестности). История ping-pong'ится между кадрами,
// лайт-пасс читает свежую билинейно.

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
    taa: vec4f,         // w = вес истории: 0.15 обычно, 1.0 — первый кадр
    fog: vec4f,
    post: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var shadow_vis: texture_2d<f32>;  // сырой марч этого кадра
@group(1) @binding(1) var shadow_hist: texture_2d<f32>; // история прошлого
@group(1) @binding(2) var g_depth: texture_depth_2d;
@group(1) @binding(3) var linear_sampler: sampler;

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
fn fs_resolve(in: VsOut) -> @location(0) f32 {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = vec2i(in.uv * dims);
    let depth = textureLoad(g_depth, pix, 0);
    let raw = textureLoad(shadow_vis, pix, 0).r;
    if (depth >= 1.0) {
        return 1.0; // небо — тень не накапливается
    }

    // Репроекция приёмника в прошлый кадр. NDC z в WebGPU уже [0,1] —
    // без GL-ремапа depth*2-1 (иначе история сэмплится со сдвигом вдоль луча).
    let ndc = vec3f(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0, depth);
    let p4 = frame.inv_view_proj * vec4f(ndc, 1.0);
    let world = p4.xyz / p4.w;
    let pc = frame.prev_view_proj * vec4f(world, 1.0);
    if (pc.w <= 0.0) {
        return raw;
    }
    let prev_ndc = pc.xy / pc.w;
    let prev_uv = vec2f(prev_ndc.x * 0.5 + 0.5, 0.5 - prev_ndc.y * 0.5);
    if (prev_uv.x < 0.0 || prev_uv.x > 1.0 || prev_uv.y < 0.0 || prev_uv.y > 1.0) {
        return raw;
    }

    let hist = textureSampleLevel(shadow_hist, linear_sampler, prev_uv, 0.0).r;

    // Статистика 3×3 сырого кадра: кламп истории гасит призраки.
    let dims_i = vec2i(dims);
    var mn: f32 = 1.0;
    var mx: f32 = 0.0;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let c = clamp(pix + vec2i(i, j), vec2i(0), dims_i - vec2i(1));
            let v = textureLoad(shadow_vis, c, 0).r;
            mn = min(mn, v);
            mx = max(mx, v);
        }
    }
    return mix(clamp(hist, mn, mx), raw, frame.taa.w);
}
