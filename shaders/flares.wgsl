#import "cloud_sun.wgsl"
// Lens flares (Beautify, группа Lens & Lighting): ¼-res аддитивный пасс.
// anamorphic — горизонтальный стрейч ярких мест (префильтр + 15-tap блюр),
// sun flares — ghosts по оси центр—солнце + гало, окклюзия — сравнение
// глубины в точке солнца. lens dirt (текстурный оверлей) — вне v1.
// Композит аддит текстуру в HDR до тонмапа (mode 0).

#import "common.wgsl"

@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var lin: sampler;

// Мягкий префильтр (единый порог с bloom).
fn prefilter(c: vec3f) -> vec3f {
    let br = max(c.r, max(c.g, c.b));
    let threshold = post.bloom.x;
    let knee = post.bloom.y * threshold + 1e-4;
    var soft = clamp(br - threshold + knee, 0.0, 2.0 * knee);
    soft = soft * soft / (4.0 * knee);
    let w = max(soft, br - threshold) / max(br, 1e-4);
    return c * w;
}

// Экранный UV солнца; w<0 — солнце за камерой.
fn sun_uv() -> vec3f {
    let p = frame.camera_pos.xyz + normalize(frame.sun_dir.xyz) * frame.misc.y * 0.9;
    let clip = frame.view_proj * vec4f(p, 1.0);
    if (clip.w <= 0.0) {
        return vec3f(0.0, 0.0, -1.0);
    }
    let ndc = clip.xy / clip.w;
    return vec3f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5, 1.0);
}

// Видимость солнца: глубина сцены в точке солнца против дистанции солнца.
fn sun_visible(uv: vec2f) -> f32 {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = vec2i(uv * dims);
    if (any(pix < vec2i(0)) || any(pix >= vec2i(dims))) {
        return 1.0; // солнце вне экрана — окклюзию не проверить
    }
    let depth = textureLoad(g_depth, pix, 0);
    let scene_dist = select(linear_depth(depth), frame.misc.y, depth >= 1.0);
    return smoothstep(0.9, 1.0, scene_dist / (frame.misc.y * 0.9));
}

@fragment
fn fs_flares(in: VsOut) -> @location(0) vec4f {
    var color = vec3f(0.0);

    // Anamorphic: горизонтальный стрейч ярких мест (15 taps на ¼-тексель).
    if (post.anamorphic.x > 0.0) {
        let texel = vec2f(1.0) / vec2f(textureDimensions(src));
        var streak = vec3f(0.0);
        for (var i = -7; i <= 7; i++) {
            let uv = in.uv + vec2f(f32(i) * texel.x * 2.0, 0.0);
            streak += prefilter(textureSampleLevel(src, lin, uv, 0.0).rgb);
        }
        // Холодный анаморфный тинт (JJ Abrams).
        color += streak / 15.0 * post.anamorphic.x * vec3f(0.55, 0.75, 1.0);
    }

    // Sun flares: ghosts + гало, гасятся окклюзией.
    let su = sun_uv();
    if (post.flare.x > 0.0 && su.z > 0.0) {
        let vis = sun_visible(su.xy) * cloud_sun(frame.camera_pos.xyz);
        if (vis > 0.001) {
            // Ghosts: точки, зеркальные солнцу относительно центра.
            for (var k = 1; k <= 4; k++) {
                let g = vec2f(0.5) + (su.xy - vec2f(0.5)) * (-0.55 * f32(k));
                let s = prefilter(textureSampleLevel(src, lin, g, 0.0).rgb);
                color += s * post.flare.x * vis * pow(0.6, f32(k))
                    * vec3f(1.0, 0.85 - 0.1 * f32(k), 0.7 - 0.12 * f32(k));
            }
            // Гало: кольцо вокруг солнца, яркость — из точки солнца.
            let sun_bright = prefilter(textureSampleLevel(src, lin, su.xy, 0.0).rgb);
            let d = length((in.uv - su.xy) * vec2f(1.0, 0.5625)); // в долях ширины
            let halo = exp(-abs(d - post.flare.z) * 30.0) * post.flare.x * post.flare.z;
            color += sun_bright * halo * vis;
        }
    }

    return vec4f(color, 1.0);
}
