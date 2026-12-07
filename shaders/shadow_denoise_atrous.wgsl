// 5x5 à-trous B-spline, increasing stride; separate variance propagation.
#import "common.wgsl"

struct FilterParams {
    stride: u32,
    first: u32,
    phi_visibility: f32,
    normal_power: f32,
}

@group(1) @binding(0) var source: texture_2d<f32>;
@group(1) @binding(1) var guides: texture_2d<u32>;
@group(1) @binding(2) var output: texture_storage_2d<rgba16float, write>;
@group(1) @binding(3) var<uniform> params: FilterParams;
@group(1) @binding(4) var penumbra_guide: texture_2d<f32>;
@group(1) @binding(5) var tile_budgets: texture_2d<u32>;

var<workgroup> filter_tile: bool;

const KERNEL: array<f32, 5> = array<f32, 5>(1.0, 4.0, 6.0, 4.0, 1.0);

fn signal(p: vec2i, g: vec4u) -> vec2f {
    let value = textureLoad(source, p, 0);
    if (params.first & 1u) != 0u {
        return vec2f(unpack2x16unorm(g.w).x, value.z);
    }
    return value.xy;
}

fn uv(p: vec2i, dims: vec2i) -> vec2f {
    let full = frame.viewport.xy;
    let receiver = min(floor((vec2f(p) + 0.5) * full / vec2f(dims)), full - 1.0);
    return (receiver + 0.5) / full;
}

fn filter_pixel(gid: vec3u) {
    let dims = vec2i(textureDimensions(guides));
    if any(gid.xy >= vec2u(dims)) { return; }
    let p = vec2i(gid.xy);
    let g = textureLoad(guides, p, 0);
    let d = bitcast<f32>(g.x);
    if !(d >= 0.0 && d < 1.0) {
        textureStore(output, p, vec4f(1.0, 0.0, 0.0, 0.0));
        return;
    }
    let center = signal(p, g);
    let guided = (params.first & 2u) != 0u;
    let penumbra = textureLoad(penumbra_guide, p, 0).xy;
    // No invented radius for a miss or hard/contact shadow. Preserve the
    // temporal signal and its variance when the kernel cannot fit.
    if guided && (penumbra.x < 0.0 || penumbra.y < 0.75
        || f32(params.stride) > penumbra.y + 0.5) {
        textureStore(output, p, vec4f(center, 0.0, 0.0));
        return;
    }
    let normal = oct_decode(unpack2x16unorm(g.y));
    let world = world_pos(uv(p, dims), d);
    let depth_scale = max(0.008, linear_depth(d) * 0.003);
    var sum = 0.0;
    var sum_variance = 0.0;
    var weight_sum = 0.0;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let q = p + vec2i(x, y) * i32(params.stride);
            if any(q < vec2i(0)) || any(q >= dims) { continue; }
            let other = textureLoad(guides, q, 0);
            let qd = bitcast<f32>(other.x);
            if other.z != g.z || !(qd >= 0.0 && qd < 1.0) { continue; }
            let qn = oct_decode(unpack2x16unorm(other.y));
            let agreement = dot(normal, qn);
            if agreement < 0.8 { continue; }
            let delta = world_pos(uv(q, dims), qd) - world;
            let plane_distance = max(abs(dot(delta, normal)), abs(dot(delta, qn)));
            if plane_distance > depth_scale * 3.0 { continue; }
            var penumbra_weight = 1.0;
            if guided {
                let other_penumbra = textureLoad(penumbra_guide, q, 0).xy;
                let radius = min(penumbra.y, other_penumbra.y);
                let tap_distance = length(vec2f(q - p));
                if other_penumbra.x < 0.0 || tap_distance > radius + 0.5 { continue; }
                let gap_scale = max(0.01, 0.25 * max(penumbra.x, other_penumbra.x));
                penumbra_weight = exp(-abs(penumbra.x - other_penumbra.x) / gap_scale)
                    * exp(-0.5 * tap_distance * tap_distance / max(radius * radius, 0.25));
            }
            let value = signal(q, other);
            let sigma = sqrt(max(center.y + value.y, 0.0));
            let phi = 0.015 + params.phi_visibility * sigma;
            let w_visibility = exp(-abs(center.x - value.x) / phi);
            let w_depth = exp(-plane_distance / depth_scale);
            let w_normal = pow(clamp(agreement, 0.0, 1.0), params.normal_power);
            let w = KERNEL[u32(x + 2)] * KERNEL[u32(y + 2)] * w_visibility * w_depth * w_normal * penumbra_weight;
            sum += w * value.x;
            sum_variance += w * w * max(value.y, 0.0);
            weight_sum += w;
        }
    }
    let total = max(weight_sum, 1e-6);
    textureStore(output, p, vec4f(
        clamp(sum / total, 0.0, 1.0),
        max(sum_variance / (total * total), 0.0),
        0.0, 0.0,
    ));
}

@compute @workgroup_size(8, 8)
fn cs_atrous(@builtin(global_invocation_id) gid: vec3u) {
    filter_pixel(gid);
}

fn copy_pixel(gid: vec3u) {
    if any(gid.xy >= textureDimensions(guides)) { return; }
    let p = vec2i(gid.xy);
    textureStore(output, p, vec4f(signal(p, textureLoad(guides, p, 0)), 0.0, 0.0));
}

// Test the center first, then stop at the first qualifying halo tile.
// The predicate is identical to comparing the maximum budget with stride.
fn needs_filter(tile: vec2i) -> bool {
    if (1u << textureLoad(tile_budgets, tile, 0).r) > params.stride {
        return true;
    }
    let dims = vec2i(textureDimensions(tile_budgets));
    let halo = i32((2u * params.stride + 7u) / 8u);
    for (var y = -halo; y <= halo; y++) {
        for (var x = -halo; x <= halo; x++) {
            if x == 0 && y == 0 { continue; }
            let q = tile + vec2i(x, y);
            if any(q < vec2i(0)) || any(q >= dims) { continue; }
            if (1u << textureLoad(tile_budgets, q, 0).r) > params.stride {
                return true;
            }
        }
    }
    return false;
}

// Match the compact path's kernel halo, but write each output pixel once.
@compute @workgroup_size(8, 8)
fn cs_adaptive(@builtin(workgroup_id) group: vec3u,
               @builtin(global_invocation_id) gid: vec3u,
               @builtin(local_invocation_index) lane: u32) {
    if lane == 0u {
        filter_tile = needs_filter(vec2i(group.xy));
    }
    workgroupBarrier();
    if filter_tile {
        filter_pixel(gid);
    } else {
        copy_pixel(gid);
    }
}
