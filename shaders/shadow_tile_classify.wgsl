// Classify 8x8 tiles from raw temporal statistics. One workgroup per tile.
@group(0) @binding(0) var moments: texture_2d_array<f32>;
@group(0) @binding(1) var budgets: texture_storage_2d_array<r32uint, write>;
@group(0) @binding(2) var<uniform> config: vec4u; // max iterations, contact stamp encoding, layers, flags: adaptive=1, strict=2
@group(0) @binding(3) var budget_input: texture_2d_array<u32>;
@group(0) @binding(4) var<storage, read_write> tiles: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read_write> indirect: array<u32>;
@group(0) @binding(6) var<uniform> iteration: vec4u; // zero-based iteration, cross-rank halo

var<workgroup> min_v: atomic<u32>;
var<workgroup> max_v: atomic<u32>;
var<workgroup> max_noise: atomic<u32>;
var<workgroup> min_history: atomic<u32>;

@compute @workgroup_size(8, 8)
fn cs_classify(@builtin(global_invocation_id) gid: vec3u,
               @builtin(workgroup_id) tile: vec3u,
               @builtin(local_invocation_index) lane: u32) {
    if lane == 0u {
        atomicStore(&min_v, 65535u);
        atomicStore(&max_v, 0u);
        atomicStore(&max_noise, 0u);
        atomicStore(&min_history, 65u);
    }
    workgroupBarrier();
    if all(gid.xy < textureDimensions(moments)) {
        let m = textureLoad(moments, vec2i(gid.xy), i32(gid.z), 0);
        let count = select(u32(m.w), u32(m.w) % 128u, config.y != 0u);
        if count > 0u {
            let v = u32(round(clamp(m.x, 0.0, 1.0) * 65535.0));
            atomicMin(&min_v, v);
            atomicMax(&max_v, v);
            atomicMax(&max_noise, u32(round(clamp(m.z, 0.0, 1.0) * 65535.0)));
            atomicMin(&min_history, count);
        }
    }
    workgroupBarrier();
    if lane == 0u {
        let low = atomicLoad(&min_v);
        let high = atomicLoad(&max_v);
        let noise = f32(atomicLoad(&max_noise)) / 65535.0;
        let history = atomicLoad(&min_history);
        var budget = 0u;
        if history != 65u {
            // Stable all-lit/all-shadow tiles need no spatial work. Mixed
            // boundaries and fractional visibility retain at least one pass.
            let uniform_endpoint = high <= 256u || low >= 65279u;
            if (config.w & 2u) != 0u {
                // A two-frame window can never reach four samples; classify
                // only the remaining spatial noise rather than its age.
                if noise > 0.0005 { budget = 1u; }
                if noise > 0.002 { budget = 2u; }
                if noise > 0.015 { budget = 3u; }
                if noise > 0.05 { budget = 4u; }
                if noise > 0.12 { budget = 5u; }
            } else if !uniform_endpoint || noise > 0.0005 {
                budget = 1u;
                if noise > 0.002 || history < 4u { budget = 2u; }
                if noise > 0.015 { budget = 3u; }
                if noise > 0.05 { budget = 4u; }
                if noise > 0.12 { budget = 5u; }
            }
        }
        if (config.w & 1u) == 0u { budget = config.x; }
        textureStore(budgets, vec2i(tile.xy), i32(tile.z), vec4u(min(budget, config.x)));
    }
}

// One invocation per candidate tile; dilate by the current kernel support.
// Contact ranks may exchange identities, so use the maximum over ranks.
@compute @workgroup_size(8, 8)
fn cs_compact(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(budget_input);
    if any(gid.xy >= dims) || gid.z >= config.z { return; }
    let halo = i32(((2u << iteration.x) + 7u) / 8u);
    var budget = 0u;
    let layers = select(1u, config.z, iteration.y != 0u);
    for (var k = 0u; k < layers; k++) {
        let layer = select(gid.z, k, iteration.y != 0u);
        for (var y = -halo; y <= halo; y++) {
            for (var x = -halo; x <= halo; x++) {
                let q = vec2i(gid.xy) + vec2i(x, y);
                if any(q < vec2i(0)) || any(q >= vec2i(dims)) { continue; }
                budget = max(budget, textureLoad(budget_input, q, i32(layer), 0).r);
            }
        }
    }
    if budget <= iteration.x { return; }
    let index = 4u + 4u * atomicAdd(&tiles[0], 1u);
    atomicStore(&tiles[index], gid.x);
    atomicStore(&tiles[index + 1u], gid.y);
    atomicStore(&tiles[index + 2u], gid.z);
    atomicStore(&tiles[index + 3u], 0u);
}

// 2D indirect grid avoids the 65535 workgroups/dimension limit at 4K.
@compute @workgroup_size(1)
fn cs_args() {
    let count = atomicLoad(&tiles[0]);
    indirect[0] = min(count, 256u);
    indirect[1] = (count + 255u) / 256u;
    indirect[2] = 1u;
}
