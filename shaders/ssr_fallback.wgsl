// BVH-фолбэк SSR с компакцией промахов (фаза 5c, Tiny Glade §9).
//
// 1) cs_compact: атомарная компакция — пиксели с маской промаха
//    упаковываются в список (x | y<<16), счётчик — слово 0 буфера.
// 2) cs_fallback: поток = элемент списка; отражённый луч трассируется по
//    прокси-BVH сцены (общий трейсер в proxies.wgsl: земля-плоскость,
//    сферы, OBB), радианс попадания — проекция в LightBuffer, промах —
//    небо. Результат пишется storage-записью прямо в reflect.
// Компакция гарантирует: тяжёлый трейсинг выполняют только потоки промахов.

#import "common.wgsl"
#import "proxies.wgsl"

@group(1) @binding(0) var ssr_mask: texture_2d<f32>;
@group(1) @binding(1) var<storage, read_write> miss_list: array<atomic<u32>>;
@group(1) @binding(2) var scene: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(5) var g_metal: texture_2d<f32>;
// Альбедо для окраски F0 металлов — паритет с ssr.wgsl и shading.wgsl
// (Этап 2 плана отражений).
@group(1) @binding(6) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(7) var reflect_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(8) var linear_sampler: sampler;
// proxies (storage, read) объявлен в proxies.wgsl на group(1) binding(9).

@compute @workgroup_size(64)
fn cs_zero(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x == 0u) {
        atomicStore(&miss_list[0], 0u);
    }
}

// 2D-сетка (8×8): плоский gid.x упирался в лимит 65535 групп на измерение
// при render scale > 1 (pixels/64 > 65535 уже на ~2048²+). Плоский индекс
// собираем из 2D global id по ширине текстуры.
@compute @workgroup_size(8, 8)
fn cs_compact(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(ssr_mask);
    let i = gid.y * dims.x + gid.x;
    if (i >= dims.x * dims.y) {
        return;
    }
    let pix = vec2u(i % dims.x, i / dims.x);
    let m = textureLoad(ssr_mask, vec2i(pix), 0).r;
    if (m > 0.5) {
        let slot = atomicAdd(&miss_list[0], 1u);
        atomicStore(&miss_list[1u + slot], pix.x | (pix.y << 16u));
    }
}

@compute @workgroup_size(8, 8)
fn cs_fallback(@builtin(global_invocation_id) gid: vec3u) {
    let count = atomicLoad(&miss_list[0]);
    // Плоский индекс из 2D-сетки (см. cs_compact); лишние потоки
    // отсекаются count из списка промахов.
    let i = gid.y * textureDimensions(g_depth).x + gid.x;
    if (i >= count) {
        return;
    }
    let packed = atomicLoad(&miss_list[1u + i]);
    let pix = vec2u(packed & 0xffffu, packed >> 16u);
    let uv = (vec2f(pix) + vec2f(0.5)) / vec2f(textureDimensions(g_depth));

    let depth = textureLoad(g_depth, vec2i(pix), 0);
    if (depth >= 1.0) {
        return;
    }
    let world = world_pos(uv, depth);

    let g1 = textureLoad(g_normal_rough, vec2i(pix), 0);
    let g2 = textureLoad(g_metal, vec2i(pix), 0);
    let n = g1_normal(g1);
    let metal = g2.r;
    let f0 = mix(vec3f(0.04), textureLoad(g_albedo_ao, vec2i(pix), 0).rgb, metal);

    let v = normalize(frame.camera_pos.xyz - world);
    let r = reflect(-v, n);

    // Трасса по прокси-сцене (BVH + земля).
    let hit_t = proxy_trace(world + n * 0.02, r);
    var reflection = vec3f(0.0);
    if (hit_t > 0.0) {
        let hit = world + r * hit_t;
        let clip = frame.view_proj * vec4f(hit, 1.0);
        if (clip.w > 0.0) {
            let hc = clip.xy / clip.w;
            let h_uv = vec2f(hc.x * 0.5 + 0.5, 0.5 - hc.y * 0.5);
            if (h_uv.x >= 0.0 && h_uv.x <= 1.0 && h_uv.y >= 0.0 && h_uv.y <= 1.0) {
                let radiance = textureSampleLevel(scene, linear_sampler, h_uv, 0.0).rgb;
                reflection = radiance * edge_fade(h_uv, 6.0);
            } else {
                reflection = sky_radiance(r, frame.sun_dir.w * 0.2) * 0.6;
            }
        } else {
            reflection = sky_radiance(r, frame.sun_dir.w * 0.2) * 0.6;
        }
    } else {
        reflection = sky_radiance(r, frame.sun_dir.w * 0.2) * 0.6;
    }

    // Френель Шлика по углу взгляда.
    let cos_theta = clamp(dot(n, v), 0.0, 1.0);
    let fresnel = fresnel_schlick(cos_theta, f0);

    let base = textureLoad(scene, vec2i(pix), 0).rgb;
    let result = base + reflection * fresnel;
    textureStore(reflect_out, vec2i(pix), vec4f(result, 1.0));
}
