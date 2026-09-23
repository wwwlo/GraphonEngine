// SSRTGI «полный картофель» (Tiny Glade, фаза 3): 1 косинус-луч на тексель
// ¼-разрешения, мапч по глубине; попадание — радианс LightBuffer (прямой свет
// + emissive), промах — процедурное небо. Шум вращается по кадру — дожимает TAA.
// BVH-фолбэк для промахов мимо экрана — следующий шаг фазы 4.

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
    fog: vec4f,
    post: vec4f,        // x = cas_strength, y = ssr
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var scene: texture_2d<f32>;      // reflect (сцена + SSR)
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;
@group(1) @binding(4) var<storage, read> proxies: array<vec4f>;
// Раскладка (фаза 5, зеркалит build_gi_scene):
//   [0]                  заголовок (num_spheres, num_boxes, num_nodes, 0)
//   [1 .. 1+ns]          сферы (xyz центр, w радиус)
//   [1+ns .. 1+ns+4nb]   боксы: по 4 vec4 (inv_model, column-major)
//   далее                узлы BVH: интерьер [min, left], [max, right];
//                        лист [min, -1], [max, count], [id0..id3], [пад]
// id прокси < ns → сфера, иначе бокс (id−ns). Земля — плоскость y=0.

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

// NDC z в WebGPU уже [0,1] — без GL-ремапа depth*2-1.
fn view_pos(uv: vec2f, depth: f32) -> vec3f {
    let ndc = vec3f(uv.x, 1.0 - uv.y, depth);
    let p = frame.inv_view_proj * vec4f(ndc, 1.0);
    let world = p.xyz / p.w;
    return (frame.view * vec4f(world, 1.0)).xyz;
}

fn project_to_uv(view_p: vec3f) -> vec2f {
    let world = frame.inv_view * vec4f(view_p, 1.0);
    let clip = frame.view_proj * world;
    let ndc = clip.xy / clip.w;
    return vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
}

// Процедурное небо как источник дальнего света (те же цвета, что в sky.wgsl).
fn sky_radiance(dir_world: vec3f) -> vec3f {
    let t = clamp(dir_world.y * 0.5 + 0.5, 0.0, 1.0);
    var color = mix(vec3f(0.72, 0.80, 0.90), vec3f(0.16, 0.36, 0.72), pow(t, 0.65));
    let sun = normalize(frame.sun_dir.xyz);
    let ca = max(dot(dir_world, sun), 0.0);
    color += frame.sun_color.rgb * (pow(ca, 420.0) * 24.0 + pow(ca, 10.0) * 0.06) * frame.sun_dir.w * 0.2;
    return color;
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

    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, full_uv, 0);
    let n_view = oct_decode(g1.xy);
    let n_world = normalize((frame.inv_view * vec4f(n_view, 0.0)).xyz);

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
        let edge = clamp(min(min(hit_uv.x, 1.0 - hit_uv.x), min(hit_uv.y, 1.0 - hit_uv.y)) * 5.0, 0.0, 1.0);
        radiance *= edge;
        // Кламп «светлячков»: одиночный луч ловит и раскалённые emissive.
        radiance = min(radiance, vec3f(1.5));
    } else {
        // Фолбэк (фаза 4): мимо экрана — аналитические прокси сцены.
        let p_hit = trace_proxies(p_view, dir_view);
        if (p_hit.w > 0.0) {
            let hit_world = (frame.inv_view * vec4f(p_hit.xyz, 1.0)).xyz;
            let uv = project_to_uv(p_hit.xyz);
            if (uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0) {
                let edge = clamp(min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y)) * 5.0, 0.0, 1.0);
                radiance = textureSampleLevel(scene, linear_sampler, uv, 0).rgb * edge;
                radiance = min(radiance, vec3f(1.5));
            } else {
                radiance = sky_radiance(dir) * 0.6;
            }
        } else {
            radiance = sky_radiance(dir) * 0.6;
        }
    }

    return vec4f(radiance, 1.0);
}

