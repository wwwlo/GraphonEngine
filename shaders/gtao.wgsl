// GTAO (ground-truth ambient occlusion) — compute, полное разрешение.
// Эталон: GameTechDev/XeGTAO (MIT): горизонты-косинусы от оси взгляда в
// 9 срезах × 3 шага (двусторонние сэмплы), интеграл iarc0+iarc1.
// Заменяет прежний фрагментный SSAO (16 точек полусферы) — затемнение
// щелей/стыков физичнее при сопоставимом бюджете. Шум сглаживают 2 итерации
// edge-aware 3×3-денойза и TAA (в самом XeGTAO temporal-пасса нет).
// Отличия от эталона: нормали из GBuffer1 вместо реконструкции из глубины
// (у GE они уже есть, view-space); позиция сэмпла — наш хелпер
// frustum_ray_view × linear_depth; шум от МИРОВОЙ позиции (не плывёт при
// движении камеры). Горизонты — от ОСИ ВЗГЛЯДА, как в эталоне: кадр от
// нормали (тангент-версия) вырождается на скользящих камерах — окклюдеры
// дальней стороны попадают в зону cos²≈0 (examples/gtao_replay.rs, сценарий
// grazing: GT 0.63, тангент 1.00, порт эталона 0.81).

#import "common.wgsl"
#import "triangle_query.wgsl"

// --- group(1): bgl_gtao_main (b0-b2) и bgl_gtao_denoise (b0, b3, b4) ---

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var ao_raw_out: texture_storage_2d<rgba8unorm, write>;
@group(1) @binding(3) var g_depth_pyramid: texture_2d<f32>;
@group(1) @binding(4) var ao_in: texture_storage_2d<rgba8unorm, read>;
@group(1) @binding(5) var ao_filtered_out: texture_storage_2d<rgba8unorm, write>;

// Дефолты XeGTAO.h (MIT); радиус/сила/степень — из узла «Мир» (frame.gtao,
// дефолты DEFAULT_GTAO_RADIUS/INTENSITY/POWER в snapshot.rs).
const GTAO_SLICES = 9.0;
const GTAO_STEPS = 3.0;
const GTAO_RADIUS_MULT = 1.457;
const GTAO_DISTRIBUTION_POWER = 2.0;
const GTAO_FALLOFF_RANGE = 0.615;
const GTAO_THIN_OCCLUDER = 0.0;
const GTAO_PI = 3.14159265;
const GTAO_DENOISE_BETA = 1.2;
const GTAO_DEPTH_MIP_OFFSET = 3.3; // XE_GTAO_DEFAULT_DEPTH_MIP_SAMPLING_OFFSET

// Глубина сэмпла со стабилизацией (эталон XeGTAO): мип пирамиды выбирается
// по размеру смещения в пикселях — дальние сэмплы читают усреднённую
// глубину и не шумят от квантования Depth32Float (иначе AO ползёт от
// движения камеры и не сидит под объектами).
fn sample_depth_stabilized(sample_uv: vec2f, offset_px: f32) -> f32 {
    let mip = clamp(
        floor(log2(max(offset_px, 1.0)) - GTAO_DEPTH_MIP_OFFSET),
        0.0,
        f32(textureNumLevels(g_depth_pyramid) - 1u),
    );
    let mip_u = u32(mip);
    let dims = textureDimensions(g_depth_pyramid, mip_u);
    let pix = clamp(vec2i(sample_uv * vec2f(dims)), vec2i(0), vec2i(dims) - vec2i(1));
    return textureLoad(g_depth_pyramid, pix, mip_u).x;
}

