// Применение GI (фаза 3): reflect + косинус-иррадианс (¼ res) → gi_applied.
// Классический косинус-боссинг: indirect = irradiance × albedo × k.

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
    fog: vec4f,         // x = плотность
    post: vec4f,        // x = cas_strength, y = ssr
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var scene: texture_2d<f32>;   // reflect
@group(1) @binding(1) var gi: texture_2d<f32>;      // ¼ res иррадианс
@group(1) @binding(2) var g_albedo: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var linear_sampler: sampler;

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

// 4-тент билатерального апсемпла ¼-буфера: вес по разнице глубин центра
// и соседа (соседняя глубина берётся из полного depth-буфера).
fn gi_bilateral(uv: vec2f, depth_center: f32) -> vec3f {
    let gi_dims = vec2f(textureDimensions(gi));
    let texel = 1.0 / gi_dims;
    var sum = vec3f(0.0);
    var total = 0.0;
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            let off = vec2f(f32(i), f32(j)) * texel - texel * 0.25;
            let tap_uv = uv + off;
            let tap = textureSampleLevel(gi, linear_sampler, tap_uv, 0).rgb;

            let d_uv = clamp(tap_uv, vec2f(0.0), vec2f(1.0));
            let d_dims = vec2f(textureDimensions(g_depth));
            let d_pix = vec2i(d_uv * d_dims);
            let d_tap = textureLoad(g_depth, d_pix, 0);

            let view_z = frame.misc.x * frame.misc.y
                / max(frame.misc.y - d_tap * (frame.misc.y - frame.misc.x), 1e-5);
            let view_z_c = frame.misc.x * frame.misc.y
                / max(frame.misc.y - depth_center * (frame.misc.y - frame.misc.x), 1e-5);

            let diff = abs(view_z - view_z_c);
            let w = 1.0 - clamp(diff / (0.15 * max(view_z, 0.5)), 0.0, 1.0);
            sum += tap * w;
            total += w;
        }
    }
    // Все соседи за силуэтом — берём просто ближайший (хуже не станет).
    if (total < 0.01) {
        return textureSampleLevel(gi, linear_sampler, uv, 0).rgb;
    }
    return sum / total;
}

@fragment
fn fs_gi_apply(in: VsOut) -> @location(0) vec4f {
    let color = textureSampleLevel(scene, linear_sampler, in.uv, 0).rgb;
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return vec4f(color, 1.0); // небо не боссится
    }

    let albedo = textureSampleLevel(g_albedo, linear_sampler, in.uv, 0).rgb;
    // Depth-aware апсемпл ¼-буфера (фаза 4): 4 ближайших текселя, вес по
    // схожести глубины — свет не перетекает через силуэты (Tiny Glade).
    let irradiance = gi_bilateral(in.uv, depth);

    // Косинус-боссинг: k объединяет 1/π и интенсивность одного луча.
    // post.z — общий выключатель GI (GRAPHON_GI=0).
    let indirect = irradiance * albedo * 0.35 * frame.post.z;

    return vec4f(color + indirect, 1.0);
}