// Пересечение с прокси-сценой через BVH (фаза 5). Возврат: xyz позиция,
// w = t (>0 — попадание). Земля-плоскость y=0 проверяется до обхода.
fn trace_proxies(ro_v: vec3f, rd_v: vec3f) -> vec4f {
    // ro/rd в МИР (прокси в мировых координатах).
    let ro = (frame.inv_view * vec4f(ro_v, 1.0)).xyz;
    let rd = normalize((frame.inv_view * vec4f(rd_v, 0.0)).xyz);

    var best_t = -1.0;

    // Земля-плоскость y=0.
    if (abs(rd.y) > 1e-6) {
        let t = -ro.y / rd.y;
        if (t > 0.01) {
            best_t = t;
        }
    }

    let header = proxies[0];
    let num_spheres = u32(header.x);
    let num_boxes = u32(header.y);
    let num_nodes = u32(header.z);
    let node_base = 1u + num_spheres + num_boxes * 4u;

    let inv_rd = vec3f(
        select(1.0 / rd.x, 1e30, abs(rd.x) < 1e-9),
        select(1.0 / rd.y, 1e30, abs(rd.y) < 1e-9),
        select(1.0 / rd.z, 1e30, abs(rd.z) < 1e-9),
    );

    var stack: array<u32, 48>;
    var sp = 0u;
    if (num_nodes > 0u) {
        stack[0] = 0u;
        sp = 1u;
    }
    while (sp > 0u) {
        sp -= 1u;
        let n = stack[sp];
        let v0 = proxies[node_base + n * 2u];
        let v1 = proxies[node_base + n * 2u + 1u];

        // Slab-тест узла против текущего best_t.
        var t_min = 0.0;
        var t_max = select(best_t, 1e30, best_t < 0.0);
        var hit_aabb = true;
        for (var a = 0; a < 3; a++) {
            let t0 = (v0[a] - ro[a]) * inv_rd[a];
            let t1 = (v1[a] - ro[a]) * inv_rd[a];
            t_min = max(t_min, min(t0, t1));
            t_max = min(t_max, max(t0, t1));
            if (t_min > t_max) {
                hit_aabb = false;
                break;
            }
        }
        if (!hit_aabb) {
            continue;
        }

        if (v0.w < 0.0) {
            // Лист: сферы/боксы по инлайн-id.
            let count = u32(v1.w);
            let ids = proxies[node_base + n * 2u + 2u];
            for (var k = 0u; k < count; k++) {
                let id = u32(ids[k]);
                if (id < num_spheres) {
                    let sph = proxies[1u + id];
                    let oc = ro - sph.xyz;
                    let b = dot(oc, rd);
                    let c = dot(oc, oc) - sph.w * sph.w;
                    let disc = b * b - c;
                    if (disc < 0.0) {
                        continue;
                    }
                    let t = -b - sqrt(disc);
                    if (t > 0.01 && (best_t < 0.0 || t < best_t)) {
                        best_t = t;
                    }
                } else {
                    let base = 1u + num_spheres + (id - num_spheres) * 4u;
                    let inv = mat4x4<f32>(
                        proxies[base], proxies[base + 1u], proxies[base + 2u], proxies[base + 3u],
                    );
                    let lo = (inv * vec4f(ro, 1.0)).xyz;
                    let ld = (inv * vec4f(rd, 0.0)).xyz;
                    var b_min = -1e30;
                    var b_max = 1e30;
                    var ok = true;
                    for (var a = 0; a < 3; a++) {
                        let o = lo[a];
                        let d = ld[a];
                        if (abs(d) < 1e-8) {
                            if (abs(o) > 0.5) { ok = false; }
                            continue;
                        }
                        let t0 = (-0.5 - o) / d;
                        let t1 = (0.5 - o) / d;
                        b_min = max(b_min, min(t0, t1));
                        b_max = min(b_max, max(t0, t1));
                    }
                    if (ok && b_max >= max(b_min, 0.01)) {
                        let t = max(b_min, 0.01);
                        if (best_t < 0.0 || t < best_t) {
                            best_t = t;
                        }
                    }
                }
            }
        } else {
            // Интерьер: правый в стек первым — левый обработается раньше.
            stack[sp] = u32(v1.w);
            sp += 1u;
            stack[sp] = u32(v0.w);
            sp += 1u;
        }
    }

    if (best_t < 0.0) {
        return vec4f(0.0);
    }
    return vec4f(ro_v + rd_v * best_t, best_t);
}
