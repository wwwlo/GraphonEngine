// BVH-фолбэк SSR с компакцией промахов (фаза 5c, Tiny Glade §9).
//
// 1) cs_compact: атомарная компакция — пиксели с маской промаха
//    упаковываются в список (x | y<<16), счётчик — слово 0 буфера.
// 2) cs_fallback: поток = элемент списка; отражённый луч сэмплируется из
//    той же GGX/VNDF-лобы по roughness, что в основном SSR, и трассируется по
//    прокси-BVH сцены (общий трейсер в proxies.wgsl: земля-плоскость,
//    сферы, OBB). Попадание, спроецированное в экран, читает LightBuffer
//    (реальный зашейженный объект); ОФФСКРИН-попадание шейдится NEE
//    (proxy_direct_light из proxy_shading.wgsl — солнце/огни/ambient,
//    план отражений Этап 3). Промах трассировки — префильтр окружения
//    env_spec (пасс env_spec, Этап 1): тот же радианс, что у видимого неба
//    (аналитика/HDRI/sky-граф), с размытием по шероховатости.
//    IBL OFF disables the sky; reflection probes remain independent.
// Компакция гарантирует: тяжёлый трейсинг выполняют только потоки промахов.

#import "common.wgsl"
#import "proxies.wgsl"
#import "triangle_query.wgsl"

@group(1) @binding(1) var<storage, read_write> miss_list: array<atomic<u32>>;
@group(1) @binding(2) var scene: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(5) var g_metal: texture_2d<f32>;
// Альбедо: окраска F0 металлов (паритет с ssr.wgsl/shading.wgsl) и декод
// шероховатости в режимах RG16/RGB10A2 (g1_rough) — lod неба-фолбэка.
@group(1) @binding(6) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(7) var reflect_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(8) var linear_sampler: sampler;
// proxies (storage, read) объявлен в proxies.wgsl на group(1) binding(9).
// Префильтр окружения env_spec (пасс env_spec) — небо-фолбэк, Этап 3.
@group(1) @binding(10) var env_spec: texture_cube<f32>;
// Reflection probes are blended only after both screen and geometry rays miss.
@group(1) @binding(11) var<uniform> probe_params: array<ProbeParams, 16>;
@group(1) @binding(12) var g_mask: texture_2d<u32>;
@group(1) @binding(13) var blue_noise: texture_2d<f32>;
@group(1) @binding(14) var brdf_lut: texture_2d<f32>;
@group(1) @binding(15) var ssao_tex: texture_2d<f32>;
@group(1) @binding(16) var sao_tex: texture_2d<f32>;
@group(1) @binding(17) var probe_cubes: texture_cube_array<f32>;

struct ProbeParams {
    pos_radius: vec4f, // xyz = точка захвата, w = радиус сферы (0 — слот пуст; у бокса 1.0 — маркер занятости)
    blend_int: vec4f,  // x = ширина кромки бленда, y = интенсивность, z = форма (0 сфера / 1 бокс), w = box projection
    box_center: vec4f, // xyz = мировой центр бокса (точка захвата + поворот·смещение)
    box_ext: vec4f,    // xyz = полуразмеры бокса
    inv_rot0: vec4f,   // обратный поворот бокса (мир → локаль бокса), строки 0..2
    inv_rot1: vec4f,
    inv_rot2: vec4f,
}

// Локальные координаты точки/направления в боксе пробы (мир → локаль).
// Дублируется в ssr_fallback.wgsl (номера биндингов свои — прецедент
// дублирования g1_smith в env_spec_bake).
fn probe_box_local(p: ProbeParams, world: vec3f) -> vec3f {
    let d = world - p.box_center.xyz;
    return vec3f(
        dot(p.inv_rot0.xyz, d),
        dot(p.inv_rot1.xyz, d),
        dot(p.inv_rot2.xyz, d),
    );
}

