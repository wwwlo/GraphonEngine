// Linear scene light in; all statistics are in log2 stops. No frame history.
// Two populations per 32x32 tile keep a dark foreground and a bright sky
// separate even when their silhouette bisects one tile.
@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> guide_out: array<vec4f>;
@group(0) @binding(2) var<storage, read> guide_in: array<vec4f>;
@group(0) @binding(3) var<storage, read_write> reference_out: array<f32>;
var<workgroup> partial: array<vec4f, 64>;

fn log_y(rgb: vec3f) -> f32 {
    return log2(clamp(dot(max(rgb, vec3f(0)), vec3f(0.2126, 0.7152, 0.0722)),
                      0.0000152587890625, 65504.0));
}

fn reduce_lane(lane: u32) {
    var stride = 32u;
    loop {
        workgroupBarrier();
        if lane < stride { partial[lane] += partial[lane + stride]; }
        if stride == 1u { break; }
        stride >>= 1u;
    }
    workgroupBarrier();
}

@compute @workgroup_size(8, 8)
fn tiles(@builtin(workgroup_id) group: vec3u,
         @builtin(local_invocation_id) local: vec3u,
         @builtin(local_invocation_index) lane: u32) {
    let size = textureDimensions(hdr);
    var values: array<f32, 16>;
    var count = 0u;
    var total = 0.0;
    for (var y = 0u; y < 4u; y++) {
        for (var x = 0u; x < 4u; x++) {
            let p = group.xy * 32u + local.xy + vec2u(x,y) * 8u;
            if all(p < size) {
                let v = log_y(textureLoad(hdr, p, 0).rgb);
                values[count] = v;
                total += v;
                count++;
            }
        }
    }
    partial[lane] = vec4f(total, f32(count), 0.0, 0.0);
    reduce_lane(lane);
    let moments = partial[0].xy;
    let pivot = moments.x / moments.y;
    workgroupBarrier();
    var lobes = vec4f(0);
    for (var i = 0u; i < count; i++) {
        let v = values[i];
        if v < pivot { lobes += vec4f(v,1.0,0.0,0.0); }
        else { lobes += vec4f(0.0,0.0,v,1.0); }
    }
    partial[lane] = lobes;
    reduce_lane(lane);
    if lane == 0u {
        let sums = partial[0];
        let lo = select(pivot, sums.x / max(sums.y, 1.0), sums.y > 0.0);
        let hi = select(pivot, sums.z / max(sums.w, 1.0), sums.w > 0.0);
        guide_out[group.y * ((size.x + 31u) / 32u) + group.x] =
            vec4f(lo, hi, sums.w / moments.y, moments.y);
    }
}

// One workgroup reads the *actual* pixel count of every tile (including
// truncated edge tiles). No full-res readback / serialized CPU exposure.
@compute @workgroup_size(64)
fn reference(@builtin(local_invocation_index) lane: u32) {
    var stats = vec2f(0);
    for (var i = lane; i < arrayLength(&guide_in); i += 64u) {
        let t = guide_in[i];
        stats += vec2f(mix(t.x, t.y, t.z) * t.w, t.w);
    }
    partial[lane] = vec4f(stats, 0, 0);
    reduce_lane(lane);
    if lane == 0u { reference_out[0] = partial[0].x / max(partial[0].y, 1.0); }
}