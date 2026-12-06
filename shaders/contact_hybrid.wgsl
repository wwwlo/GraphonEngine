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
