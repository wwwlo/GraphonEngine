// SSRTGI «полный картофель» (Tiny Glade, фаза 3): 1 косинус-луч на тексель
// ¼-разрешения, мапч по глубине; попадание — радианс LightBuffer (прямой свет
// + emissive), промах — процедурное небо. Шум вращается по кадру — дожимает TAA.
// BVH-фолбэк для промахов мимо экрана — общий трейсер в proxies.wgsl.

#import "common.wgsl"
#import "proxies.wgsl"

@group(1) @binding(0) var scene: texture_2d<f32>;      // reflect (сцена + SSR)
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;
// proxies (storage, read) объявлен в proxies.wgsl на group(1) binding(9).

@fragment
fn fs_gi_trace(in: VsOut) -> @location(0) vec4f {
    let dims = vec2f(textureDimensions(g_depth));

    // Позиция представителя 4×4 блока в полном разрешении.
    let full_uv = in.uv;
    let pix = vec2i(full_uv * dims);
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return vec4f(0.0); // небо GI не получает
    }

    let n_world = oct_normal_world(textureSampleLevel(g_normal_rough, linear_sampler, full_uv, 0).xy);

    // Косинус-семплинг полусферы: базис вокруг нормали + хэш по кадру
    // (вращение шума — TAA усредняет).
    let seed = hash12(vec2f(f32(pix.x), f32(pix.y)) + vec2f(frame.params.x * 7.0, -frame.params.x * 13.0));
    let angle = seed * 6.2831853;
    let r = sqrt(hash12(vec2f(f32(pix.y), f32(pix.x)) + vec2f(frame.params.x * 3.0, frame.params.x * 5.0)));
    let up = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(n_world.y) > 0.9);
    let tangent = normalize(cross(up, n_world));
    let bitangent = cross(n_world, tangent);
    let phi = 2.399963 * seed * 16.0 + angle;
    let dir = normalize(
        tangent * (cos(phi) * r) + bitangent * (sin(phi) * r) + n_world * sqrt(max(0.0, 1.0 - r * r))
    );
    let dir_view = normalize((frame.view * vec4f(dir, 0.0)).xyz);

    let p_view = view_pos(full_uv, depth);

    // Мапч: 14 шагов, пересечение по смене знака.
    var hit_uv = vec2f(-1.0);
    var march = p_view;
    for (var i = 1; i <= 14; i++) {
        let t = 0.08 * f32(i * i);
        let prev = march;
        march = p_view + dir_view * t;
        let uv = project_to_uv(march);
        if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
            break;
        }
        let sp = vec2i(uv * dims);
        let sd = textureLoad(g_depth, sp, 0);
        if (sd >= 1.0) {
            continue;
        }
        let sz = view_pos(uv, sd).z;
        let band = 0.4 + 0.06 * t;
        if ((prev.z - sz) * (march.z - sz) < 0.0 && abs(march.z - sz) < band) {
            hit_uv = uv;
            break;
        }
    }

    var radiance = vec3f(0.0);
    if (hit_uv.x >= 0.0) {
        radiance = textureSampleLevel(scene, linear_sampler, hit_uv, 0).rgb;
        // Затухание к краям: сэмплы у границы ненадёжны.
        radiance *= edge_fade(hit_uv, 5.0);
        // Кламп «светлячков»: одиночный луч ловит и раскалённые emissive.
        radiance = min(radiance, vec3f(1.5));
    } else {
        // Фолбэк (фаза 4): мимо экрана — аналитические прокси сцены.
        let p_hit = trace_proxies(p_view, dir_view);
        if (p_hit.w > 0.0) {
            let uv = project_to_uv(p_hit.xyz);
            if (uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0) {
                radiance = textureSampleLevel(scene, linear_sampler, uv, 0).rgb * edge_fade(uv, 5.0);
                radiance = min(radiance, vec3f(1.5));
            } else {
                radiance = sky_radiance(dir, frame.sun_dir.w * 0.2) * 0.6;
            }
        } else {
            radiance = sky_radiance(dir, frame.sun_dir.w * 0.2) * 0.6;
        }
    }

    return vec4f(radiance, 1.0);
}

// Обёртка BVH-трейса: принимает view-луч, возвращает xyz точки попадания
// (мир) и w = t (>0 — есть попадание).
fn trace_proxies(ro_v: vec3f, rd_v: vec3f) -> vec4f {
    let ro = (frame.inv_view * vec4f(ro_v, 1.0)).xyz;
    let rd = normalize((frame.inv_view * vec4f(rd_v, 0.0)).xyz);
    let t = proxy_trace(ro, rd);
    if (t < 0.0) {
        return vec4f(0.0);
    }
    return vec4f(ro_v + rd_v * t, t);
}
