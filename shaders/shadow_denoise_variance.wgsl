// VGSF stages 1–2: FP32 moments and short-history spatial variance.
// Input visibility is linear in [0,1]. Output RGBA = M1, M2, variance,
// sample count. Guides store device depth bits and exact receiver mask.
struct Params {
    max_history: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(0) @binding(0) var raw_visibility: texture_2d<f32>;
@group(0) @binding(1) var depth: texture_depth_2d;
@group(0) @binding(2) var mask: texture_2d<u32>;
@group(0) @binding(3) var previous_moments: texture_2d<f32>;
@group(0) @binding(4) var previous_guide: texture_2d<u32>;
@group(0) @binding(5) var output_moments: texture_storage_2d<rgba32float, write>;
@group(0) @binding(6) var output_guide: texture_storage_2d<rg32uint, write>;
@group(0) @binding(7) var<uniform> params: Params;

fn variance(moments: vec2f) -> f32 {
    return max(moments.y - moments.x * moments.x, 0.0);
}

fn depth_matches(a: f32, b: f32) -> bool {
    return b < 1.0 && abs(a - b) <= 0.000002 + abs(a) * 0.00001;
}

// Same-object, depth-compatible local fallback when temporal sample count
// is short. Do not write these spatial estimates back into temporal M1/M2.
fn local_variance(p: vec2i, dims: vec2i, z: f32, id: u32) -> f32 {
    var sum = vec2f(0.0);
    var count = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = p + vec2i(x, y);
            if any(q < vec2i(0)) || any(q >= dims) {
                continue;
            }
            if textureLoad(mask, q, 0).r != id
                || !depth_matches(z, textureLoad(depth, q, 0)) {
                continue;
            }
            let v = clamp(textureLoad(raw_visibility, q, 0).r, 0.0, 1.0);
            sum += vec2f(v, v * v);
            count += 1.0;
        }
    }
    return variance(sum / max(count, 1.0));
}

fn estimate(p: vec2i, dims: vec2i, allow_history: bool) {
    let z = textureLoad(depth, p, 0);
    let id = textureLoad(mask, p, 0).r;
    textureStore(output_guide, p, vec4u(bitcast<u32>(z), id, 0u, 0u));
    if z >= 1.0 {
        textureStore(output_moments, p, vec4f(1.0, 1.0, 0.0, 0.0));
        return;
    }
    let v = clamp(textureLoad(raw_visibility, p, 0).r, 0.0, 1.0);
    var moments = vec2f(v, v * v);
    var count = 1.0;
    if allow_history {
        let guide = textureLoad(previous_guide, p, 0);
        let previous = textureLoad(previous_moments, p, 0);
        if guide.y == id && depth_matches(z, bitcast<f32>(guide.x)) && previous.w >= 1.0 {
            count = min(previous.w + 1.0, f32(params.max_history));
            moments = mix(previous.xy, moments, 1.0 / count);
        }
    }
    var noise = variance(moments);
    if count < 4.0 {
        let spatial = local_variance(p, dims, z, id);
        noise = max(noise, spatial * (4.0 - count) / 3.0);
    }
    textureStore(output_moments, p, vec4f(moments, noise, count));
}

@compute @workgroup_size(8, 8)
fn cs_reset(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(raw_visibility);
    if any(gid.xy >= dims) {
        return;
    }
    estimate(vec2i(gid.xy), vec2i(dims), false);
}

@compute @workgroup_size(8, 8)
fn cs_accumulate(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(raw_visibility);
    if any(gid.xy >= dims) {
        return;
    }
    estimate(vec2i(gid.xy), vec2i(dims), true);
}
