// Surface fragment helper. All rays use the logical Texture2D descriptor;
// authoring graphs need no custom code or extra bindings. Selected height is bright
// towards the viewer. Layer depth increases from the top (0) to the base (1).
struct SgSpomHit {
    uv: vec2f,          // Original mesh chart, not the height sampler's ST.
    depth: f32,         // Normalized layer at the first contact.
    ray_offset: f32,    // Signed metres away from the tracing eye.
    coverage: f32,      // Material coverage, not an opacity or lighting factor.
    visibility: f32,    // Self-occlusion of the supplied direct light only.
}

fn sg_spom_finite4(v: vec4f) -> bool {
    return all((bitcast<vec4u>(v) & vec4u(0x7f800000u)) != vec4u(0x7f800000u));
}

fn sg_spom_unit(v: vec3f) -> vec3f {
    let m = max(max(abs(v.x), abs(v.y)), abs(v.z));
    if !(m > 0.0) || !sg_spom_finite4(vec4f(v, 0.0)) { return vec3f(0.0); }
    return normalize(v / m);
}

fn sg_spom_outside(uv: vec2f, rect: vec4f) -> bool {
    return any(uv < rect.xy) || any(uv > rect.zw);
}

// Explicit derivatives from the UNMARCHED sample UV, including its ST. All
// taps share the footprint even in varying loops and after the silhouette test.
fn sg_spom_depth_at(h: SgTexture2DRef, sm: sampler, p: vec2f, dx: vec2f, dy: vec2f, channel: u32) -> f32 {
    if !sg_spom_finite4(vec4f(p,0.0,0.0)) { return -1.0; }
    let r = sg_resource_sample_grad(h, sm, p, dx, dy)[channel];
    return select(-1.0, 1.0 - clamp(r, 0.0, 1.0), sg_spom_finite4(vec4f(r)));
}

