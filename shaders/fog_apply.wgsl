// Интеграция тумана по лучу: march по срезам фроксель-объёма,
// inscatter с транссмиттансом. Пишет fogged = T·scene + Σ inscatter.
// Небо (depth=1) тоже туманится — атмосферная перспектива.

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,
    misc: vec4f,        // near, far, aspect, shadow_debug
    sun_dir: vec4f,
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,
    fog: vec4f,
    post: vec4f,        // cas_strength, ssr, 0, 0
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var volume: texture_3d<f32>;
@group(1) @binding(1) var vol_sampler: sampler;
@group(1) @binding(2) var g_depth: texture_depth_2d;
@group(1) @binding(3) var scene: texture_2d<f32>;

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

@fragment
fn fs_fog_apply(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);

    let near = frame.misc.x;
    let far = frame.misc.y;
    let vol_slices = f32(textureDimensions(volume).z);

    // Глубина конца луча: фрагмент или бесконечность (небо).
    var frag_view_z = far;
    if (depth < 1.0) {
        frag_view_z = near * far / (far - depth * (far - near));
    }
    let frag_nd = (frag_view_z - near) / (far - near);

    var inscatter = vec3f(0.0);
    var transmittance = 1.0;
    for (var i = 0; i < i32(vol_slices); i++) {
        let nd0 = f32(i) / vol_slices;
        let nd1 = f32(i + 1) / vol_slices;
        // Сегмент луча внутри среза (отсечение до глубины фрагмента).
        let s0 = max(nd0, 0.0);
        let s1 = min(nd1, frag_nd);
        let seg_nd = s1 - s0;
        if (seg_nd <= 0.0) {
            continue;
        }

        let froxel = textureSampleLevel(
            volume,
            vol_sampler,
            vec3f(in.uv, (f32(i) + 0.5) / vol_slices),
            0.0,
        );
        let seg_meters = seg_nd * (far - near);
        inscatter += transmittance * froxel.rgb * seg_meters;
        transmittance *= exp(-froxel.a * seg_meters);
    }

    let color = textureSampleLevel(scene, vol_sampler, in.uv, 0).rgb;
    return vec4f(transmittance * color + inscatter, 1.0);
}