// MainPass: интеграл видимости → ao_raw (1 = открыто).
// Порт XeGTAO.hlsli: горизонты — косинусы от viewVec (больший косинус =
// горизонт ближе к оси взгляда = сильнее закрывает), знаковый угол нормали
// n = signNorm·acos(cosNorm), вес подмешивает горизонт к касательной своей
// стороны, видимость — antiderivative iarc0+iarc1 (line 27-28 статьи).
// Значения >1 (открытый пол на скользящих нормалях) сатурируются rgba8 —
// так же живёт эталон. Проверено CPU-реплеем (examples/gtao_replay.rs)
// на топ-дауне и гразинге против брутфорса полусферы.
@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(g_depth);
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    let pix = vec2i(gid.xy);
    let uv = (vec2f(gid.xy) + vec2f(0.5)) / vec2f(dims);
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        textureStore(ao_raw_out, pix, vec4f(1.0)); // небо не затеняем
        return;
    }
    // SSAO выключен (узел «Мир»): карта открыта, без интеграла. Денойз
    // пропускает константу 1 как есть; rt.ssao = 1 = без затемнения.
    if (frame.gtao.x < 0.5) {
        textureStore(ao_raw_out, pix, vec4f(1.0));
        return;
    }

    // view_pos, а не ray×depth inline: ортокамера добавляет per-pixel origin.
    var p_view = view_pos(uv, depth);
    // Наддув приёмника к камере (эталон: viewspaceZ *= 0.99999) — убирает
    // само-затенение от неточности глубины в его же пикселе.
    p_view = p_view * 0.99999;
    let n_view = g1_normal(textureLoad(g_normal_rough, pix, 0));

    // Sticky-шум: угол первого среза от мировой позиции точки.
    let world = (frame.inv_view * vec4f(p_view, 1.0)).xyz;
    let noise = hash12(vec2f(
        dot(world, vec3f(0.9873, 0.1618, 0.5492)),
        dot(world, vec3f(0.3998, 0.8341, 0.2743)),
    ));

    // Opt-in RTAO replaces the horizon integral; the existing depth-aware
    // filter, intensity and power retain their public meaning.
    if (frame.gtao.x > 1.5 && rt_enabled()) {
        let normal=normalize((frame.inv_view*vec4f(n_view,0.0)).xyz);
        let tangent=normalize(cross(select(vec3f(0.0,1.0,0.0),vec3f(1.0,0.0,0.0),abs(normal.y)>0.99),normal));
        let bitangent=cross(normal,tangent);
        var visible=0.0;
        for(var i=0u;i<4u;i+=1u) {
            let u=(f32(i)+0.5)/4.0;
            let phi=6.28318530718*fract(noise+f32(i)*0.61803398875);
            let dir=tangent*(sqrt(u)*cos(phi))+bitangent*(sqrt(u)*sin(phi))+normal*sqrt(1.0-u);
            let ray=rt_ray(world+normal*0.002,dir,frame.gtao.y,RT_GEOMETRY_MASK);
            visible+=select(1.0,0.0,trace_any(ray));
        }
        let v=max(pow(1.0-clamp((1.0-visible*0.25)*frame.gtao.z,0.0,1.0),frame.gtao.w),0.03);
        textureStore(ao_raw_out,pix,vec4f(v,v,v,1.0));
        return;
    }
    let view_vec = normalize(-p_view);
    let view_z = max(-p_view.z, 1e-3);
    let dims_f = vec2f(dims);
    // Размер пикселя в мировых метрах на дистанции view_z (по X).
    // Ортокамера: след постоянен — без умножения на view_z.
    let pixel_world = select(
        2.0 * view_z * frame.fog.z * frame.misc.z / dims_f.x,
        2.0 * frame.fog.z * frame.misc.z / dims_f.x,
        frame.gi_accum.w > 0.5,
    );
    let effect_radius = frame.gtao.y * GTAO_RADIUS_MULT;
    let screenspace_radius = effect_radius / max(pixel_world, 1e-5);
    // falloff XeGTAO: полный вес до 0.385·R, ноль на R.
    let falloff_range = GTAO_FALLOFF_RANGE * effect_radius;
    let falloff_from = effect_radius - falloff_range;
    let falloff_mul = -1.0 / falloff_range;
    let falloff_add = falloff_from / falloff_range + 1.0;
    let t_min = 1.3 * pixel_world; // не сэмплировать центральный пиксель

    var visibility = 0.0;
    for (var k = 0.0; k < GTAO_SLICES; k += 1.0) {
        let phi = (k + noise) * GTAO_PI / GTAO_SLICES;
        let direction_vec = vec3f(cos(phi), sin(phi), 0.0);
        let ortho_dir = direction_vec - view_vec * dot(direction_vec, view_vec);
        let ortho_len = length(ortho_dir);
        if (ortho_len < 1e-5) {
            continue;
        }
        let ortho_unit = ortho_dir / ortho_len;
        let axis_vec = normalize(cross(ortho_unit, view_vec));
        let norm_proj = n_view - axis_vec * dot(n_view, axis_vec);
        let proj_len = length(norm_proj);
        if (proj_len < 1e-4) {
            continue; // нормаль вдоль axisVec — срез не несёт вклада
        }
        // Знаковый угол нормали от оси взгляда в кадре среза (line 13-15 эталона).
        let sign_norm = select(-1.0, 1.0, dot(ortho_unit, norm_proj) >= 0.0);
        let cos_norm = clamp(dot(norm_proj, view_vec) / proj_len, 0.0, 1.0);
        let n = sign_norm * acos(cos_norm);
        // Касательные-горизонты: предел «открыто» своей стороны (line 16 эталона).
        let low_horizon_cos0 = cos(n + GTAO_PI * 0.5);
        let low_horizon_cos1 = cos(n - GTAO_PI * 0.5);
        var horizon_cos0 = low_horizon_cos0;
        var horizon_cos1 = low_horizon_cos1;
        for (var j = 0.0; j < GTAO_STEPS; j += 1.0) {
            // Декоррелированный шаг (эталон): золотое сечение по (срез, шаг).
            let step_noise = fract(noise + (k + j * GTAO_STEPS) * 0.618034);
            let t = max(
                effect_radius * pow((j + step_noise) / GTAO_STEPS, GTAO_DISTRIBUTION_POWER),
                t_min,
            );
            // Двусторонний сэмпл: ±t вдоль среза (зеркало, как в XeGTAO).
            for (var side = -1.0; side <= 1.0; side += 2.0) {
                let sample_uv = project_to_uv(p_view + direction_vec * (t * side));
                if (sample_uv.x < 0.0 || sample_uv.x > 1.0 || sample_uv.y < 0.0 || sample_uv.y > 1.0) {
                    continue;
                }
                let s_depth = sample_depth_stabilized(
                    sample_uv,
                    t / pixel_world, // смещение сэмпла в пикселях — выбор мипа
                );

                if (s_depth >= 1.0) {
                    continue;
                }
                let q_view = view_pos(sample_uv, s_depth);
                let delta = q_view - p_view;
                // Тонкие окклюдеры: искажение z-компоненты (компенсация 0.0 —
                // нейтральна, knob на будущее).
                let dist = length(delta * vec3f(1.0, 1.0, 1.0 + GTAO_THIN_OCCLUDER));
                if (dist < 1e-4) {
                    continue;
                }
                let weight = clamp(dist * falloff_mul + falloff_add, 0.0, 1.0);
                // Горизонт-косинус от оси взгляда; вес подмешивает горизонт к
                // касательной стороны сэмпла (line ~26 эталона).
                let shc = dot(delta / dist, view_vec);
                if (side > 0.0) {
                    horizon_cos0 = max(horizon_cos0, mix(low_horizon_cos0, shc, weight));
                } else {
                    horizon_cos1 = max(horizon_cos1, mix(low_horizon_cos1, shc, weight));
                }
            }
        }
        // Фидж эталона против лёгкого пере затемнения на крутых склонах.
        let proj_fudge = mix(proj_len, 1.0, 0.05);
        // Интеграл cos²(θ−n) между горизонтами (line 27-28 эталона).
        let h0 = -acos(clamp(horizon_cos1, -1.0, 1.0));
        let h1 = acos(clamp(horizon_cos0, -1.0, 1.0));
        let iarc0 = (cos_norm + 2.0 * h0 * sin(n) - cos(2.0 * h0 - n)) / 4.0;
        let iarc1 = (cos_norm + 2.0 * h1 * sin(n) - cos(2.0 * h1 - n)) / 4.0;
        visibility += proj_fudge * (iarc0 + iarc1);
    }

    var v = clamp(visibility / GTAO_SLICES, 0.0, 1.0);
    // Игровая сила (frame.gtao.z, дефолт DEFAULT_GTAO_INTENSITY): физичный
    // GTAO на разреженных сценах даёт 5-15% — усиливаем.
    v = 1.0 - clamp((1.0 - v) * frame.gtao.z, 0.0, 1.0);
    // Фейд дальнего поля (эталон): маленький экранный радиус → к открытому.
    v = clamp(v + clamp((10.0 - screenspace_radius) / 100.0, 0.0, 1.0) * 0.5, 0.0, 1.0);
    v = max(pow(v, frame.gtao.w), 0.03);
    textureStore(ao_raw_out, pix, vec4f(v, v, v, 1.0));
}

