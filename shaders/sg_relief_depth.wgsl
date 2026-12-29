struct ReliefColorDepth {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32,
}

struct ReliefPoint {
    delta: vec3f,
    depth: f32,
}

// Offset is a metric displacement *along the incident view ray*, not NDC Z.
// Positive means deeper. The projection in this view may be jittered, oblique,
// perspective or orthographic. For zero displacement retain the exact raster Z.
fn relief_point(world: vec3f, raster_clip: vec4f, raster_z: f32, metres: f32) -> ReliefPoint {
    var p = ReliefPoint(vec3f(0.0), raster_z);
    if (!(abs(metres) > 0.0 && abs(metres) < 1e20)) { return p; }
    let direction = -sg_surface_to_eye(world);
    let len2 = dot(direction, direction);
    if (!(len2 > 1e-12)) { return p; }
    p.delta = direction * (metres * inverseSqrt(len2));
    let c = raster_clip + frame.view_proj * vec4f(p.delta, 0.0);
    if (!(c.w > 1e-7 && c.z >= 0.0 && c.z <= c.w)) { discard; }
    p.depth = c.z / c.w;
    return p;
}

// The same material point, rather than a second ray march from the old eye.
// normal_mat is CPU inverse-transpose(model); w=0 excludes translation.
// The interpolated original clip values already contain the previous vertex pose.
fn relief_previous_clip(original: vec4f, p: ReliefPoint, object: Object) -> vec4f {
    let local_delta = (transpose(object.normal_mat) * vec4f(p.delta, 0.0)).xyz;
    return original + frame.prev_view_proj * object.prev_model * vec4f(local_delta, 0.0);
}

// A mismatching previous local position means skin, morph, authored deformation,
// or invalid geometry history. No previous tangent frame is available here;
// reject temporal reuse rather than providing a velocity for the wrong point.
// 65504 is finite and exactly representable in RG16F, and reprojects off-screen.
fn relief_previous_ndc(world_local: vec3f, prev_clip: vec4f, p: ReliefPoint, object: Object, now_ndc: vec2f) -> vec2f {
    if (all(p.delta == vec3f(0.0)) && prev_clip.w > 1e-7) { return prev_clip.xy / prev_clip.w; }
    let rigid_prev = frame.prev_view_proj * object.prev_model * vec4f(world_local, 1.0);
    let valid_rigid = all(abs(rigid_prev - prev_clip) <= vec4f(0.00005 * max(abs(prev_clip.w), 1.0)));
    let c = relief_previous_clip(prev_clip, p, object);
    if (!valid_rigid || object.params5.z < -1.5 || !(c.w > 1e-7)) { return now_ndc - vec2f(65504.0); }
    return c.xy / c.w;
}

// scene_z is sampled once outside the common Forward impl (planar probes pass
// clear depth instead and therefore do not need a main-view depth binding).
fn relief_fade(scene_z: f32, surface_z: f32, metres: f32) -> f32 {
    if (!(metres > 0.0) || scene_z >= 1.0) { return 1.0; }
    return clamp((linear_depth(scene_z) - linear_depth(surface_z)) / metres, 0.0, 1.0);
}