// Вес пробы в точке (этап Б плана «отражения объектами сцены»):
// сфера — дистанционная кромка (поведение v1, бит-паритет); бокс —
// SDF: снаружи 0, внутри фейд от ближайшей грани на кромку бленда
// (семантика Unity Blend Distance).
fn probe_weight(p: ProbeParams, world: vec3f) -> f32 {
    if (p.blend_int.z < 0.5) {
        let d = distance(world, p.pos_radius.xyz);
        if (p.blend_int.x <= 0.0) { return select(0.0, 1.0, d < p.pos_radius.w); }
        return 1.0 - smoothstep(p.pos_radius.w - p.blend_int.x, p.pos_radius.w, d);
    }
    let pl = probe_box_local(p, world);
    let q = abs(pl) - p.box_ext.xyz;
    if (q.x > 0.0 || q.y > 0.0 || q.z > 0.0) {
        return 0.0; // снаружи бокса
    }
    let d_in = -max(q.x, max(q.y, q.z)); // дистанция до ближайшей грани
    return smoothstep(0.0, max(p.blend_int.x, 1e-3), d_in);
}

// Box projection (параллакс-коррекция, как у Unity): направление сэмпла —
// из точки захвата в пересечение луча (фрагмент + R) с внутренностью
// бокса. Промах/фрагмент снаружи — направление без коррекции.
fn probe_project_dir(p: ProbeParams, world: vec3f, r: vec3f) -> vec3f {
    let pl = probe_box_local(p, world);
    var rl = vec3f(
        dot(p.inv_rot0.xyz, r),
        dot(p.inv_rot1.xyz, r),
        dot(p.inv_rot2.xyz, r),
    );
    // Страж деления: нулевая компонента луча — «бесконечный» шаг (слеб
    // по этой оси не ограничивает пересечение).
    rl = select(vec3f(1e-9), rl, abs(rl) > vec3f(1e-9));
    let he = p.box_ext.xyz;
    let t1 = (-he - pl) / rl;
    let t2 = (he - pl) / rl;
    let tmin = max(max(min(t1.x, t2.x), min(t1.y, t2.y)), min(t1.z, t2.z));
    let tmax = min(min(max(t1.x, t2.x), max(t1.y, t2.y)), max(t1.z, t2.z));
    if (tmax <= 0.0 || tmin > tmax) {
        return r;
    }
    let hit_local = pl + rl * tmax;
    // Локаль → мир: поворот вперёд = транспонирование обратного
    // (ортонормированный).
    let hit_world = p.box_center.xyz + p.inv_rot0.xyz * hit_local.x
        + p.inv_rot1.xyz * hit_local.y + p.inv_rot2.xyz * hit_local.z;
    return normalize(hit_world - p.pos_radius.xyz);
}


// Consume the same remaining radiance weight for probes and sky; overlapping
// probes cannot exceed one. Off=1; Simple=2+slot; an absent slot leaves sky.
fn environment_miss(world: vec3f, r: vec3f, rough: f32, pcode: u32) -> vec3f {
    let lod = rough * (ENV_SPEC_MIPS - 1.0);
    var radiance = vec3f(0.0);
    var remaining = 1.0;
    for (var i = 0u; i < 16u; i++) {
        if (pcode == 1u || remaining <= 0.0) { break; }
        if (pcode >= 2u && i != pcode - 2u) { continue; }
        let p = probe_params[i];
        if (p.pos_radius.w <= 0.0) { continue; }
        let w = min(remaining, probe_weight(p, world));
        if (w <= 0.0) { continue; }
        var dir = r;
        if (p.blend_int.z > 0.5 && p.blend_int.w > 0.5) {
            dir = probe_project_dir(p, world, r);
        }
        radiance += textureSampleLevel(probe_cubes, linear_sampler, dir, i32(i), lod).rgb
            * (w * p.blend_int.y);
        remaining -= w;
    }
    if (frame.sky.w > 0.5 && remaining > 0.0) {
        radiance += textureSampleLevel(env_spec, linear_sampler, r, lod).rgb * remaining;
    }
    return radiance;
}
const ENV_SPEC_MIPS: f32 = 8.0;
// Общий A/B с основным SSR: =0 возвращает прежний идеальный fallback,
// поэтому GRAPHON_SSR_VNDF=0 сравнивает старый конвейер без гибрида путей.
const SSR_VNDF: bool = true;

