// Identity resolve between distinct SH sets, without filtering or normalization.
#import "gi_sh_mrt.wgsl"

@group(0) @binding(0) var source_l00: texture_2d<f32>;
@group(0) @binding(1) var source_y: texture_2d<f32>;
@group(0) @binding(2) var source_z: texture_2d<f32>;
@group(0) @binding(3) var source_x: texture_2d<f32>;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    let positions = array<vec2f, 3>(vec2f(-1.0, -3.0), vec2f(3.0, 1.0), vec2f(-1.0, 1.0));
    return vec4f(positions[vi], 0.0, 1.0);
}

@fragment
fn fs_gi_sh_copy(@builtin(position) position: vec4f) -> GiShMrt {
    let pixel = vec2i(position.xy);
    return GiShMrt(
        textureLoad(source_l00, pixel, 0),
        textureLoad(source_y, pixel, 0),
        textureLoad(source_z, pixel, 0),
        textureLoad(source_x, pixel, 0),
    );
}
