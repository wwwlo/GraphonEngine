// Copy the capture face without a second reflection: its projection already
// matches hardware cube addressing. The source and destination are distinct.
#import "common.wgsl"

@group(1) @binding(0) var src_tex: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

@fragment
fn fs_probe_face_blit(in: VsOut) -> @location(0) vec4f {
    let uv = in.uv;
    return vec4f(textureSampleLevel(src_tex, src_sampler, uv, 0.0).rgb, 1.0);
}
