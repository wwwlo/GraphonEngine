// Shared triangle RT any-hit, on screen-space misses only.
fn contact_rt_miss(p: vec3f, n: vec3f, l: vec3f, max_length: f32, strength: f32) -> f32 {
    if (!rt_enabled()) { return 1.0; }
    let bias = max(contact_params.tuning.x, 0.001);
    let direction = normalize((frame.inv_view * vec4f(l, 0.0)).xyz);
    let normal = normalize((frame.inv_view * vec4f(n, 0.0)).xyz);
    let world = (frame.inv_view * vec4f(p, 1.0)).xyz;
    let origin = world + normal * bias + direction * max(bias * 0.5, 0.001);
    let limit = max_length - max(bias * 0.5, 0.001);
    if (limit <= RT_MIN_T) { return 1.0; }
    let ray = rt_ray(origin, direction, limit, RT_SHADOW_MASK);
    if (!trace_any(ray)) { return 1.0; }
    let far = contact_params.trace.z;
    let distance_fade = 1.0 - smoothstep(far * 0.8, far, -p.z);
    return 1.0 - strength * distance_fade;
}

// One invocation per compacted miss. Reconstruct the original ray using the
// same representative texel and packed light ID as the screen pass.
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
    if (slot != 0u) {
        let packed = textureLoad(queue_local, vec2i(pixel), 0)[slot - 1u];
        let pl = point_lights[((packed & 0x7f00u) >> 8u) - 1u];
        let to_light = pl.pos_radius.xyz - world_pos(uv, depth);
        let dist = length(to_light);
        direction = normalize((frame.view * vec4f(to_light / max(dist, 1e-5), 0.0)).xyz);
        max_length = min(max_length * pl.cone.w, max(dist - contact_params.tuning.x, 0.0));
        strength *= pl.color.w;
    }
    let vis = contact_rt_miss(p, normal, direction, max_length, strength);
    textureStore(queue_visibility, vec2i(pixel), i32(slot), vec4u(u32(round(clamp(vis, 0.0, 1.0) * 255.0))));
}
