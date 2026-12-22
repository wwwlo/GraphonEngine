// Пространственная видимость солнца для экранных теней и материалов.
#import "common.wgsl"

// Use the rasterized receiver, not its shading normal, for both normal offset
// and per-texel depth correction. CSM orients this unoriented plane to the sun.
fn csm_unit_plane(dx: vec3f, dy: vec3f, fallback: vec3f) -> vec3f {
    let n = cross(dx, dy);
    let len2 = dot(n, n);
    if !(len2 > 1e-24 && len2 < 1e30) { return fallback; }
    return n * inverseSqrt(len2);
}

// For a depth image, a quad derivative can cross a silhouette. Select the
// closest valid neighbour independently on each axis (in device depth,
// which is affine over a projected triangle). Reject sky, viewport edges,
// and depth jumps larger than a few projected pixel footprints.
fn csm_axis_delta(depth_tex: texture_depth_2d, pixel: vec2i, axis: vec2i,
                  dims: vec2i, d: f32, center: vec3f, max_step: f32) -> vec3f {
    let lo = clamp(pixel - axis, vec2i(0), dims - 1);
    let hi = clamp(pixel + axis, vec2i(0), dims - 1);
    let dl = textureLoad(depth_tex, lo, 0);
    let dh = textureLoad(depth_tex, hi, 0);
    let has_l = any(lo != pixel) && dl < 1.0;
    let has_h = any(hi != pixel) && dh < 1.0;
    if !(has_l || has_h) { return vec3f(0.0); }
    let use_l = has_l && (!has_h || abs(dl - d) < abs(dh - d));
    let coord = select(hi, lo, use_l);
    let uv = (vec2f(coord) + 0.5) / vec2f(dims);
    let delta = view_pos(uv, select(dh, dl, use_l)) - center;
    if abs(delta.z) > max_step { return vec3f(0.0); }
    return select(delta, -delta, use_l);
}

fn csm_depth_plane(depth_tex: texture_depth_2d, pixel: vec2i, uv: vec2f,
                   depth: f32, fallback: vec3f) -> vec3f {
    let dims = vec2i(textureDimensions(depth_tex));
    let center = view_pos(uv, depth);
    if -center.z > cascade_split_far(cascade_index(-center.z)) + 0.01 { return fallback; }
    let half_height = frame.fog.z * select(-center.z, 1.0, frame.gi_accum.w > 0.5);
    let max_step = 16.0 * half_height / f32(dims.y);
    let dx = csm_axis_delta(depth_tex, pixel, vec2i(1, 0), dims, depth, center, max_step);
    let dy = csm_axis_delta(depth_tex, pixel, vec2i(0, 1), dims, depth, center, max_step);
    let n_view = csm_unit_plane(dx, dy, vec3f(0.0));
    if all(n_view == vec3f(0.0)) { return fallback; }
    return (frame.inv_view * vec4f(n_view, 0.0)).xyz;
}

// Ground the grazing clamp in depth samples instead of adding global bias.
// The capped slope is at most about 10 light-depth texels per atlas texel.
const CSM_GRAZING_COS: f32 = 0.1;
const CSM_LEGACY_PLANE_COS: f32 = 0.02;

struct CsmGrazing {
    legacy_scale: f32,
    exact_scale: f32,
    offset_budget: f32,
}

struct CsmReceiver {
    pixel: vec2f,       // Центры текселей имеют целые координаты.
    depth: f32,         // NDC [0, 1]
    depth_bias: f32,
    depth_gradient: vec2f, // Приращение NDC-глубины плоскости за тексель.
    gradient_error: f32,
    grazing: CsmGrazing,
    tile_min: vec2i,
    tile_max: vec2i,
}

struct CsmTap {
    visibility: f32,
    blocker_gap: f32, // NDC
}

fn csm_grazing_threshold(grazing: CsmGrazing, delta: f32, error: f32) -> f32 {
    let scale = grazing.legacy_scale;
    let capped = delta - error;
    let legacy = delta * scale - error * scale * scale;
    // A more aggressive comparison must not start shadowing the receiver's
    // own plane. Undo normal offset along its exact slope to find the original
    // plane's depth at this tap, even for wide PCSS.
    let coplanar_limit = min(0.0, fma(delta, grazing.exact_scale, grazing.offset_budget));
    return min(capped, max(legacy, coplanar_limit));
}

fn csm_sample(atlas: texture_depth_2d, r: CsmReceiver, pixel: vec2i) -> CsmTap {
    let p = clamp(pixel, r.tile_min, r.tile_max);
    let stored = textureLoad(atlas, p, 0);
    let step = vec2f(p) - r.pixel;
    let delta = dot(r.depth_gradient, step);
    let plane_gap = (r.depth + delta) - stored;
    let error = r.gradient_error * (abs(step.x) + abs(step.y));
    var shadowed = plane_gap > r.depth_bias + error;
    if r.grazing.legacy_scale > 1.0 {
        let correction = csm_grazing_threshold(r.grazing, delta, error);
        shadowed = (r.depth - stored) + correction > r.depth_bias;
    }
    if (stored >= 1.0 || !shadowed) {
        return CsmTap(1.0, 0.0);
    }
    // Касательная нужна для сравнения. Её экстраполяция за приёмник
    // не должна увеличивать физическое расстояние до блокера и ширину полутени.
    return CsmTap(0.0, min(max(plane_gap, 0.0), max(r.depth - stored, 0.0)));
}