// Зеркало sample_ggx_vndf из ssr.wgsl (Heitz 2018, изотропный GGX).
// Fallback обязан продолжать ту же GGX-лобу, а не заменять промахи основного
// марча идеальным зеркалом: иначе чёткий BVH/on-screen хит перекрывает roughness.
fn sample_ggx_vndf(n: vec3f, v: vec3f, alpha: f32, xi: vec2f) -> vec3f {
    let t = normalize(cross(
        select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(n.y) > 0.999),
        n,
    ));
    let b = cross(n, t);
    let vl = vec3f(dot(v, t), dot(v, b), dot(v, n));
    let vh = normalize(vec3f(alpha * vl.x, alpha * vl.y, vl.z));
    let lensq = vh.x * vh.x + vh.y * vh.y;
    let tt = select(
        vec3f(1.0, 0.0, 0.0),
        vec3f(-vh.y, vh.x, 0.0) * inverseSqrt(lensq),
        lensq > 0.0,
    );
    let bb = cross(vh, tt);
    let r = sqrt(xi.x);
    let phi = 6.28318530718 * xi.y;
    let t1 = r * cos(phi);
    let t2 = r * sin(phi);
    let s = 0.5 * (1.0 + vh.z);
    let t2b = (1.0 - s) * sqrt(max(0.0, 1.0 - t1 * t1)) + s * t2;
    let nh = t1 * tt + t2b * bb + sqrt(max(0.0, 1.0 - t1 * t1 - t2b * t2b)) * vh;
    let hl = normalize(vec3f(alpha * nh.x, alpha * nh.y, max(0.0, nh.z)));
    return normalize(t * hl.x + b * hl.y + n * hl.z);
}

// Separate producer computed this grid from the compacted list; it does not
// depend on the texture width or the number of padded pixels in an image tile.
@compute @workgroup_size(64)
fn cs_fallback(
    @builtin(workgroup_id) group: vec3u,
    @builtin(num_workgroups) grid: vec3u,
    @builtin(local_invocation_index) lane: u32,
) {
    let i = (group.y * grid.x + group.x) * 64u + lane;
    trace_miss(i, textureDimensions(g_depth));
}

@compute @workgroup_size(8, 8)
fn cs_fallback_direct(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(g_depth);
    if (any(gid.xy >= dims)) {
        return;
    }
    trace_miss(gid.y * dims.x + gid.x, dims);
}

