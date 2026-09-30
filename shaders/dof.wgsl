// Depth of Field v1 (Beautify «Blur»): CoC из глубины (фокус и диапазон в
// мировых единицах), 16-сэмпловый диск по золотому углу. v1 — без боке,
// без разделения foreground/background. max_coc = 0 → пасс пропускается.

#import "common.wgsl"

@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var lin: sampler;

@fragment
fn fs_dof(in: VsOut) -> @location(0) vec4f {
    let dims = vec2f(textureDimensions(src));
    let texel = 1.0 / dims;
    let pix = vec2i(in.uv * dims);
    let depth = textureLoad(g_depth, pix, 0);

    // Дистанция фрагмента в мире (небо — дальняя граница).
    var view_dist = frame.misc.y;
    if (depth < 1.0) {
        view_dist = linear_depth(depth);
    }

    // CoC в [0,1]: 0 в фокусе, 1 за диапазоном; × радиус в пикселях.
    let coc = saturate(abs(view_dist - post.dof.x) / max(post.dof.y, 1e-4));
    let center = textureSampleLevel(src, lin, in.uv, 0.0).rgb;
    if (coc <= 0.001) {
        return vec4f(center, 1.0);
    }
    let r_uv = coc * post.dof.w * texel;

    // 16 сэмплов по спирали золотого угла (sqrt — равномерная площадь).
    var sum = center;
    const GOLDEN = 2.39996323;
    for (var i = 0u; i < 16u; i++) {
        let t = sqrt((f32(i) + 0.5) / 16.0);
        let ang = f32(i) * GOLDEN;
        let off = vec2f(cos(ang), sin(ang)) * (t * r_uv);
        sum += textureSampleLevel(src, lin, in.uv + off, 0.0).rgb;
    }
    return vec4f(sum / 17.0, 1.0);
}
