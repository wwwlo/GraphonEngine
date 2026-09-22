// Фуллскрин-копия промежуточного таргета композита в свопчейн.
// При масштабе рендера < 1 — апсемпл Catmull-Rom (дефолт Flax),
// при нативе — обычная билинейная выборка.

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,
    misc: vec4f,
    sun_dir: vec4f,
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,
    fog: vec4f,         // x = density, y = falloff, z = tan_half, w = render_scale
    post: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> VsOut {
    var p = array<vec2f, 3>(vec2f(-1.0, -3.0), vec2f(3.0, 1.0), vec2f(-1.0, 1.0));
    let xy = p[vi];
    var out: VsOut;
    out.pos = vec4f(xy, 0.0, 1.0);
    out.uv = vec2f(xy.x * 0.5 + 0.5, 0.5 - xy.y * 0.5);
    return out;
}

// Веса Catmull-Rom для смещения f ∈ [0,1) (4 соседа).
fn cr_weight(f: f32) -> vec4f {
    let x = f;
    let x2 = x * x;
    let x3 = x2 * x;
    return vec4f(
        -0.5 * x3 + x2 - 0.5 * x,
        1.5 * x3 - 2.5 * x2 + 1.0,
        -1.5 * x3 + 2.0 * x2 + 0.5 * x,
        0.5 * x3 - 0.5 * x2,
    );
}

fn sample_catmull_rom(uv: vec2f) -> vec3f {
    let dims = vec2f(textureDimensions(src));
    let src_pos = uv * dims - 0.5;
    let base = floor(src_pos);
    let f = fract(src_pos);
    let wx = cr_weight(f.x);
    let wy = cr_weight(f.y);
    let dims_i = vec2i(dims);

    var sum = vec3f(0.0);
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let off = vec2i(i32(i) - 1, i32(j) - 1);
            let coord = clamp(vec2i(base) + off, vec2i(0), dims_i - vec2i(1));
            let c = textureLoad(src, coord, 0).rgb;
            sum += c * (wx[i] * wy[j]);
        }
    }
    return sum;
}

@fragment
fn fs_blit(in: VsOut) -> @location(0) vec4f {
    if (frame.fog.w < 0.999) {
        return vec4f(sample_catmull_rom(in.uv), 1.0);
    }
    return textureSample(src, src_sampler, in.uv);
}
