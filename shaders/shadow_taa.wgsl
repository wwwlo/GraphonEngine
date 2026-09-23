// Теневой TAA (Tiny Glade, фаза 5b): накопление сырой видимости марча
// с длинной историей. Репроекция — prev_view_proj по приёмнику из главной
// глубины; призраки на дизокклюзиях давятся клампом к min/max 3×3 сырого
// кадра (статистика окрестности). История ping-pong'ится между кадрами,
// лайт-пасс читает свежую билинейно.

#import "common.wgsl"

@group(1) @binding(0) var shadow_vis: texture_2d<f32>;  // сырой марч этого кадра
@group(1) @binding(1) var shadow_hist: texture_2d<f32>; // история прошлого
@group(1) @binding(2) var g_depth: texture_depth_2d;
@group(1) @binding(3) var linear_sampler: sampler;

@fragment
fn fs_resolve(in: VsOut) -> @location(0) f32 {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = vec2i(in.uv * dims);
    let depth = textureLoad(g_depth, pix, 0);
    let raw = textureLoad(shadow_vis, pix, 0).r;
    if (depth >= 1.0) {
        return 1.0; // небо — тень не накапливается
    }

    // Репроекция приёмника в прошлый кадр.
    let world = world_pos(in.uv, depth);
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