// PCF: интерполируем четыре результата сравнения. Усреднение самих глубин
// создало бы фиктивную поверхность между кастером и пустым текселем.
fn csm_pcf(atlas: texture_depth_2d, r: CsmReceiver, pixel: vec2f) -> f32 {
    let base = vec2i(floor(pixel));
    let f = fract(pixel);
    let a = csm_sample(atlas, r, base).visibility;
    let b = csm_sample(atlas, r, base + vec2i(1, 0)).visibility;
    let c = csm_sample(atlas, r, base + vec2i(0, 1)).visibility;
    let d = csm_sample(atlas, r, base + vec2i(1, 1)).visibility;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

fn csm_disk_point(i: u32, count: u32, angle: f32) -> vec2f {
    let golden_angle = 2.399963;
    let theta = angle + f32(i) * golden_angle;
    return vec2f(cos(theta), sin(theta)) * sqrt((f32(i) + 0.5) / f32(count));
}

// Visibility, receiver-to-blocker separation (metres; -1 = no estimate),
// and physical penumbra radius (metres before screen projection).
struct CsmVisibility {
    visibility: f32,
    blocker_gap: f32,
    penumbra: f32,
}

fn csm_sample_cascade_info(
    atlas: texture_depth_2d, world: vec3f, normal: vec3f, k: u32, seed: f32, softness: f32,
) -> CsmVisibility {
    let vp = frame.csm[k];
    let tile = frame.shadow_extra.w;
    let radius = frame.csm_radii[k];
    let texel_world = 2.0 * radius / tile;
    let n = normal / max(length(normal), 1e-6);
    let sun = normalize(frame.sun_dir.xyz);
    let nl = dot(n, sun);
    // Смещаемся по нормали освещённой стороны. На тонкой карточке это
    // приподнимает пробу к свету с обеих сторон. На выпуклом теле выборка
    // теневой стороны остаётся внутри силуэта даже при скользящем свете.
    let facing_n = select(-n, n, nl >= 0.0);
    let has_plane = dot(n, n) > 0.0;
    let offset_n = select(sun, facing_n, has_plane);
    let shifted = world + offset_n * (texel_world * frame.shadow_extra.x);
    let clip = vp * vec4f(shifted, 1.0);
    if (any(abs(clip.xy) > vec2f(1.0)) || clip.z < 0.0 || clip.z > 1.0) {
        return CsmVisibility(1.0, -1.0, 0.0);
    }

    // Длина всей строки Z ортографической VP даёт NDC-глубину на метр
    // при любом повороте солнца, включая направления с нулевой мировой Z.
    let depth_per_meter = length(vec3f(vp[0].z, vp[1].z, vp[2].z));
    let depth_per_texel = texel_world * depth_per_meter;
    let light_xy = (vp * vec4f(facing_n, 0.0)).xy * radius;
    let abs_nl = abs(nl);
    let cos_legacy = max(abs_nl, CSM_LEGACY_PLANE_COS);
    let cos_theta = select(cos_legacy, max(abs_nl, CSM_GRAZING_COS), has_plane);
    // Keep the reciprocal finite at exact tangency. The budget limits any
    // increase over the legacy threshold to the depth of the receiver plane.
    let inv_exact = 1.0 / max(abs_nl, 1e-4);
    let grazing = CsmGrazing(cos_theta / cos_legacy, cos_theta * inv_exact,
                             frame.shadow_extra.x * depth_per_texel * inv_exact);
    let gradient = vec2f(light_xy.x, -light_xy.y) * depth_per_texel / cos_theta;
    // Наклон равен tan(theta): погрешность направления при декодировании
    // нормали увеличивается в 1/cos²(theta) раз и растёт с расстоянием до тапа.
    let normal_precision = select(2.0 / 255.0, 2.0 / 1023.0, frame.normals.x > 0.5);
    let gradient_error = normal_precision * depth_per_texel / (cos_theta * cos_theta);
    let tile_min = vec2i(cascade_tile(k) * (2.0 * tile));
    let uv = vec2f(0.5 + 0.5 * clip.x, 0.5 - 0.5 * clip.y);
    let pixel = vec2f(tile_min) + uv * tile - vec2f(0.5);
    let r = CsmReceiver(pixel, clip.z, max(frame.shadow_extra.y * depth_per_texel, 2e-7),
                        gradient, gradient_error, grazing, tile_min, tile_min + vec2i(i32(tile) - 1));
    let hard = csm_pcf(atlas, r, pixel);
    if (softness <= 0.0) {
        let gap = csm_sample(atlas, r, vec2i(floor(pixel + vec2f(0.5)))).blocker_gap;
        return CsmVisibility(hard, select(-1.0, gap / max(depth_per_meter, 1e-10), gap > 0.0), 0.0);
    }

    // В ортопроекции радиус полутени в текселях = зазор в метрах × tan(угла) / размер текселя.
    let texels_per_gap = softness / max(depth_per_texel, 1e-10);
    let max_radius = 0.05 * tile;
    let search_radius = min(clip.z * texels_per_gap, max_radius);
    if (search_radius < 0.5) {
        let gap = csm_sample(atlas, r, vec2i(floor(pixel + vec2f(0.5)))).blocker_gap;
        let gap_m = gap / max(depth_per_meter, 1e-10);
        return CsmVisibility(hard, select(-1.0, gap_m, gap > 0.0), gap_m * softness);
    }
    const SEARCH_TAPS = 8u;
    var gap_sum = csm_sample(atlas, r, vec2i(floor(pixel + vec2f(0.5)))).blocker_gap;
    var blockers = select(0.0, 1.0, gap_sum > 0.0);
    for (var i = 0u; i < SEARCH_TAPS; i++) {
        let p = pixel + csm_disk_point(i, SEARCH_TAPS, 0.0) * search_radius;
        let gap = csm_sample(atlas, r, vec2i(floor(p + vec2f(0.5)))).blocker_gap;
        gap_sum += gap;
        blockers += select(0.0, 1.0, gap > 0.0);
    }
    if (blockers == 0.0) {
        return CsmVisibility(hard, -1.0, 0.0);
    }
    let gap_m = gap_sum / blockers / max(depth_per_meter, 1e-10);
    let penumbra = min((gap_sum / blockers) * texels_per_gap, max_radius);
    if (penumbra < 0.5) {
        return CsmVisibility(hard, gap_m, gap_m * softness);
    }

    const FILTER_TAPS = 12u;
    let angle = seed * 6.2831853;
    var visibility = 0.0;
    for (var i = 0u; i < FILTER_TAPS; i++) {
        let p = pixel + csm_disk_point(i, FILTER_TAPS, angle) * penumbra;
        visibility += csm_pcf(atlas, r, p);
    }
    return CsmVisibility(visibility / f32(FILTER_TAPS), gap_m, gap_m * softness);
}

fn csm_sample_cascade(
    atlas: texture_depth_2d, world: vec3f, normal: vec3f, k: u32, seed: f32, softness: f32,
) -> f32 {
    return csm_sample_cascade_info(atlas, world, normal, k, seed, softness).visibility;
}

// The fit in csm.rs includes this overlap in the next cascade.
const CSM_BLEND_START: f32 = 0.85;

fn csm_visibility_info(atlas: texture_depth_2d, world: vec3f, normal: vec3f, jitter: vec2f) -> CsmVisibility {
    let view_dist = -(frame.view * vec4f(world, 1.0)).z;
    let k = cascade_index(view_dist);
    let near_k = cascade_split_near(k);
    let far_k = cascade_split_far(k);
    if (view_dist < near_k || view_dist > far_k) {
        return CsmVisibility(1.0, -1.0, 0.0);
    }
    let seed = hash12(vec2f(dot(world, vec3f(0.9873, 0.1618, 0.5492)),
                            dot(world, vec3f(0.3998, 0.8341, 0.2743))) + jitter);
    let softness = select(0.0, frame.shadow_params.z, frame.shadow_extra.z >= 0.5);
    var result = csm_sample_cascade_info(atlas, world, normal, k, seed, softness);
    let blend_start = mix(near_k, far_k, CSM_BLEND_START);
    if (k + 1u < u32(frame.shadow_params.x) && view_dist > blend_start && far_k > blend_start) {
        let next = csm_sample_cascade_info(atlas, world, normal, k + 1u, seed, softness);
        let t = smoothstep(blend_start, far_k, view_dist);
        result.visibility = mix(result.visibility, next.visibility, t);
        result.penumbra = mix(result.penumbra, next.penumbra, t);
        if (result.blocker_gap >= 0.0 && next.blocker_gap >= 0.0) {
            result.blocker_gap = mix(result.blocker_gap, next.blocker_gap, t);
        } else if (next.blocker_gap >= 0.0) {
            result.blocker_gap = next.blocker_gap;
        }
    }
    let max_d = frame.shadow_params.y;
    if (max_d > 0.0 && max_d < frame.misc.y) {
        let fade = smoothstep(0.85 * max_d, max_d, view_dist);
        result.visibility = mix(result.visibility, 1.0, fade);
        result.penumbra *= 1.0 - fade;
    }
    return result;
}

fn csm_visibility(atlas: texture_depth_2d, world: vec3f, normal: vec3f, jitter: vec2f) -> f32 {
    return csm_visibility_info(atlas, world, normal, jitter).visibility;
}
