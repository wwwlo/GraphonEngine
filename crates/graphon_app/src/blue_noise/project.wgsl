// Radix-2 Cooley-Tukey transform, one disjoint line per workgroup.
struct Params {
    side: u32,
    layers: u32,
    axis: u32,
    inverse: u32
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read_write> field: array<vec2f>;
@group(0) @binding(2) var<storage, read> amplitude: array<f32>;
var<workgroup> line: array<vec2f, 512>;

fn offset(n: u32, i: u32) -> u32 {
    if p.axis == 0u {
        return n * p.side + i;
    }
    if p.axis == 1u {
        return (n / p.side) * p.side * p.side + i * p.side + (n % p.side);
    }
    return i * p.side * p.side + n;
}

@compute @workgroup_size(64)
fn main(@builtin(workgroup_id) g: vec3u, @builtin(local_invocation_index) lane: u32) {
    let group = g.x + g.y * 32768u;
    if p.axis == 3u {
        let i = group * 64u + lane;
        if i < p.side * p.side * p.layers {
            let a = field[i];
            let mag = length(a);
            if mag > 1e-12 {
                field[i] = a * (amplitude[i] / mag);
            } else {
                field[i] = vec2f(0.0);
            }
        }
        return;
    }

    let n = select(p.side, p.layers, p.axis == 2u);
    if group >= (p.side * p.side * p.layers) / n {
        return;
    }

    let bits = countTrailingZeros(n);
    for (var i = lane; i < n; i += 64u) {
        line[reverseBits(i) >> (32u - bits)] = field[offset(group, i)];
    }
    workgroupBarrier();

    for (var len = 2u; len <= n; len *= 2u) {
        let half = len / 2u;
        for (var i = lane; i < n / 2u; i += 64u) {
            let k = i % half;
            let j = (i / half) * len + k;
            let angle = select(-6.28318530718, 6.28318530718, p.inverse != 0u) * f32(k) / f32(len);
            let b = line[j + half];
            let wr = cos(angle);
            let wi = sin(angle);
            let t = vec2f(b.x * wr - b.y * wi, b.x * wi + b.y * wr);
            let a = line[j];
            line[j] = a + t;
            line[j + half] = a - t;
        }
        workgroupBarrier();
    }

    for (var i = lane; i < n; i += 64u) {
        field[offset(group, i)] = line[i] / select(1.0, f32(n), p.inverse != 0u);
    }
}


// Optional batched STBN regularizer. The global inverse result is kept intact
// while a second field transforms just the authored slices (not the reflected
// padding of a non-looping sequence).
@group(0) @binding(3) var<storage, read_write> layer_energy: array<f32>;
@group(0) @binding(4) var<storage, read> global_result: array<vec2f>;
@group(0) @binding(5) var<uniform> global_scale: f32;

// Parseval normalization is independent for each spatial slice.
@compute @workgroup_size(64)
fn spatial_energy(@builtin(workgroup_id) g: vec3u, @builtin(local_invocation_index) lane: u32) {
    let count = p.side * p.side;
    var power = 0.0;
    for (var i = lane; i < count; i += 64u) {
        let c = field[g.x * count + i];
        power += dot(c, c);
    }
    line[lane] = vec2f(power, 0.0);
    workgroupBarrier();
    for (var stride = 32u; stride > 0u; stride >>= 1u) {
        if lane < stride {
            line[lane] += line[lane + stride];
        }
        workgroupBarrier();
    }
    if lane == 0u { layer_energy[g.x] = sqrt(line[0].x); }
}

@compute @workgroup_size(64)
fn spatial_project(@builtin(workgroup_id) g: vec3u, @builtin(local_invocation_index) lane: u32) {
    let i = (g.x + g.y * 32768u) * 64u + lane;
    let plane = p.side * p.side;
    if i >= plane * p.layers { return; }
    let c = field[i];
    let mag = length(c);
    let desired = amplitude[i % plane] * layer_energy[i / plane];
    if desired == 0.0 {
        field[i] = vec2f(0.0);
    } else if mag * global_scale > 1e-12 {
        field[i] = (c / mag) * desired;
    }
}

@compute @workgroup_size(64)
fn spatial_blend(@builtin(workgroup_id) g: vec3u, @builtin(local_invocation_index) lane: u32) {
    let i = (g.x + g.y * 32768u) * 64u + lane;
    if i < p.side * p.side * p.layers {
        field[i] = 0.65 * global_result[i] + 0.35 * field[i];
    }
}
