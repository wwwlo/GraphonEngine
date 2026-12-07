// VGSF: unfiltered FP32 moments and independent, clipped temporal visibility.
#import "common.wgsl"
#import "denoise_common.wgsl"

struct Params {
    max_history: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(1) @binding(0) var raw_visibility: texture_2d<f32>;
@group(1) @binding(1) var depth: texture_depth_2d;
@group(1) @binding(2) var mask: texture_2d<u32>;
@group(1) @binding(3) var previous_moments: texture_2d<f32>;
@group(1) @binding(4) var previous_guide: texture_2d<u32>;
@group(1) @binding(5) var output_moments: texture_storage_2d<rgba32float, write>;
@group(1) @binding(6) var output_guide: texture_storage_2d<rgba32uint, write>;
@group(1) @binding(7) var normals: texture_2d<f32>;
@group(1) @binding(8) var velocity_tex: texture_2d<f32>;
@group(1) @binding(9) var<uniform> params: Params;

fn variance(moments: vec2f) -> f32 {
    return max(moments.y - moments.x * moments.x, 0.0);
}

fn inside(p: vec2i, dims: vec2i) -> bool {
    return all(p >= vec2i(0)) && all(p < dims);
}

// Producers may run at half resolution; all receiver guides remain full-res.
fn receiver_pixel(p: vec2i, dims: vec2i) -> vec2i {
    let full = vec2i(textureDimensions(depth));
    return min(vec2i((vec2f(p) + 0.5) * vec2f(full) / vec2f(dims)), full - vec2i(1));
}

fn pixel_uv(p: vec2i, dims: vec2i) -> vec2f {
    return (vec2f(receiver_pixel(p, dims)) + 0.5) / vec2f(textureDimensions(depth));
}

struct Neighborhood {
    moments: vec2f,
    low: f32,
    high: f32,
}

fn neighborhood(p: vec2i, dims: vec2i, z: f32, id: u32, normal: vec3f, v: f32) -> Neighborhood {
    var sum = vec2f(v, v * v);
    var count = 1.0;
    var low = v;
    var high = v;
    let world = world_pos(pixel_uv(p, dims), z);
    let tolerance = max(0.01, linear_depth(z) * 0.005);
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            if x == 0 && y == 0 { continue; }
            let q = p + vec2i(x, y);
            if !inside(q, dims) { continue; }
            let r = receiver_pixel(q, dims);
            let d = textureLoad(depth, r, 0);
            if !(d >= 0.0 && d < 1.0) || textureLoad(mask, r, 0).r != id { continue; }
            let n = g1_normal_world(textureLoad(normals, r, 0));
            let displacement = world_pos(pixel_uv(q, dims), d) - world;
            if !(dot(n, normal) >= 0.9 && abs(dot(displacement, normal)) <= tolerance) {
                continue;
            }
            let sample = clamp(textureLoad(raw_visibility, q, 0).r, 0.0, 1.0);
            sum += vec2f(sample, sample * sample);
            count += 1.0;
            low = min(low, sample);
            high = max(high, sample);
        }
    }
    return Neighborhood(sum / count, low, high);
}

struct HistorySample {
    moments: vec4f,
    visibility: f32,
    confidence: f32,
}

