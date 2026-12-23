// Fixed-size prefix shared with cs_commands: (vertex_count, instance_count,
// first_vertex, first_instance) in banks 0=Sorted, 1..K=fragment ranks.
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var<uniform> gates: array<vec4u, 9>;

struct Output {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_gate(@builtin(vertex_index) vi: u32, @builtin(instance_index) bank: u32) -> Output {
    // All three vertices outside +X/+Y: no fragments, writes or sampling.
    // Bind once per generation and draw directly with first_instance=bank.
    if gates[bank].y == 0u {
        return Output(vec4f(2.0, 2.0, 0.0, 1.0), vec2f(0.0));
    }
    // Same geometry, interpolation and orientation as common::vs_fullscreen.
    var p = array<vec2f, 3>(vec2f(-1.0, -3.0), vec2f(3.0, 1.0), vec2f(-1.0, 1.0));
    let xy = p[vi];
    return Output(vec4f(xy, 0.0, 1.0), vec2f(xy.x * 0.5 + 0.5, 0.5 - xy.y * 0.5));
}

@fragment
fn fs_copy(in: Output) -> @location(0) vec4f {
    return textureLoad(source, vec2i(in.pos.xy), 0);
}

@fragment
fn fs_mip(in: Output) -> @location(0) vec4f {
    // Exact legacy fs_blit_linear, including odd extents, clamp and filtering.
    return textureSample(source, linear_sampler, in.uv);
}