fn trace_miss(i: u32, dims: vec2u) {
    let count = min(atomicLoad(&miss_list[0]), arrayLength(&miss_list) - 1u);
    if (i >= count) {
        return;
    }
    let packed = atomicLoad(&miss_list[1u + i]);
    let pix = vec2u(packed & 0xffffu, packed >> 16u);
    if (any(pix >= dims)) {
        return;
    }
    let uv = (vec2f(pix) + vec2f(0.5)) / vec2f(dims);

    let depth = textureLoad(g_depth, vec2i(pix), 0);
    if (depth >= 1.0) {
        return;
    }
    let world = world_pos(uv, depth);

    let g1 = textureLoad(g_normal_rough, vec2i(pix), 0);
    let g0 = textureLoad(g_albedo_ao, vec2i(pix), 0);
    let g2 = textureLoad(g_metal, vec2i(pix), 0);
    // BVH, NEE и environment работают в мире — нормаль тоже переводим из view.
    let n = g1_normal_world(g1);
    let rough = g1_rough(g0, g1);
    let trace_enabled = ssr_receiver_enabled(g2) && rough <= frame.output.z;
    let metal = g2.r;
    // F0 металла окрашивается альбедо — паритет с shading.wgsl.
    let f0 = mix(vec3f(0.04), g0.rgb, metal);

    let v = normalize(frame.camera_pos.xyz - world);
    let r_base = reflect(-v, n);
    // Та же стохастическая GGX-лоба и тот же blue-noise паттерн, что в
    // ssr.wgsl: α = rough², два тапа тайла + золотая фаза по кадрам.
    // Сходимость и пространственный денойз обеспечивает ssr_accumulate.
    var r = r_base;
    var valid_dir = false;
    if (trace_enabled && SSR_VNDF) {
        let bn_uv = (vec2f(pix) + vec2f(0.5)) / 64.0;
        let bn = vec2f(
            textureSampleLevel(blue_noise, linear_sampler, bn_uv, 0.0).r,
            textureSampleLevel(blue_noise, linear_sampler, bn_uv + vec2f(0.5, 0.31), 0.0).r,
        );
        let xi = vec2f(
            fract(bn.x + frame.shadows.y * 0.61803398875),
            fract(bn.y + frame.shadows.y * 0.38196601125),
        );
        let alpha = pow(max(rough, 0.045), 2.0);
        let h = sample_ggx_vndf(n, v, alpha, xi);
        let r_sample = normalize(reflect(-v, h));
        valid_dir = dot(n, r_sample) > 0.0;
        r = select(r_base, r_sample, valid_dir);
    }

    // Geometry hit radiance has its directional Fresnel; only an environment
    // miss uses prefiltered radiance along the unjittered reflection vector.
    var reflection = vec3f(0.0);
    var geometric_hit = false;
    // Distance is measured from the reflecting surface, not the offset
    // origin: charge the bias conservatively (triangle inequality).
    let range_m = frame.camera_pos.w;
    let ray_limit = select(1e30, max(range_m - 0.02, 0.0), range_m > 0.0);
    let walk = trace_enabled && (!SSR_VNDF || valid_dir) && ray_limit > 0.0;
    if (walk && rt_enabled()) {
        let origin = world + n * 0.02;
        let projection = frame.view_proj * frame.inv_view;
        let spread = 1.0 / max(1.0,abs(projection[1].y)*frame.viewport.y);
        var ray = rt_ray(origin,r,ray_limit,RT_GEOMETRY_MASK);
        ray.cone_width = abs((frame.view*vec4f(world,1.0)).z)*spread;
        ray.cone_spread = spread;
        let triangle = trace_surface(ray);
        if (triangle.t > 0.0) {
            geometric_hit = true;
            // A screen-space miss is not evidence that the triangle is visible
            // to the camera. Shade the actual hit, never an unrelated pixel.
            reflection = rt_direct_light(triangle,origin+r*triangle.t);
        }
    } else if (walk) {
        let hit = hit_proxies_bounded(world + n * 0.02, r, ray_limit);
        if (hit.t > 0.0) {
            geometric_hit = true;
            // Точка попадания — от СМЕЩЁННОГО начала луча (n·0.02 против acne).
            let hit_point = world + n * 0.02 + r * hit.t;
            let clip = frame.view_proj * vec4f(hit_point, 1.0);
            if (clip.w > 0.0) {
                let hc = clip.xy / clip.w;
                let h_uv = vec2f(hc.x * 0.5 + 0.5, 0.5 - hc.y * 0.5);
                if (h_uv.x >= 0.0 && h_uv.x <= 1.0 && h_uv.y >= 0.0 && h_uv.y <= 1.0) {
                    let radiance = textureSampleLevel(scene, linear_sampler, h_uv, 0.0).rgb;
                    reflection = radiance * edge_fade(h_uv, 6.0);
                } else {
                    reflection = proxy_direct_light(hit, hit_point);
                }
            } else {
                reflection = proxy_direct_light(hit, hit_point);
            }
        }
    }

    // Френель Шлика по углу взгляда.
    let cos_theta = clamp(dot(n, v), 0.0, 1.0);
    var contribution = reflection * fresnel_schlick(cos_theta, f0);
    if (!geometric_hit) {
        let pcode = (textureLoad(g_mask, vec2i(pix), 0).x >> MASK_PROBE_SHIFT) & MASK_PROBE_MASK;
        let radiance = environment_miss(world, r_base, rough, pcode);
        var ao = textureSampleLevel(ssao_tex, linear_sampler, uv, 0.0).r;
        if (frame.sao.x > 0.5) {
            ao = min(ao, textureSampleLevel(sao_tex, linear_sampler, uv, 0.0).r);
        }
        contribution = radiance * ibl_brdf_weight(brdf_lut, cos_theta, rough, f0) * ao;
    }
    let base = textureLoad(scene, vec2i(pix), 0).rgb;
    let result = base + contribution;
    textureStore(reflect_out, vec2i(pix), vec4f(result, 1.0));
}
