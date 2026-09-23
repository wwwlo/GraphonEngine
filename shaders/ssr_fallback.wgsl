// BVH-фолбэк SSR с компакцией промахов (фаза 5c, Tiny Glade §9).
//
// 1) cs_compact: атомарная компакция — пиксели с маской промаха
//    упаковываются в список (x | y<<16), счётчик — слово 0 буфера.
// 2) cs_fallback: поток = элемент списка; отражённый луч трассируется по
//    прокси-BVH сцены (тот же буфер, что у GI-фолбэка: земля-плоскость,
//    сферы, OBB), радианс попадания — проекция в LightBuffer, промах —
//    небо. Результат пишется storage-записью прямо в reflect.
// Компакция гарантирует: тяжёлый трейсинг выполняют только потоки промахов.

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
    fog: vec4f,
    post: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var ssr_mask: texture_2d<f32>;
@group(1) @binding(1) var<storage, read_write> miss_list: array<atomic<u32>>;
@group(1) @binding(2) var scene: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(5) var g_metal: texture_2d<f32>;
@group(1) @binding(6) var<storage, read> proxies: array<vec4f>;
@group(1) @binding(7) var reflect_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(8) var linear_sampler: sampler;

@compute @workgroup_size(64)
fn cs_zero(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x == 0u) {
        atomicStore(&miss_list[0], 0u);
    }
}

@compute @workgroup_size(64)
fn cs_compact(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(ssr_mask);
    let i = gid.x;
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

// Процедурное небо (те же цвета, что в sky.wgsl).
fn sky_radiance(dir_world: vec3f) -> vec3f {
    let t = clamp(dir_world.y * 0.5 + 0.5, 0.0, 1.0);
    var color = mix(vec3f(0.72, 0.80, 0.90), vec3f(0.16, 0.36, 0.72), pow(t, 0.65));
    let sun = normalize(frame.sun_dir.xyz);
    let ca = max(dot(dir_world, sun), 0.0);
    color += frame.sun_color.rgb * (pow(ca, 420.0) * 24.0 + pow(ca, 10.0) * 0.06) * frame.sun_dir.w * 0.2;
    return color;
}

fn trace_proxies(ro: vec3f, rd: vec3f) -> f32 {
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
    if (num_nodes == 0u) {
        return best_t;
    }

    let inv_rd = vec3f(
        select(1.0 / rd.x, 1e30, abs(rd.x) < 1e-9),
        select(1.0 / rd.y, 1e30, abs(rd.y) < 1e-9),
        select(1.0 / rd.z, 1e30, abs(rd.z) < 1e-9),
    );
    var stack: array<u32, 48>;
    var sp = 1u;
    stack[0] = 0u;
    while (sp > 0u) {
        sp -= 1u;
        let n = stack[sp];
        let v0 = proxies[node_base + n * 2u];
        let v1 = proxies[node_base + n * 2u + 1u];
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
                    if (disc < 0.0) { continue; }
                    let t = -b - sqrt(disc);
                    if (t > 0.01 && (best_t < 0.0 || t < best_t)) { best_t = t; }
                } else {
                    let base = 1u + num_spheres + (id - num_spheres) * 4u;
                    let inv = mat4x4<f32>(
                        proxies[base], proxies[base + 1u], proxies[base + 2u], proxies[base + 3u]);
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
                        if (best_t < 0.0 || t < best_t) { best_t = t; }
                    }
                }
            }
        } else {
            stack[sp] = u32(v1.w);
            sp += 1u;
            stack[sp] = u32(v0.w);
            sp += 1u;
        }
    }
    return best_t;
}

fn oct_decode(enc: vec2f) -> vec3f {
    var p = enc * 2.0 - 1.0;
    var z = 1.0 - abs(p.x) - abs(p.y);
    if (z < 0.0) {
        p = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return normalize(vec3f(p, z));
}

@compute @workgroup_size(64)
fn cs_fallback(@builtin(global_invocation_id) gid: vec3u) {
    let count = atomicLoad(&miss_list[0]);
    let i = gid.x;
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
    // NDC z в WebGPU уже [0,1] — без GL-ремапа depth*2-1.
    let ndc = vec3f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth);
    let p4 = frame.inv_view_proj * vec4f(ndc, 1.0);
    let world = p4.xyz / p4.w;

    let g1 = textureLoad(g_normal_rough, vec2i(pix), 0);
    let g2 = textureLoad(g_metal, vec2i(pix), 0);
    let n = normalize(oct_decode(g1.xy));
    let metal = g2.r;
    let f0 = mix(vec3f(0.04), vec3f(1.0), metal);

    let v = normalize(frame.camera_pos.xyz - world);
    let r = reflect(-v, n);

    // Трасса по прокси-сцене (BVH + земля).
    let hit_t = trace_proxies(world + n * 0.02, r);
    var reflection = vec3f(0.0);
    if (hit_t > 0.0) {
        let hit = world + r * hit_t;
        let clip = frame.view_proj * vec4f(hit, 1.0);
        if (clip.w > 0.0) {
            let hc = clip.xy / clip.w;
            let h_uv = vec2f(hc.x * 0.5 + 0.5, 0.5 - hc.y * 0.5);
            if (h_uv.x >= 0.0 && h_uv.x <= 1.0 && h_uv.y >= 0.0 && h_uv.y <= 1.0) {
                let edge = clamp(min(min(h_uv.x, 1.0 - h_uv.x), min(h_uv.y, 1.0 - h_uv.y)) * 6.0, 0.0, 1.0);
                let radiance = textureSampleLevel(scene, linear_sampler, h_uv, 0.0).rgb;
                reflection = radiance * edge;
            } else {
                reflection = sky_radiance(r) * 0.6;
            }
        } else {
            reflection = sky_radiance(r) * 0.6;
        }
    } else {
        reflection = sky_radiance(r) * 0.6;
    }

    // Френель Шлика по углу взгляда.
    let cos_theta = clamp(dot(n, v), 0.0, 1.0);
    let fresnel = f0 + (vec3f(1.0) - f0) * pow(1.0 - cos_theta, 5.0);

    let base = textureLoad(scene, vec2i(pix), 0).rgb;
    let result = base + reflection * fresnel;
    textureStore(reflect_out, vec2i(pix), vec4f(result, 1.0));
}
