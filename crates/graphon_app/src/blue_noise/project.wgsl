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
