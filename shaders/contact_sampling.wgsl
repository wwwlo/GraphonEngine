// Shared screen/RT finite emitter sample and packed visibility/distance ABI.
// The same representative pixel, light slot and frame number yield the same ray.
fn contact_pack_sample(visibility: f32, distance: f32) -> u32 {
    let v = u32(round(clamp(visibility, 0.0, 1.0) * 255.0));
    let hit = pack2x16float(vec2f(clamp(distance, 0.0, 65504.0), 0.0)) & 65535u;
    return v | (hit << 16u);
}

fn contact_hit_distance(entry: u32) -> f32 {
    // Bit 31 is a raw producer-only extra-ray request; distances are positive.
    return unpack2x16float((entry >> 16u) & 32767u).x;
}

fn contact_sun_angle() -> f32 {
    return select(0.0, max(frame.shadow_params.z, 0.0), frame.shadow_extra.z >= 0.5);
}

fn contact_local_angle(radius: f32, distance: f32) -> f32 {
    return clamp(radius / max(distance, 1e-4), 0.0, 0.35);
}

fn contact_sample_direction(center: vec3f, pixel: vec2i, id: u32, angle: f32) -> vec3f {
    if angle <= 0.0 { return center; }
    let seed = vec2f(pixel) + frame.shadows.y * vec2f(0.75487766, 0.56984029)
        + f32(id) * vec2f(37.17, 91.73);
    let r = sqrt(hash12(seed)) * min(angle, 0.35);
    let theta = hash12(seed + vec2f(17.31, 31.97)) * 6.2831853;
    let up = select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(center.y) > 0.95);
    let t = normalize(cross(up, center));
    let b = cross(center, t);
    return normalize(center + r * (t * cos(theta) + b * sin(theta)));
}