// Geometry-validated nearest of the four reprojection taps. Never blend
// moments across receiver IDs. Camera projection changes reset on CPU.
fn reproject(p: vec2i, dims: vec2i, z: f32, id: u32, normal: vec3f, velocity: vec2f) -> HistorySample {
    var result = HistorySample(vec4f(0.0), 0.0, 0.0);
    let uv = pixel_uv(p, dims);
    let prev_uv = uv - velocity * vec2f(0.5, -0.5);
    if !all(abs(velocity) < vec2f(4.0))
        || !all(prev_uv >= vec2f(0.0)) || !all(prev_uv < vec2f(1.0)) {
        return result;
    }
    let ndc = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let wh = frame.inv_view_proj * vec4f(ndc, z, 1.0);
    if !(abs(wh.w) > 1e-8 && abs(wh.w) < 1e20) { return result; }
    let clip = frame.prev_view_proj * vec4f(wh.xyz / wh.w, 1.0);
    if !(clip.w > 1e-8 && clip.w < 1e20) { return result; }
    let predicted = clip.z / clip.w;
    if !(predicted >= 0.0 && predicted < 1.0) { return result; }
    let previous_z = linear_depth(predicted);
    let tolerance = max(0.02, previous_z * 0.015);
    let sample_pos = prev_uv * vec2f(dims) - 0.5;
    let base = vec2i(floor(sample_pos));
    var best = -1.0;
    for (var y = 0; y <= 1; y++) {
        for (var x = 0; x <= 1; x++) {
            let q = base + vec2i(x, y);
            if !inside(q, dims) { continue; }
            let g = textureLoad(previous_guide, q, 0);
            let m = textureLoad(previous_moments, q, 0);
            let old_d = bitcast<f32>(g.x);
            if g.z != id || m.w < 1.0 || !(old_d >= 0.0 && old_d < 1.0) { continue; }
            let agreement = dot(oct_decode(unpack2x16unorm(g.y)), normal);
            let dz = abs(linear_depth(old_d) - previous_z);
            if !(agreement >= 0.9 && dz <= tolerance) { continue; }
            let offset = abs(vec2f(q) - sample_pos);
            let spatial = max(0.0, 1.0 - offset.x) * max(0.0, 1.0 - offset.y);
            if spatial <= 0.0 { continue; }
            let confidence = clamp(agreement * (1.0 - 0.5 * dz / tolerance), 0.0, 1.0);
            let score = spatial * confidence;
            if score > best {
                best = score;
                result = HistorySample(m, unpack2x16unorm(g.w).x, confidence);
            }
        }
    }
    return result;
}

// Gather only raw current/previous visibility, never accumulated moments.
fn paired_noise(p: vec2i,dims: vec2i,z: f32,id: u32,n: vec3f,v: f32,old_v: f32,fallback: f32) -> f32 {
    let world=world_pos(pixel_uv(p,dims),z);
    let tolerance=max(0.01,linear_depth(z)*0.005);
    var stats=denoise_pair_add(DenoisePairStats(vec2f(0.0),vec2f(0.0),0.0,0.0),vec2f(v,old_v));
    for(var y=-1;y<=1;y++){
        for(var x=-1;x<=1;x++){
            if x==0 && y==0 {continue;}
            let q=p+vec2i(x,y);
            if !inside(q,dims) {continue;}
            let r=receiver_pixel(q,dims);
            let d=textureLoad(depth,r,0);
            if d>=1.0 || textureLoad(mask,r,0).r!=id {continue;}
            let nn=g1_normal_world(textureLoad(normals,r,0));
            if dot(nn,n)<0.9 || abs(dot(world_pos(pixel_uv(q,dims),d)-world,n))>tolerance {continue;}
            let old=reproject(q,dims,d,id,nn,textureLoad(velocity_tex,r,0).xy);
            if old.confidence<0.7 {continue;}
            stats=denoise_pair_add(stats,vec2f(clamp(textureLoad(raw_visibility,q,0).r,0.0,1.0),old.moments.y));
        }
    }
    return denoise_pair_estimate(stats,fallback);
}