// Denoise: edge-aware 3×3 по XeGTAO_Denoise — веса граней из глубины,
// диагонали приглушены (0.85·0.5), центр держит beta (финал 1.2, пром. /5).
fn denoise_core(gid: vec3<u32>, beta: f32) {
    let dims = textureDimensions(g_depth);
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    let pix = vec2i(gid.xy);
    let z_c = linear_depth(textureLoad(g_depth, pix, 0));
    let center = textureLoad(ao_in, pix).r;

    var sum = 0.0;
    var wsum = 0.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            if (dx == 0 && dy == 0) {
                continue;
            }
            let n = pix + vec2i(dx, dy);
            if (n.x < 0 || n.y < 0 || n.x >= i32(dims.x) || n.y >= i32(dims.y)) {
                continue;
            }
            let z_n = linear_depth(textureLoad(g_depth, n, 0));
            // Упрощение эталона: относительная разность глубин без наклонной
            // коррекции; допуск ~2.5% — грань «рвёт» блюр на силуэтах.
            let edge = clamp(1.25 - abs(z_n - z_c) / max(z_c, 1e-3) / 0.025, 0.0, 1.0);
            let diag = select(1.0, 0.5 * 0.85, dx != 0 && dy != 0);
            let w = diag * edge;
            sum += w * textureLoad(ao_in, n).r;
            wsum += w;
        }
    }
    sum += beta * center;
    wsum += beta;
    let ao = sum / max(wsum, 1e-4);
    textureStore(ao_filtered_out, pix, vec4f(ao, ao, ao, 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn cs_denoise(@builtin(global_invocation_id) gid: vec3<u32>) {
    denoise_core(gid, GTAO_DENOISE_BETA / 5.0);
}

@compute @workgroup_size(8, 8, 1)
fn cs_denoise_final(@builtin(global_invocation_id) gid: vec3<u32>) {
    denoise_core(gid, GTAO_DENOISE_BETA);
}
