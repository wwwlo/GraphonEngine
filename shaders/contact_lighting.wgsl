// Built-in deferred and opaque forward; captures bind an invalid-light dummy.
#import "shading.wgsl"
@group(1) @binding(17) var local_contact_mask: texture_2d<u32>;
@group(1) @binding(19) var local_shadow_mask: texture_2d<u32>;

// Only use a filtered screen mask on the represented opaque receiver.
// Transparent/mirror/capture or disoccluded edges fall back to atlas PCF.
fn local_atlas_visibility(uv: vec2f, world: vec3f, n: vec3f, pl: PointLight) -> f32 {
    let slot = (u32(max(pl.cone.z, 1.0)) - 1u) / 6u;
    if pl.cone.z >= 0.5 && frame.shadows.x >= 0.5 && slot < 6u {
        let dims = vec2i(textureDimensions(local_shadow_mask));
        let clip = frame.view_proj * vec4f(world, 1.0);
        if clip.w > 1e-5 {
            let z = clip.z / clip.w;
            let location = uv * vec2f(dims) - 0.5;
            let base = vec2i(floor(location));
            var best = -1.0;
            var result = 1.0;
            for (var y = 0; y <= 1; y++) {
                for (var x = 0; x <= 1; x++) {
                    let p = base + vec2i(x, y);
                    if any(p < vec2i(0)) || any(p >= dims) { continue; }
                    let packed = textureLoad(local_shadow_mask, p, 0);
                    if ((packed.y >> (16u + slot)) & 1u) == 0u { continue; }
                    let old_d = bitcast<f32>(packed.z);
                    if !(old_d >= 0.0 && old_d < 1.0 && z >= 0.0 && z < 1.0) { continue; }
                    let depth_error = abs(linear_depth(old_d) - linear_depth(z));
                    let tolerance = max(0.015, linear_depth(z) * 0.0075);
                    let agreement = dot(n, oct_decode(unpack2x16unorm(packed.w)));
                    if depth_error > tolerance || agreement < 0.9 { continue; }
                    let offset = abs(vec2f(p) - location);
                    let score = (1.0 - offset.x) * (1.0 - offset.y) * agreement
                        * (1.0 - 0.5 * depth_error / tolerance);
                    if score > best {
                        best = score;
                        let word = select(packed.x, packed.y, slot >= 4u);
                        result = f32((word >> ((slot % 4u) * 8u)) & 255u) / 255.0;
                    }
                }
            }
            if best >= 0.0 { return result; }
        }
    }
    return point_shadow_factor(world, n, pl, point_atlas, point_cmp);
}

fn load_contact_local(uv: vec2f) -> vec4u {
    let dims = vec2i(textureDimensions(local_contact_mask));
    let pix = clamp(vec2i(uv * vec2f(dims)), vec2i(0), dims - vec2i(1));
    return textureLoad(local_contact_mask, pix, 0);
}

fn contact_local_visibility(entries: vec4u, id: u32) -> f32 {
    for (var i = 0u; i < 4u; i += 1u) {
        if ((entries[i] >> 8u) == id + 1u) {
            return f32(entries[i] & 255u) / 255.0;
        }
    }
    return 1.0;
}

fn clustered_contact_points(
    screen_uv: vec2f, dist_frag: f32,
    world: vec3f, n: vec3f, v: vec3f,
    f0: vec3f, rough: f32, albedo: vec3f, metal: f32, trans: f32,
) -> vec3f {
    let nd = clamp((dist_frag - frame.misc.x) / (frame.misc.y - frame.misc.x), 0.0, 0.9999);
    let slice = i32(nd * 16.0);
    let cx = min(i32(screen_uv.x * 16.0), 15);
    let cy = min(i32(screen_uv.y * 16.0), 15);
    let cluster = u32((slice * 16 + cy) * 16 + cx) * CLUSTER_STRIDE;
    let n_lights = light_clusters[cluster];

    let entries = load_contact_local(screen_uv);
    var result = vec3f(0.0);
    for (var j = 0u; j < n_lights; j++) {
        let id = light_clusters[cluster + 1u + j];
        let pl = point_lights[id];
        let to_light = pl.pos_radius.xyz - world;
        let dist = length(to_light);
        let r = pl.pos_radius.w;
        if (dist < r && dist > 1e-5) {
            let l = to_light / dist;
            // Тени точечных (38d): атлас граней, линейная глубина.
            let shadow = min(local_atlas_visibility(screen_uv, world, n, pl), contact_local_visibility(entries, id));
            // Backlight точечных (SG-T2) слагаемым того же накопления —
            // импортер свободных графов держит одно += на if; view-формула
            // та же, что у солнца (нормали листвы «вверх»).
            //
            // ВАЖНО: SSS не делает второй point-shadow sample с n=0.
            // Нулевой normal-offset возвращал self-shadow acne на гладких
            // кривых поверхностях: PCF превращал его в концентрические
            // «отпечатки пальцев». Переиспользуем уже вычисленный shadow —
            // он имеет normal-offset, тот же bias/PCF и сохраняет окклюзию
            // чужой геометрией без отдельного нестабильного запроса.
            let back = pow(saturate(dot(v, -l)), 2.0);
            // Тот же ворот от двойного счёта, что у солнца выше.
            let back_gate = 1.0 - saturate(dot(n, l));
            result += shade(n, l, v, f0, rough, albedo, metal) * pl.color.rgb
                * point_light_falloff(dist, r) * spot_factor(pl, l) * shadow
                + albedo * saturate(trans) * back * back_gate * pl.color.rgb
                    * point_light_falloff(dist, r) * spot_factor(pl, l)
                    * shadow * SSS_GAIN;
        }
    }
    return result;
}
