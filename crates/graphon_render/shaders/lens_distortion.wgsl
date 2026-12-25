// The source is already display-encoded. Warp all four channels together; do not
// change exposure or composite a second copy into temporal history.
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear_clamp: sampler;
// (optical center.xy, radial coefficient, inverse crop * inverse zoom).
@group(0) @binding(2) var<uniform> optics: vec4f;

@vertex fn vs_fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let v = array<vec2f,3>(vec2f(-1., -1.), vec2f(3., -1.), vec2f(-1., 3.));
    return vec4f(v[i], 0., 1.);
}

@fragment fn fs_distortion(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let dims = vec2f(textureDimensions(source));
    let center = optics.xy * dims;
    let offset = pos.xy - center;
    // Pixel-space radius keeps equal horizontal and vertical radii optically
    // equal, including widescreen/portrait and off-axis projection. r² <= 1.
    let far_corner = max(center, dims - center);
    let r2 = dot(offset, offset) / dot(far_corner, far_corner);
    let sample_uv = (center + offset * ((1. + optics.z * r2) * optics.w)) / dims;
    if any(sample_uv < vec2f(0.)) || any(sample_uv > vec2f(1.)) {
        return vec4f(0.,0.,0.,1.); // Never smear the outermost texels into a border.
    }
    return textureSampleLevel(source, linear_clamp, sample_uv, 0.);
}