fn estimate(p: vec2i, dims: vec2i, allow_history: bool, reactive: bool) {
    let receiver = receiver_pixel(p, dims);
    let z = textureLoad(depth, receiver, 0);
    let id = textureLoad(mask, receiver, 0).r;
    let normal = g1_normal_world(textureLoad(normals, receiver, 0));
    if !(z >= 0.0 && z < 1.0) || !all(abs(normal) <= vec3f(1.01)) {
        textureStore(output_guide, p, vec4u(bitcast<u32>(1.0), 0u, 0u, pack2x16unorm(vec2f(1.0, 0.0))));
        textureStore(output_moments, p, vec4f(1.0, 1.0, 0.0, 0.0));
        return;
    }
    let v = clamp(textureLoad(raw_visibility, p, 0).r, 0.0, 1.0);
    let local = neighborhood(p, dims, z, id, normal, v);
    let local_variance = variance(local.moments);
    var moments = vec2f(v, v * v);
    var count = 1.0;
    var resolved = v;
    var confidence = 0.0;
    var strict_previous = v;
    if allow_history && params.max_history > 1u {
        let velocity = textureLoad(velocity_tex, receiver, 0).xy;
        let old = reproject(p, dims, z, id, normal, velocity);
        if old.confidence > 0.0 && params.max_history == 2u {
            // In strict mode previous_moments.y is the previous RAW sample,
            // not a second moment of any accumulated signal.
            let previous_raw = old.moments.y;
            let changed = reactive && local.high - local.low < 0.08 && abs(previous_raw - v) > 0.25;
            if !changed {
                count = 2.0;
                resolved = 0.5 * (v + previous_raw);
                strict_previous = previous_raw;
                confidence = 0.5 * old.confidence;
            }
        } else if old.confidence > 0.0 {
            let speed = length(velocity * vec2f(dims) * 0.5);
            let cap = f32(params.max_history);
            var effective_cap = min(cap, max(2.0, floor(cap / (1.0 + speed * 0.12))));
            if old.confidence < 0.8 { effective_cap = min(effective_cap, 2.0); }
            if reactive { effective_cap = min(effective_cap, 4.0); }
            // A stable, almost uniform current neighborhood contradicting
            // old visibility is a reactive shadow change, not camera motion.
            let changed = reactive && local.high - local.low < 0.08 && abs(old.visibility - v) > 0.25;
            if !changed {
                count = min(old.moments.w + 1.0, effective_cap);
                let alpha = max(1.0 / count, select(0.0, 0.35, reactive));
                moments = mix(old.moments.xy, moments, alpha);
                // Clamp only the displayed temporal signal. Raw moments stay
                // independent, avoiding a biased spatial-history feedback loop.
                let sigma = sqrt(local_variance);
                let margin = max(0.015, 0.5 * sqrt(max(old.moments.z, 0.0)));
                let radius = max(2.0 * sigma, margin);
                let low = max(0.0, max(local.low - margin, local.moments.x - radius));
                let high = min(1.0, min(local.high + margin, local.moments.x + radius));
                resolved = mix(clamp(old.visibility, low, high), v, alpha);
                confidence = old.confidence * (1.0 - alpha);
            }
        }
    }
    var noise = variance(moments);
    if count < 4.0 {
        noise = max(noise, local_variance * (4.0 - count) / 3.0);
    }
    if params.max_history == 2u {
        noise = local_variance / count;
        if count == 2.0 {
            noise = paired_noise(p,dims,z,id,normal,v,strict_previous,noise);
        }
        moments = vec2f(resolved, v);
    }
    textureStore(output_moments, p, vec4f(moments, noise, count));
    textureStore(output_guide, p, vec4u(
        bitcast<u32>(z), pack2x16unorm(oct_encode(normal)), id,
        pack2x16unorm(vec2f(clamp(resolved, 0.0, 1.0), confidence)),
    ));
}

@compute @workgroup_size(8, 8)
fn cs_reset(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(raw_visibility);
    if any(gid.xy >= dims) { return; }
    estimate(vec2i(gid.xy), vec2i(dims), false, false);
}

@compute @workgroup_size(8, 8)
fn cs_accumulate(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(raw_visibility);
    if any(gid.xy >= dims) { return; }
    estimate(vec2i(gid.xy), vec2i(dims), true, false);
}

@compute @workgroup_size(8, 8)
fn cs_reactive(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(raw_visibility);
    if any(gid.xy >= dims) { return; }
    estimate(vec2i(gid.xy), vec2i(dims), true, true);
}
