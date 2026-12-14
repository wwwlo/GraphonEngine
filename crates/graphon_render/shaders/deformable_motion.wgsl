// Rasterizes deformation-only motion vectors after GBuffer/Forward depth.
// Previous and current final positions are sampled per VERTEX, not estimated
// from prev_model alone. Output convention: NDC current - previous, matching TAA.
struct Frame {
    current_view_proj: mat4x4<f32>,
    previous_view_proj: mat4x4<f32>,
    current_model: mat4x4<f32>,
    previous_model: mat4x4<f32>,
    coverage: vec4f, // x = per-material transparency coverage
};
@group(0) @binding(0) var<uniform> matrices: Frame;

struct VertexOut {
    @invariant @builtin(position) clip: vec4<f32>,
    @location(0) current_clip: vec4<f32>,
    @location(1) previous_clip: vec4<f32>,
    @location(2) @interpolate(linear) alpha: f32,
};

@vertex fn vs_main(
    @location(0) current: vec3<f32>,
    @location(7) previous: vec4<f32>,
    @location(6) color: vec4f,
) -> VertexOut {
    let now = matrices.current_view_proj * matrices.current_model * vec4<f32>(current, 1.0);
    let old = matrices.previous_view_proj * matrices.previous_model * vec4<f32>(previous.xyz, 1.0);
    var out: VertexOut;
    out.clip = now;
    out.current_clip = now;
    out.previous_clip = old;
    out.alpha = clamp(color.a * matrices.coverage.x, 0.0, 1.0);
    return out;
}

fn velocity(input: VertexOut) -> vec2f {
    // Interpolate clip coordinates before perspective division.
    let now = input.current_clip;
    let old = input.previous_clip;
    let a = now.xy / max(now.w, 0.000001);
    let b = old.xy / max(old.w, 0.000001);
    return select(vec2<f32>(0.0), clamp(a - b, vec2<f32>(-2.0), vec2<f32>(2.0)), now.w > 0.0 && old.w > 0.0);
}

@fragment fn fs_main(input: VertexOut) -> @location(0) vec2f {
    return velocity(input);
}

@fragment fn fs_transparent(input: VertexOut) -> @location(0) vec4f {
    return vec4f(velocity(input), 0.0, input.alpha);
}
