// Интеграция тумана по лучу: march по срезам фроксель-объёма,
// inscatter с транссмиттансом. Пишет fogged = T·scene + Σ inscatter.
// Небо (depth=1) тоже туманится — атмосферная перспектива.

#import "common.wgsl"

@group(1) @binding(0) var volume: texture_3d<f32>;
@group(1) @binding(1) var vol_sampler: sampler;
@group(1) @binding(2) var g_depth: texture_depth_2d;
@group(1) @binding(3) var scene: texture_2d<f32>;

@fragment
fn fs_fog_apply(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);

    let far = frame.misc.y;
    let vol_slices = f32(textureDimensions(volume).z);

    // HDRI-небо не туманим: equirect-карта несёт собственную атмосферу,
    // двойная перспектива заливала горизонт в молоко. Процедурное небо
    // (depth=1 при frame.sky.x == 0) туманится, как раньше.
    if (frame.sky.x > 0.0 && depth >= 1.0) {
        let sky = textureSampleLevel(scene, vol_sampler, in.uv, 0).rgb;
        return vec4f(sky, 1.0);
    }

    // Глубина конца луча: фрагмент или бесконечность (небо).
    var frag_view_z = far;
    if (depth < 1.0) {
        frag_view_z = linear_depth(depth);
    }
    let frag_nd = (frag_view_z - frame.misc.x) / (far - frame.misc.x);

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
        let seg_meters = seg_nd * (far - frame.misc.x);
        inscatter += transmittance * froxel.rgb * seg_meters;
        transmittance *= exp(-froxel.a * seg_meters);
    }

    let color = textureSampleLevel(scene, vol_sampler, in.uv, 0).rgb;
    return vec4f(transmittance * color + inscatter, 1.0);
}
