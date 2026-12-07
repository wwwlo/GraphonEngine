// Standalone fullscreen R8 resolve; no legacy TAA or spatial feedback.
struct VsOut {
    @builtin(position) pos: vec4f,
}

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> VsOut {
    let points = array<vec2f, 3>(vec2f(-1.0, -3.0), vec2f(3.0, 1.0), vec2f(-1.0, 1.0));
    return VsOut(vec4f(points[vi], 0.0, 1.0));
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var guide: texture_2d<u32>;

@fragment
fn fs_spatial(in: VsOut) -> @location(0) f32 {
    return clamp(textureLoad(source, vec2i(in.pos.xy), 0).x, 0.0, 1.0);
}

@fragment
fn fs_temporal(in: VsOut) -> @location(0) f32 {
    return unpack2x16unorm(textureLoad(guide, vec2i(in.pos.xy), 0).w).x;
}
