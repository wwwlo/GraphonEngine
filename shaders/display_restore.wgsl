// Final display-referred luminance restoration, shared by native and scaled output.
// 'src' carries manually encoded RGB; compose UI only AFTER this filter.
fn restore_explicit() -> bool {
    return frame.params.y == 0.0 && post.sharpen_deblur.x >= 1.0;
}

fn restore_luma(rgb: vec3f) -> f32 {
    return dot(rgb, vec3f(0.2126, 0.7152, 0.0722));
}

fn restore_luma_at(uv: vec2f, half_texel: vec2f) -> f32 {
    return restore_luma(textureSampleLevel(src, src_sampler,
        clamp(uv, half_texel, vec2f(1.0) - half_texel), 0.0).rgb);
}

fn restore_display(uv: vec2f) -> vec4f {
    let source = textureSampleLevel(src, src_sampler, uv, 0.0);
    let params = post.sharpen_deblur;
    if params.x < 2.0 || params.y <= 0.0 { return source; }

    let texel = 1.0 / vec2f(textureDimensions(src));
    let dx = vec2f(params.z * texel.x, 0.0);
    let dy = vec2f(0.0, params.z * texel.y);
    let half_texel = texel * 0.5;
    let c = restore_luma(source.rgb);
    let cross = vec4f(restore_luma_at(uv - dx, half_texel), restore_luma_at(uv + dx, half_texel),
                      restore_luma_at(uv - dy, half_texel), restore_luma_at(uv + dy, half_texel));
    let lo = min(c, min(min(cross.x, cross.y), min(cross.z, cross.w)));
    let hi = max(c, max(max(cross.x, cross.y), max(cross.z, cross.w)));
    let span = hi - lo;
    if span <= params.w || c < 0.00001 { return source; }

    let sum1 = dot(cross, vec4f(1.0));
    let h = (4.0 * c - sum1) * 0.125;
    var detail = 1.30 * h; // Conservative five-tap unsharp mask.
    if params.x >= 3.0 {
        // Estimate I from B*I for a discrete symmetric PSF B (centre 1/4,
        // four axial neighbours 3/16 each). H=1-B. Truncate the inverse
        // (1-H)^-1 to 1+H+H^2: the second-order term needs 13 taps in all.
        // No guessed high-frequency data beyond this finite model.
        let diagonals = restore_luma_at(uv - dx - dy, half_texel) + restore_luma_at(uv - dx + dy, half_texel)
                      + restore_luma_at(uv + dx - dy, half_texel) + restore_luma_at(uv + dx + dy, half_texel);
        let ring2 = restore_luma_at(uv - 2.0 * dx, half_texel) + restore_luma_at(uv + 2.0 * dx, half_texel)
                  + restore_luma_at(uv - 2.0 * dy, half_texel) + restore_luma_at(uv + 2.0 * dy, half_texel);
        let h2 = (20.0 * c - 8.0 * sum1 + 2.0 * diagonals + ring2) / 64.0;
        detail = 1.5 * h + 2.25 * h2;
    }
    // Noise gating and local-range projection regularize the inverse. No new
    // extrema around a sharp step; scaling all channels equally avoids colour halos.
    let reliability = smoothstep(params.w, params.w + max(2.0 / 255.0, 0.5 * params.w), span);
    let y = clamp(c + params.y * reliability * detail, lo, hi);
    let headroom = 1.0 / max(0.00001, max(source.r, max(source.g, source.b)));
    return vec4f(source.rgb * min(y / c, headroom), source.a);
}