// relief = thickness (world metres), reference depth, grazing guard, shadow strength.
// steps = min/max coarse layers, binary refinement steps, shadow sample budget.
// edge = enable chart clip, curvature threshold (1/m), grazing cosine, erosion strength.
fn sg_spom_trace(h: SgTexture2DRef, sm: sampler, uv: vec2f, st: vec4f,
                 world: vec3f, geom_n: vec3f, to_eye: vec3f, to_light: vec3f,
                 relief: vec4f, steps: vec4f, clip_rect: vec4f, edge: vec4f, height_channel: f32) -> SgSpomHit {
    let n = sg_spom_unit(geom_n);
    let p_x = dpdx(world);
    let p_y = dpdy(world);
    let n_x = dpdx(n);
    let n_y = dpdy(n);
    let uv_x = dpdx(uv);
    let uv_y = dpdy(uv);
    let sample_uv = uv * st.xy + st.zw;
    let dx = dpdx(sample_uv);
    let dy = dpdy(sample_uv);

    let ref_depth = select(0.5, clamp(relief.y, 0.0, 1.0), sg_spom_finite4(vec4f(relief.y)));
    let base_uv = select(vec2f(0.0), uv, sg_spom_finite4(vec4f(uv, 0.0, 0.0)));
    let flat = SgSpomHit(base_uv, ref_depth, 0.0, 1.0, 1.0);
    if !sg_spom_finite4(relief) || !sg_spom_finite4(steps) || !sg_spom_finite4(edge)
        || !sg_spom_finite4(clip_rect) || !sg_spom_finite4(st) || !sg_spom_finite4(vec4f(height_channel))
        || !sg_spom_finite4(vec4f(sample_uv, uv)) || !sg_spom_finite4(vec4f(dx,dy))
        || !(relief.x > 0.0) || !sg_resource_valid_2d(h) { return flat; }

    let v = sg_spom_unit(to_eye);
    let vz = clamp(dot(v, n), 0.0, 1.0);
    if !(vz > 0.0) { return flat; }
    // Dual basis of the rasterized patch, not a pair of unit tangents: it
    // maps one metre along any direction to mesh UV units. Nonuniform mesh
    // scales, rotated charts and mirrored islands need no special-case flip.
    let pixel = max(length(p_x), length(p_y));
    if !(pixel > 1e-12) || !sg_spom_finite4(vec4f(pixel)) { return flat; }
    let px = p_x / pixel;
    let py = p_y / pixel;
    let area = cross(px, py);
    let area2 = dot(area, area);
    let uv_area = uv_x.x * uv_y.y - uv_x.y * uv_y.x;
    if !(area2 > 1e-12 * dot(px,px) * dot(py,py))
        || !(abs(uv_area) > 1e-6 * length(uv_x) * length(uv_y)) { return flat; }
    let dual_x = (cross(py, area) / area2) / pixel;
    let dual_y = (cross(area, px) / area2) / pixel;
    let grad_u = uv_x.x * dual_x + uv_y.x * dual_y;
    let grad_v = uv_x.y * dual_x + uv_y.y * dual_y;
    let min_cos = clamp(relief.z, 0.01, 1.0);
    let ray_length = relief.x / max(vz, min_cos);
    let v_tangent = v - n * vz;
    let span = vec2f(dot(v_tangent,grad_u), dot(v_tangent,grad_v)) * ray_length;
    let top = uv + ref_depth * span;
    if !sg_spom_finite4(vec4f(top,span)) || !sg_spom_finite4(vec4f(ray_length)) {
        return flat;
    }

    let min_layers = clamp(round(steps.x), 1.0, 64.0);
    let max_layers = clamp(round(steps.y), min_layers, 64.0);
    let count = u32(ceil(mix(max_layers, min_layers, vz)));
    let refinements = u32(clamp(round(steps.z), 0.0, 8.0));
    var upper = 0.0; // First point known to be at/under the surface.
    var lower = 0.0; // Last point known to be above it (unless top hit).
    // Color textures decode RGB as sRGB; A remains linear (e.g. packed Albedo+Height).
    // Use a linear/data view for standalone height in R/G/B.
    let channel = u32(clamp(round(height_channel), 0.0, 3.0));
    let first = sg_spom_depth_at(h, sm, top * st.xy + st.zw, dx, dy, channel);
    if first < 0.0 { return flat; }
    var lower_gap = first;
    var upper_gap = 0.0;
    if first > 0.0 {
        for (var i = 1u; i <= count; i++) {
            upper = f32(i) / f32(count);
            let d = sg_spom_depth_at(h, sm, (top - span * upper) * st.xy + st.zw, dx, dy, channel);
            if d < 0.0 { return flat; }
            if d <= upper { upper_gap = upper - d; break; }
            lower = upper;
            lower_gap = d - lower;
        }
        for (var j = 0u; j < refinements; j++) {
            let mid = 0.5 * (lower + upper);
            let d = sg_spom_depth_at(h, sm, (top - span * mid) * st.xy + st.zw, dx, dy, channel);
            if d < 0.0 { return flat; }
            if d <= mid { upper = mid; upper_gap = mid - d; }
            else { lower = mid; lower_gap = d - mid; }
        }
    }
    // Secant inside the bracket is exact on constant and linear height ramps.
    let depth = mix(lower, upper, lower_gap / max(lower_gap + upper_gap, 1e-12));
    let hit_uv = uv + (ref_depth - depth) * span;
    var hit = SgSpomHit(hit_uv, depth, (depth - ref_depth) * ray_length, 1.0, 1.0);
    let bounded_chart = edge.x >= 0.5;
    if bounded_chart && sg_spom_outside(hit_uv, clip_rect) {
        hit.coverage = 0.0;
        return hit;
    }

    // Erode only a curved, grazing geometric surface. Bump/normal maps and
    // tiled sampler boundaries never masquerade as a physical silhouette.
    let curvature = max(length(n_x), length(n_y)) / pixel;
    let grazing = clamp(edge.z, 0.0, 1.0);
    let gate = max(edge.y, 0.0);
    if edge.w > 0.0 && grazing > vz && curvature > gate {
        let curvature_weight = smoothstep(gate, gate + max(gate, 1e-5), curvature);
        let horizon = 1.0 - vz / grazing;
        let min_height = clamp(edge.w * horizon * horizon * curvature_weight, 0.0, 1.0);
        if (1.0 - depth) < min_height { hit.coverage = 0.0; return hit; }
    }

    let strength = clamp(relief.w, 0.0, 1.0);
    let shadow_max = u32(clamp(round(steps.w), 0.0, 64.0));
    let light = sg_spom_unit(to_light);
    let lz = clamp(dot(light,n), 0.0, 1.0);
    if strength <= 0.0 || shadow_max == 0u || depth <= 0.0 || lz <= 0.0 { return hit; }
    let light_tangent = light - n * lz;
    // At grazing view the simulated relief was compressed by the guard;
    // trace the light against that same effective thickness, not the nominal one.
    let effective_thickness = ray_length * vz;
    let light_len = effective_thickness / max(lz, min_cos);
    let shadow_span = light_len * depth *
        vec2f(dot(light_tangent, grad_u), dot(light_tangent, grad_v));
    if !sg_spom_finite4(vec4f(shadow_span, 0.0, 0.0)) { return hit; }
    // No heightfield can hide a point directly below its own zenith.
    if all(shadow_span == vec2f(0.0)) { return hit; }
    let shadow_min = max(1.0, f32(shadow_max) * 0.5);
    let samples = u32(ceil(mix(f32(shadow_max), shadow_min, lz)));
    let bias = max(0.0005, (upper - lower) * (1.0 + (1.0 - lz)));
    for (var k = 1u; k <= samples; k++) {
        let portion = f32(k) / f32(samples);
        let q = hit_uv + shadow_span * portion;
        if bounded_chart && sg_spom_outside(q, clip_rect) { break; }
        let d = sg_spom_depth_at(h, sm, q * st.xy + st.zw, dx, dy, channel);
        if d < 0.0 { break; }
        if d + bias < depth * (1.0 - portion) {
            hit.visibility = 1.0 - strength;
            break;
        }
    }
    return hit;
}
