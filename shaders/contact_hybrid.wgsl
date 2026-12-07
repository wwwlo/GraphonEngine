// Shared triangle RT on the exact same stochastic screen-space miss ray.
#import "contact_sampling.wgsl"
fn contact_rt_miss(p: vec3f, n: vec3f, l: vec3f, max_length: f32, strength: f32) -> u32 {
    if (!rt_enabled()) { return 255u; }
    let bias = max(contact_params.tuning.x, 0.001);
    let direction = normalize((frame.inv_view * vec4f(l, 0.0)).xyz);
    let normal = normalize((frame.inv_view * vec4f(n, 0.0)).xyz);
    let world = (frame.inv_view * vec4f(p, 1.0)).xyz;
    let origin = world + normal * bias + direction * max(bias * 0.5, 0.001);
    let limit = max_length - max(bias * 0.5, 0.001);
    if (limit <= RT_MIN_T) { return 255u; }
    let ray = rt_ray(origin, direction, limit, RT_SHADOW_MASK);
    let far = contact_params.trace.z;
    let distance_fade = 1.0 - smoothstep(far * 0.8, far, -p.z);
    if contact_params.source.y > 0.5 {
        // Both software and hardware triangle paths use the same closest
        // hit contract, including caster/material filtering.
        let hit = trace_closest(ray);
        if !(hit.t > 0.0) { return 255u; }
        let fade = 1.0 - smoothstep(max_length * 0.75, max_length, hit.t);
        return contact_pack_sample(1.0 - strength * distance_fade * fade, hit.t);
    }
    if (!trace_any(ray)) { return 255u; }
    return contact_pack_sample(1.0 - strength * distance_fade, 0.0);
}

// One invocation per compacted miss.
@compute @workgroup_size(64)
fn cs_contact_rt_trace(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= atomicLoad(&queue_control[0])) { return; }
    let entry = queue_rays[gid.x];
    let slot = entry % 5u;
    let index = entry / 5u;
    let raw = textureDimensions(queue_sun);
    let pixel = vec2u(index % raw.x, index / raw.x);
    let dims = textureDimensions(queue_depth);
    let raw_uv = (vec2f(pixel) + 0.5) / vec2f(raw);
    let receiver = min(vec2u(raw_uv * vec2f(dims)), dims - vec2u(1));
    let depth = textureLoad(queue_depth, vec2i(receiver), 0);
    let uv = (vec2f(receiver) + 0.5) / vec2f(dims);
    let p = view_pos(uv, depth);
    let n = g1_normal_world(textureLoad(queue_normal, vec2i(receiver), 0));
    let normal = normalize((frame.view * vec4f(n, 0.0)).xyz);
    var direction = normalize((frame.view * vec4f(frame.sun_dir.xyz, 0.0)).xyz);
    var max_length = contact_params.trace.y;
    var strength = contact_params.tuning.y;
    var light_id = 0u;
    var angular_radius = contact_sun_angle();
    var primary = textureLoad(queue_sun, vec2i(pixel), 0).r;
    var miss = (primary & 65535u) == 256u;
    if (slot != 0u) {
        let packed = textureLoad(queue_local, vec2i(pixel), 0)[slot - 1u];
        primary = packed;
        miss = (packed & 32768u) != 0u;
        light_id = (packed & 0x7f00u) >> 8u;
        let pl = point_lights[light_id - 1u];
        let to_light = pl.pos_radius.xyz - world_pos(uv, depth);
        let dist = length(to_light);
        direction = normalize((frame.view * vec4f(to_light / max(dist, 1e-5), 0.0)).xyz);
        max_length = min(max_length * pl.cone.w, max(dist - contact_params.tuning.x, 0.0));
        strength *= pl.color.w;
        angular_radius = contact_local_angle(contact_params.source.x, dist);
    }
    let center = direction;
    if contact_params.source.y > 0.5 {
        direction = contact_sample_direction(center, vec2i(receiver), light_id, angular_radius);
    }
    var packed = primary & 0x7fff00ffu;
    if miss { packed = contact_rt_miss(p, normal, direction, max_length, strength); }
    if (primary & 0x80000000u) != 0u && rt_enabled() {
        var sum = f32(packed & 255u) / 255.0;
        var gap = contact_hit_distance(packed);
        var hits = select(0.0, 1.0, gap > 0.0);
        for (var sample_index = 1u; sample_index < 3u; sample_index++) {
            let ray = contact_sample_direction(center, vec2i(receiver), light_id + sample_index * 64u, angular_radius);
            let value = contact_rt_miss(p, normal, ray, max_length, strength);
            let distance = contact_hit_distance(value);
            sum += f32(value & 255u) / 255.0;
            gap += distance;
            hits += select(0.0, 1.0, distance > 0.0);
        }
        packed = contact_pack_sample(sum / 3.0, gap / max(hits, 1.0));
    }
    textureStore(queue_visibility, vec2i(pixel), i32(slot), vec4u(packed));
}
