// Direct diagnostic display: no lighting, exposure or temporal feedback.
#import "common.wgsl"
@group(1) @binding(0) var raw_visibility: texture_2d<f32>;
@group(1) @binding(1) var moments: texture_2d<f32>;
@group(1) @binding(2) var guide: texture_2d<u32>;
@group(1) @binding(3) var penumbra: texture_2d<f32>;
@group(1) @binding(4) var budgets: texture_2d_array<u32>;
@group(1) @binding(5) var<uniform> config: vec4u; // history, iterations, adaptive, reserved

// Match the single-channel sparse dispatch's per-iteration halo.
fn executed_iterations(pixel: vec2i) -> u32 {
    if config.z == 0u { return config.y; }
    let tile = pixel / 8;
    let dims = vec2i(textureDimensions(budgets));
    var total = 0u;
    for (var k = 0u; k < config.y; k++) {
        let halo = i32(((2u << k) + 7u) / 8u);
        var budget = 0u;
        for (var y = -halo; y <= halo; y++) {
            for (var x = -halo; x <= halo; x++) {
                let q = tile + vec2i(x, y);
                if any(q < vec2i(0)) || any(q >= dims) { continue; }
                budget = max(budget, textureLoad(budgets, q, 0, 0).r);
            }
        }
        total += select(0u, 1u, budget > k);
    }
    return total;
}

@fragment
fn fs_vgsf_debug(in: VsOut) -> @location(0) vec4f {
    let p = vec2i(in.pos.xy);
    let m = textureLoad(moments, p, 0);
    let g = textureLoad(guide, p, 0);
    let pen = textureLoad(penumbra, p, 0).xy;
    let confidence = unpack2x16unorm(g.w).y;
    var value = 0.0;
    switch u32(frame.params.y) {
        case 69u: { value = textureLoad(raw_visibility, p, 0).r; }
        case 70u: { value = sqrt(clamp(m.z * 4.0, 0.0, 1.0)); }
        case 71u: { value = m.w / f32(max(config.x, 1u)); }
        case 72u: { value = confidence; }
        case 73u: { value = select(0.0, 1.0, m.w == 1.0 && confidence == 0.0); }
        case 74u: { value = pen.y / 32.0; }
        case 75u: { value = select(0.0, 1.0, executed_iterations(p) > 0u); }
        case 76u: { value = f32(executed_iterations(p)) / 5.0; }
        case 77u: { value = max(pen.x, 0.0) / (1.0 + max(pen.x, 0.0)); }
        default: {}
    }
    return vec4f(vec3f(clamp(value, 0.0, 1.0)), 1.0);
}
