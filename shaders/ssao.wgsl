// SSAO: полусферическое затенение по глубине + view-нормалям (фаза 2а).
// 16 сэмплов полусферы, повёрнутых per-pixel хэшем; вывод R8 (1 = открыт).

#import "common.wgsl"

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var linear_sampler: sampler;

@fragment
fn fs_ssao(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return vec4f(1.0); // небо не затеняем
    }

    let p_view = view_pos(in.uv, depth);
    let n_view = oct_decode(textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0).xy);

    // Базис вокруг нормали.
    let up = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(n_view.z) > 0.9);
    let tangent = normalize(cross(up, n_view));
    let bitangent = cross(n_view, tangent);

    // Шум привязан к МИРУ (две почти ортогональные проекции точки вместо
    // экранного pix): при движении камеры точка поверхности сохраняет свой
    // поворот сэмплов — паттерн AO не «плывёт» по геометрии.
    let world = (frame.inv_view * vec4f(p_view, 1.0)).xyz;
    let angle = hash12(vec2f(
        dot(world, vec3f(0.9873, 0.1618, 0.5492)),
        dot(world, vec3f(0.3998, 0.8341, 0.2743)),
    )) * 6.2831853;

    // Радиус в view-пространстве (0.5 м — контактные тени тест-сцены).
    let radius = 0.5;
    var occlusion = 0.0;
    let sample_count = 16;

    for (var i = 0; i < sample_count; i++) {
        // Детерминированная точка полусферы (спираль Фибоначчи),
        // провернутая на шумовой угол.
        let fi = f32(i);
        let cos_t = 1.0 - (fi + 0.5) / f32(sample_count);
        let sin_t = sqrt(max(0.0, 1.0 - cos_t * cos_t));
        let phi = fi * 2.399963 + angle;
        var dir = vec3f(cos(phi) * sin_t, sin(phi) * sin_t, cos_t);

        // Поворот в базис нормали.
        let sample_dir = normalize(tangent * dir.x + bitangent * dir.y + n_view * dir.z);
        let sample_view = p_view + sample_dir * radius;

        // Проекция сэмпла на экран.
        let sample_uv = project_to_uv(sample_view);
        if (sample_uv.x < 0.0 || sample_uv.x > 1.0 || sample_uv.y < 0.0 || sample_uv.y > 1.0) {
            continue;
        }
        let s_pix = vec2i(sample_uv * vec2f(dims));
        let scene_depth = textureLoad(g_depth, s_pix, 0);
        if (scene_depth >= 1.0) {
            continue;
        }
        let scene_view_z = view_pos(sample_uv, scene_depth).z;

        // Сэмпл ближе поверхности → перекрыт (view z отрицательный к камере, RH).
        let range_check = abs(p_view.z - scene_view_z) < radius * 2.5;
        if (scene_view_z > sample_view.z + 0.01 && range_check) {
            occlusion += 1.0;
        }
    }

    let ao = 1.0 - occlusion / f32(sample_count);
    return vec4f(clamp(ao, 0.0, 1.0), 0.0, 0.0, 1.0);
}
