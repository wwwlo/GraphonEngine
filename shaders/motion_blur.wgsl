// Screen-space motion reconstruction. Input vectors are signed *NDC deltas*.
// Geometry already contains the alpha-composited velocity. Do not mix it twice.
struct MotionParams {
    sky_reproject: mat4x4f,
    jitter: vec4f, // current xy; current minus last accepted xy
    lens: vec4f,   // shutter/frame, maximum full trail (internal px), tap limit, perspective
    depth: vec4f,  // near, far, reserved
}
@group(0) @binding(0) var<uniform> p: MotionParams;
@group(0) @binding(1) var v_tex: texture_2d<f32>;
@group(0) @binding(2) var opaque: texture_depth_2d;
@group(0) @binding(3) var moments: texture_2d<f32>;
@group(0) @binding(4) var merged: texture_depth_2d;
@group(0) @binding(5) var color: texture_2d<f32>;
@group(0) @binding(6) var<storage, read_write> tile_out: array<vec2f>;
@group(0) @binding(7) var<storage, read> tile_in: array<vec2f>;

fn motion_px(at: vec2i, dims: vec2u) -> vec2f {
    var ndc = textureLoad(v_tex, at, 0).xy;
    if (textureLoad(opaque, at, 0) >= 1.0) {
        let cur = (vec2f(at) + 0.5) / vec2f(dims) * vec2f(2, -2) + vec2f(-1, 1);
        // Infinite sky: previous camera translation must not cause sky motion.
        var sky_motion = p.jitter.zw;
        if (p.lens.w > 0.5) {
            let prev = p.sky_reproject * vec4f(cur - p.jitter.xy, 1, 1);
            if (prev.w > 1e-5) { sky_motion = cur - prev.xy / prev.w; }
        }
        let m = textureLoad(moments, at, 0);
        ndc = sky_motion * (1.0 - clamp(m.a, 0.0, 1.0)) + m.xy;
    }
    // A relief fragment without a valid previous surface transform uses the
    // reserved finite RG16F sentinel. Reject history, but never streak it.
    if (all(ndc == vec2f(65504.0))) { return vec2f(0.0); }
    let raw = (ndc - p.jitter.zw) * vec2f(dims) * vec2f(0.5, -0.5) * p.lens.x;
    let len2 = dot(raw, raw);
    if (!(len2 > 0.25 && len2 < 1e20)) { return vec2f(0); }
    return raw * min(1.0, p.lens.y * inverseSqrt(len2));
}

const TILE = 32u;
var<workgroup> best_v: array<vec2f, 64>;

@compute @workgroup_size(8, 8)
fn classify(
    @builtin(workgroup_id) g: vec3u,
    @builtin(local_invocation_id) tid: vec3u,
    @builtin(local_invocation_index) lane: u32,
) {
    if (p.lens.x <= 0.0) { return; }
    let dims = textureDimensions(v_tex);
    var v = vec2f(0);
    for (var dy = 0u; dy < TILE; dy += 8u) {
        for (var dx = 0u; dx < TILE; dx += 8u) {
            let px = g.xy * TILE + tid.xy + vec2u(dx, dy);
            if (all(px < dims)) {
                let m = motion_px(vec2i(px), dims);
                if (dot(m, m) > dot(v, v)) { v = m; }
            }
        }
    }
    best_v[lane] = v;
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if (lane < stride) {
            let other = best_v[lane + stride];
            let local = best_v[lane];
            if (dot(other, other) > dot(local, local)) { best_v[lane] = other; }
        }
        workgroupBarrier();
    }
    if (lane == 0u) {
        tile_out[g.y * ((dims.x + TILE - 1u) / TILE) + g.x] = best_v[0];
    }
}

fn depth_m(d: f32) -> f32 {
    if (p.lens.w < 0.5) { return mix(p.depth.x, p.depth.y, d); }
    return p.depth.x * p.depth.y / max(p.depth.x, (1.0 - d) * p.depth.y + d * p.depth.x);
}

// A tile can only influence a pixel within its swept AABB. The gather still
// checks every individual sample's depth, direction and actual shutter reach.
fn gather_axis(px: vec2i, dims: vec2u, own: vec2f) -> vec2f {
    let count = vec2i((dims + TILE - 1u) / TILE);
    let extent = vec2i(ceil(vec2f(p.lens.y * 0.5 + 0.5)));
    let lo = max(px - extent, vec2i(0)) / i32(TILE);
    let hi = min((px + extent) / i32(TILE), count - 1);
    var best = own;
    for (var ty = lo.y; ty <= hi.y; ty++) {
        for (var tx = lo.x; tx <= hi.x; tx++) {
            let v = tile_in[ty * count.x + tx];
            let corner = vec2i(tx, ty) * i32(TILE);
            let sep = vec2f(max(max(corner - px, px - (corner + i32(TILE) - 1)), vec2i(0)));
            if (all(sep <= abs(v) * 0.5 + 0.5) && dot(v, v) > dot(best, best)) { best = v; }
        }
    }
    return best;
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0, 1);
}

@fragment
fn reconstruct(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let px = vec2i(pos.xy);
    let center = textureLoad(color, px, 0);
    if (p.lens.x <= 0.0) { return center; }
    let dims = textureDimensions(color);
    let own = motion_px(px, dims);
    let axis = gather_axis(px, dims, own);
    let len = length(axis);
    if (len <= 1.0) { return center; }
    let z = depth_m(textureLoad(merged, px, 0));
    // Quantization, a small surface slope, and the pixel footprint. Not a
    // fixed NDC epsilon (that leaks progressively more metres at distance).
    let ztol = max(0.003, z * 0.015);
    let half_pairs = max(1, i32(min(ceil(len * 0.5), floor((p.lens.z - 1.0) * 0.5))));
    var sum = center.rgb;
    var count = 1.0;
    for (var i = 1; i <= half_pairs; i++) {
        for (var s = -1; s <= 1; s += 2) {
            let t = f32(s * i) / (2.0 * f32(half_pairs));
            let displacement = round(axis * t);
            let at = px + vec2i(displacement);
            if (any(at < vec2i(0)) || any(at >= vec2i(dims))) { continue; }
            let other_z = depth_m(textureLoad(merged, at, 0));
            let d = length(displacement);
            let dir = displacement / max(d, 1.0);
            let own_dot = abs(dot(own, dir));
            let own_reaches = d <= own_dot * 0.5 + 0.5 &&
                abs(own.x * dir.y - own.y * dir.x) <= 1.5 + 0.12 * own_dot;
            var accept = abs(other_z - z) <= ztol && own_reaches;
            if (!accept) {
                // Only fetch the sample velocity for cross-layer/neighbor
                // reconstruction, not throughout a uniformly moving surface.
                let other = motion_px(at, dims);
                let along = abs(dot(other, dir));
                let approaches = abs(other.x * dir.y - other.y * dir.x) <= 1.5 + 0.12 * along &&
                    d <= along * 0.5 + 0.5;
                // Moving foreground can cover a receiver, or reveal background
                // at its own silhouette. The latter is limited by *relative*
                // movement. A static occluder can never reveal the wall behind it.
                let reveals = other_z > z + ztol && own_reaches &&
                    d <= 0.5 * abs(dot(own - other, dir)) + 0.5;
                accept = (other_z <= z + ztol && approaches) || reveals;
            }
            if (accept) { sum += textureLoad(color, at, 0).rgb; } else { sum += center.rgb; }
            count += 1.0;
        }
    }
    return vec4f(sum / count, center.a);
}
