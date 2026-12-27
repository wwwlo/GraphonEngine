// Композитный пост-пасс (урок Flax: всё в один фуллскрин-блит):
// exposure → ACES-fit (Stephen Hill) → виньетка. Он же — источник debug views.

#import "common.wgsl"

@group(1) @binding(0) var light_buffer: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(3) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(4) var g_metal: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;
@group(1) @binding(6) var ssao_tex: texture_2d<f32>;
@group(1) @binding(7) var velocity_tex: texture_2d<f32>;
@group(1) @binding(8) var mask_tex: texture_2d<u32>;
@group(1) @binding(9) var gi_tex: texture_2d<f32>;  // косинус-иррадианс ¼-res
@group(1) @binding(10) var shadow_vis: texture_2d<f32>; // накопленное поле теней
@group(1) @binding(11) var pt_display: texture_2d<f32>; // HDR-среднее path tracer'а
@group(1) @binding(12) var gi_applied_tex: texture_2d<f32>; // сцена + indirect (полное разрешение)
// Пост-полировка накопителя (фаза 5h): при frame.shadows.w > 0.5 читается
// pol_b вместо pt_display.
@group(1) @binding(14) var pt_display_pol: texture_2d<f32>;
// Bloom up0 (½-res, пост-стек Beautify): адд в HDR до тонмапа, только mode 0.
@group(1) @binding(16) var bloom_tex: texture_2d<f32>;
// Состояние автоэкспозиции (adapted пишет compute-стадия exposure).
struct ExposureState {
    adapted: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
}
@group(1) @binding(17) var<storage, read> exposure_state: ExposureState;
// Lens flares (¼-res): anamorphic + sun ghosts, адд в HDR до тонмапа.
@group(1) @binding(18) var flare_tex: texture_2d<f32>;
// Пирамида глубины (этап 34b, R32Float — только textureLoad).
@group(1) @binding(19) var depth_pyramid_tex: texture_2d<f32>;
// Сырой LightBuffer мимо TAA (этап 34b): light_complexity и оверрайды 34c–34e.
@group(1) @binding(20) var light_raw: texture_2d<f32>;
@group(1) @binding(21) var sao_tex: texture_2d<f32>; // второй AO (GShade SAO)
// Атлас направленных теней (debug mode 47, аналог «Visualize Directional
// Atlas» Unity). Depth32Float нефильтруем — читаем textureLoad, как
// depth_pyramid (binding 19).
@group(1) @binding(22) var shadow_atlas: texture_depth_2d;
// SSR-карта (debug mode 48, rt.reflect): сцена + вклад SSR до GI/тумана.
@group(1) @binding(13) var reflect_tex: texture_2d<f32>;
// Маска промахов SSR (debug mode 49, rt.ssr_miss, R8Unorm): 1 = промах.
@group(1) @binding(15) var ssr_miss_tex: texture_2d<f32>;
// Планарное зеркало воды (debug mode 50, 960×540): зеркальный кадр
// из-под плоскости воды.
@group(1) @binding(23) var planar_reflect_tex: texture_2d<f32>;
@group(1) @binding(24) var contact_sun_debug: texture_2d<f32>;
@group(1) @binding(25) var contact_local_debug: texture_2d<u32>;

// ACES/грейд/виньетка (SG13e) переехали в common.wgsl: те же функции зовут
// шейдер-графовые ноды AcesTonemap/Grade/Vignette.

// Purkinje (Beautify): при яркости ниже порога — обесцвечивание и сдвиг в
// синий (скотопическое зрение); strength 0 — без изменений.
fn apply_purkinje(color: vec3f) -> vec3f {
    let luma = dot(color, vec3f(0.2126, 0.7152, 0.0722));
    let k = post.creative.x * saturate((post.creative.y - luma) / max(post.creative.y, 1e-4));
    let scotopic = luma * vec3f(0.62, 0.75, 1.35);
    return mix(color, scotopic, k);
}

// Daltonize (рецепт Daltonize.org, дейтеранопия): сдвиг красных/зелёных
// различий в читаемые дальтониками каналы; strength 0 — без изменений.
fn apply_daltonize(color: vec3f) -> vec3f {
    let sim = vec3f(
        dot(color, vec3f(0.625, 0.375, 0.0)),
        dot(color, vec3f(0.7, 0.3, 0.0)),
        dot(color, vec3f(0.0, 0.3, 0.7)),
    );
    let error = color - sim;
    var correction = vec3f(0.0);
    correction.g = 0.7 * error.r + error.g;
    correction.b = 0.7 * error.r + error.b;
    let fixed = clamp(color + correction, vec3f(0.0), vec3f(1.0));
    return mix(color, fixed, post.creative.z);
}

// === Оптика финального прохода (Beautify) ===================================
// (hash12 — из common.wgsl: зерно стабильно, без времени в сиде.)

// Хроматическая аберрация: пер-канальный радиальный сдвиг по радиусу²
// (волновая модель Beautify упрощена до RGB-сдвига); 0 — чистая выборка.
fn sample_hdr_ca(uv: vec2f) -> vec3f {
    let k = post.optics.x;
    if (k <= 0.0) {
        return textureSampleLevel(light_buffer, linear_sampler, uv, 0.0).rgb;
    }
    let off = (uv - 0.5) * (k * dot(uv - 0.5, uv - 0.5));
    var c: vec3f;
    c.r = textureSampleLevel(light_buffer, linear_sampler, uv - off, 0.0).r;
    c.g = textureSampleLevel(light_buffer, linear_sampler, uv, 0.0).g;
    c.b = textureSampleLevel(light_buffer, linear_sampler, uv + off, 0.0).b;
    return c;
}

// Ночное зрение: усиление слабого света, зелёный фосфор, строчки развёртки.
fn night_vision(hdr: vec3f, uv: vec2f) -> vec3f {
    let l = dot(hdr, vec3f(0.2126, 0.7152, 0.0722));
    var c = vec3f(0.15, 1.0, 0.3) * pow(max(l, 0.0), 0.5) * 3.0;
    c *= 0.85 + 0.15 * sin(uv.y * 720.0);
    c *= 0.9 + 0.2 * (hash12(uv * 512.0) - 0.5);
    return tonemap_aces(c);
}

// Тепловизор: яркость → градиент синий→красный + строчки (экранная
// дисторсия — вне v1).
fn thermal_vision(hdr: vec3f, uv: vec2f) -> vec3f {
    let t = saturate(dot(hdr, vec3f(0.2126, 0.7152, 0.0722)) * 0.6);
    var c = vec3f(
        smoothstep(0.25, 1.0, t),
        smoothstep(0.1, 0.8, t) * 0.6,
        smoothstep(0.4, 1.0, 1.0 - t) * 0.8,
    );
    c *= 0.85 + 0.15 * sin(uv.y * 720.0);
    return c;
}

// False color (этап 34): люминанс [0,1] → шкала jet синий→циан→зелёный→
// жёлтый→красный (та же семантика, что False Color в Unity/UE).
fn false_color_ramp(t0: f32) -> vec3f {
    let t = saturate(t0) * 4.0;
    let blue = vec3f(0.0, 0.0, 1.0);
    let cyan = vec3f(0.0, 1.0, 1.0);
    let green = vec3f(0.0, 1.0, 0.0);
    let yellow = vec3f(1.0, 1.0, 0.0);
    let red = vec3f(1.0, 0.0, 0.0);
    if (t < 1.0) {
        return mix(blue, cyan, t);
    }
    if (t < 2.0) {
        return mix(cyan, green, t - 1.0);
    }
    if (t < 3.0) {
        return mix(green, yellow, t - 2.0);
    }
    return mix(yellow, red, t - 3.0);
}

@fragment
fn fs_composite(in: VsOut) -> @location(0) vec4f {
    // mode — frame.params.y; нумерация задана в debug_view.rs (DebugView::mode):
    //   Кадр 0–5, Геометрия 6–8, Тени 9–10, GI 11–16, Трассировка 17–18,
    //   этап 34: Геометрия 20–22, Кадр 23–24, этап 34f: Пространства 34–38,
    //   gi_proxy — 43 (визуализация в gi_trace, показывается как 12–14),
    //   Отражения 48–51 (план Э1–Э5): ssr, ssr_miss, planar_reflection,
    //   glass_probe — ветки ниже, у текстур 13/15/23.
    //   Позиционные 22 и 34–38 — override-режимы: атрибут из интерполированного
    //   вариинга пишет gbuffer-пасс (реконструкция из глубины давала швы).
    let mode = i32(frame.params.y + 0.5);
    // Автоэкспозиция (Beautify): адаптированное значение вместо ручного.
    // Порог — AUTO_EXPOSURE_THRESHOLD (snapshot.rs); пасс exposure.rs гейтит
    // ту же ветку инверсным условием.
    let exposure = select(frame.params.z, exposure_state.adapted, post.exposure.x > 0.5);
    let hdr = textureSampleLevel(light_buffer, linear_sampler, in.uv, 0).rgb;

    var color = vec3f(0.0);
    if mode>=84 && mode<=87 {
        color=textureSampleLevel(light_buffer,linear_sampler,in.uv,0.).rgb;
    } else if (mode == 0) {
        // final (Кадр), порядок по Beautify: pixelate → (CA + bloom) → ACES
        // → грейд → Purkinje/Daltonize → NV/thermal → зерно → виньетка →
        // полосы → пульс маски → рамка.
        var uv = in.uv;
        if (post.optics.w >= 1.0) {
            // Pixelate: квантование UV входа (число макро-пикселей по ширине).
            let n = post.optics.w;
            uv = (floor(uv * n) + 0.5) / n;
        }
        var hdr_px = sample_hdr_ca(uv);
        // Taps retain allocation contents while disabled. Never mix a stale
        // previous-frame contribution into the current camera.
        if (post.bloom.z > 0.0) {
            hdr_px += textureSampleLevel(bloom_tex, linear_sampler, uv, 0.0).rgb * post.bloom.z;
        }
        if (post.flare.x > 0.0 || post.anamorphic.x > 0.0 || post.anamorphic.z > 0.5) {
            hdr_px += textureSampleLevel(flare_tex, linear_sampler, uv, 0.0).rgb;
        }

        var look = apply_daltonize(apply_purkinje(apply_grade(tonemap_aces(hdr_px * exposure))));
        if (post.fx.y > 0.0) {
            look = mix(look, night_vision(hdr_px, uv), min(post.fx.y, 1.0));
        }
        if (post.fx.z > 0.0) {
            look = mix(look, thermal_vision(hdr_px, uv), min(post.fx.z, 1.0));
        }
        // Стабильное зерно (Beautify): хэш по пикселю экрана, без мерцания;
        // размер = доля экрана на зерно зерна.
        if (post.optics.y > 0.0) {
            let dims = vec2f(textureDimensions(light_buffer));
            let g = (hash12(floor(in.uv * dims / max(post.optics.z, 1e-4))) - 0.5) * post.optics.y;
            look += vec3f(g);
        }
        look = apply_vignette(look, in.uv);
        // Кинополосы (letterbox, доля высоты сверху+снизу).
        if (post.fx.x > 0.001 && (in.uv.y < post.fx.x || in.uv.y > 1.0 - post.fx.x)) {
            look = vec3f(0.0);
        }
        // Процедурная рамка (текстурные паки — вне v1).
        if (post.fx.w > 0.001) {
            let m = min(min(in.uv.x, 1.0 - in.uv.x), min(in.uv.y, 1.0 - in.uv.y));
            if (m < post.fx.w) {
                look = vec3f(0.0);
            }
        }
        color = look;

        let mask = textureLoad(mask_tex, vec2i(in.uv * vec2f(textureDimensions(mask_tex))), 0).r;
        if ((mask & 1u) != 0u) {
            // Аномальный пульс: медленное дыхание яркости на помеченных пикселях.
            let pulse = 1.0 + 0.06 * sin(frame.params.x * 3.0 + in.uv.x * 12.0 + in.uv.y * 8.0);
            color *= pulse;
        }
        if (frame.sky.z > 0.5 && (mask & MASK_BIT_FORWARD) != 0u) {
            // Подсветка forward-пикселей (чекбокс «Вид → forward», Э3 v2):
            // бит 31 ставит masked-заливка forward-региона. Пульсирующий
            // зелёный оверлей — паритет видимости (что реально дорисовал
            // forward_lit поверх deferred-кадра).
            let k = 0.45 + 0.2 * sin(frame.params.x * 4.0);
            color = mix(color, vec3f(0.1, 1.0, 0.35), clamp(k, 0.0, 0.75));
        }
    } else if (mode == 1) {
        // unlit (Кадр): альбедо+AO без света (GBuffer0).
        color = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 2) {
        // light_buffer (Кадр): HDR-превью света тем же ACES, без виньетки.
        color = tonemap_aces(hdr * exposure);
    } else if (mode == 3) {
        // ssao (Кадр).
        color = vec3f(textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r);
    } else if (mode == 46) {
        // sao (Кадр): второй AO (GShade SAO).
        color = vec3f(textureSampleLevel(sao_tex, linear_sampler, in.uv, 0).r);
    } else if (mode == 4) {
        // velocity (Кадр): |NDC-дельта| ×8 (движущийся куб светится).
        let vel = textureSampleLevel(velocity_tex, linear_sampler, in.uv, 0).xy;
        color = vec3f(clamp(abs(vel) * 8.0, vec2f(0.0), vec2f(1.0)), 0.0);
    } else if (mode == 5) {
        // material_mask (Кадр): биты юзерских пост-эффектов.
        let m = textureLoad(mask_tex, vec2i(in.uv * vec2f(textureDimensions(mask_tex))), 0).r;
        color = vec3f(f32(m & 1u));
    } else if (mode == 6) {
        // depth (Геометрия): линейная глубина (DX-стиль z∈[0,1]).
        let dims = textureDimensions(g_depth);
        let pix = vec2i(in.uv * vec2f(dims));
        let d = textureLoad(g_depth, pix, 0);
        let v = clamp(1.0 - linear_depth(d) / frame.misc.y, 0.0, 1.0);
        color = vec3f(v);
    } else if (mode == 7) {
        // normals (Геометрия): GBuffer1 в сыром виде (кодировка по режиму
        // frame.normals.x: oct RG | XYZ·0.5+0.5).
        color = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 8) {
        // metal_f0 (Геометрия): metalness/f0/shading model (GBuffer2).
        color = textureSampleLevel(g_metal, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 20) {
        // roughness (Геометрия, этап 34): шероховатость — GBuffer1.b в
        // режиме RGBA8, GBuffer0.a в режимах RG16/RGB10A2 (g1_rough).
        let g0 = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0);
        let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
        color = vec3f(g1_rough(g0, g1));
    } else if (mode == 21) {
        // specular_f0 (Геометрия, этап 34): F0 метал-воркфлоу — диэлектрик 0.04,
        // металл = альбедо (gbuffer2.g хранит только константу 0.04).
        let g2 = textureSampleLevel(g_metal, linear_sampler, in.uv, 0);
        let albedo = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0).rgb;
        color = mix(vec3f(0.04), albedo, g2.r);
    } else if (mode == 23) {
        // pixel_validation (Кадр, этап 34): NaN/Inf — красный, отрицательный
        // HDR — зелёный, валидные — затемнённый кадр (подсветка видна всегда).
        // NaN ловится сравнением с собой (единственное значение x != x);
        // isnan/isinf в naga нет.
        if (any(hdr != hdr) || any(abs(hdr) > vec3f(1.0e30))) {
            color = vec3f(1.0, 0.1, 0.1);
        } else if (any(hdr < vec3f(0.0))) {
            color = vec3f(0.1, 1.0, 0.1);
        } else {
            color = hdr * 0.25;
        }
    } else if (mode == 24) {
        // false_color (Кадр, этап 34): люминанс HDR с экспозицией; масштаб /2 —
        // середина шкалы на «полутора солнцах», тени синие, свет красный.
        let l = dot(hdr, vec3f(0.2126, 0.7152, 0.0722)) * exposure / 2.0;
        color = false_color_ramp(l);
    } else if (mode == 25) {
        // depth_pyramid (Производительность, этап 34b): мип 3 пирамиды —
        // окклюдеры 1/8 разрешения, та же шкала, что у depth.
        let dims = textureDimensions(depth_pyramid_tex, 3u);
        let pix = vec2i(in.uv * vec2f(dims));
        let d = textureLoad(depth_pyramid_tex, pix, 3).x;
        let v = clamp(1.0 - linear_depth(d) / frame.misc.y, 0.0, 1.0);
        color = vec3f(v);
    } else if (mode == 26) {
        // light_complexity (Производительность, этап 34b): счёт источников
        // с вкладом (light-пасс пишет count/8; TAA и свет-стадии скипнуты).
        // Счёт — false-color рампой (jet, как overdraw 32/33): 0 = синий,
        // 4 = жёлтый, ≥8 = красный. Небо не заполнено (стадия sky в gated)
        // — красим его отдельным тёмным тоном по глубине, чтобы «нет
        // поверхности» не читалось как «0 огней».
        let dims = textureDimensions(g_depth);
        let pix = vec2i(in.uv * vec2f(dims));
        let depth = textureLoad(g_depth, pix, 0);
        if (depth >= 1.0) {
            color = vec3f(0.10, 0.12, 0.18);
        } else {
            let ldims = textureDimensions(light_raw);
            let lpix = vec2i(in.uv * vec2f(ldims));
            color = false_color_ramp(textureLoad(light_raw, lpix, 0).r);
        }
    } else if (mode >= 27 && mode <= 30) {
        // Материал (этап 34c): override-пайплайн gbuffer-пасса записал
        // атрибут режима прямо в LightBuffer — показываем как есть.
        let dims = textureDimensions(light_raw);
        let pix = vec2i(in.uv * vec2f(dims));
        color = textureLoad(light_raw, pix, 0).rgb;
    } else if (mode == 31) {
        // wireframe (Производительность, этап 34d): линии поверх тёмного
        // clear — LightBuffer уже готов, показываем как есть.
        let dims = textureDimensions(light_raw);
        let pix = vec2i(in.uv * vec2f(dims));
        color = textureLoad(light_raw, pix, 0).rgb;
    } else if (mode == 32 || mode == 33) {
        // overdraw (Производительность, этап 34e): счёт растровых слоёв
        // (1/32 за слой, аддитивно) через jet-шкалу false color.
        let dims = textureDimensions(light_raw);
        let pix = vec2i(in.uv * vec2f(dims));
        color = false_color_ramp(textureLoad(light_raw, pix, 0).r);
    } else if (mode == 22 || (mode >= 34 && mode <= 38) || (mode >= 39 && mode <= 42) || (mode >= 44 && mode <= 45)) {
        // world_pos (22, 34f-фикс) и Пространства (34f): позиционные режимы и
        // тангент-базис пишет override-пайплайн gbuffer-пасса — атрибут из
        // интерполированного вариинга (глубинная реконструкция давала швы,
        // ползущие при движении камеры), локальная позиция и TBN в композите
        // недоступны. Показываем LightBuffer как есть.
        let dims = textureDimensions(light_raw);
        let pix = vec2i(in.uv * vec2f(dims));
        color = textureLoad(light_raw, pix, 0).rgb;
    } else if (mode == 67) {
        let pix = vec2i(in.uv * vec2f(textureDimensions(contact_sun_debug)));
        color = vec3f(textureLoad(contact_sun_debug, pix, 0).r);
    } else if (mode == 68) {
        let pix = vec2i(in.uv * vec2f(textureDimensions(contact_local_debug)));
        let entries = textureLoad(contact_local_debug, pix, 0);
        var visibility = 1.0;
        for (var i = 0u; i < 4u; i += 1u) {
            if ((entries[i] >> 8u) != 0u) {
                visibility = min(visibility, f32(entries[i] & 255u) / 255.0);
            }
        }
        color = vec3f(visibility);
    } else if (mode == 9) {
        // shadow_vis (Тени): накопленное теневое поле. 0 = тень, 1 = свет.
        color = vec3f(textureSampleLevel(shadow_vis, linear_sampler, in.uv, 0).r);
    } else if (mode == 10) {
        // shadow_cascades (Тени): k=0 красный, 1 зелёный, 2 синий, 3 жёлтый;
        // умножены на затенённость — границы каскадов видны прямо в тени.
        let dims = textureDimensions(g_depth);
        let pix = vec2i(in.uv * vec2f(dims));
        let depth = textureLoad(g_depth, pix, 0);
        if (depth >= 1.0) {
            color = vec3f(0.02); // небо
        } else {
            let world = world_pos(in.uv, depth);
            let view_dist = -(frame.view * vec4f(world, 1.0)).z;
            let k = cascade_index(view_dist);
            var rgb = vec3f(1.0, 0.25, 0.25);
            if (k == 1u) { rgb = vec3f(0.25, 1.0, 0.25); }
            if (k == 2u) { rgb = vec3f(0.35, 0.55, 1.0); }
            if (k == 3u) { rgb = vec3f(1.0, 0.9, 0.3); }
            let vis = textureSampleLevel(shadow_vis, linear_sampler, in.uv, 0).r;
            color = rgb * (0.3 + 0.7 * vis);
        }
    } else if (mode == 47) {
        // shadow_atlas (Тени): содержимое атласа направленных теней —
        // 2×2 тайла-каскада, яркость = глубина (белое = далеко). Красные
        // линии — границы тайлов. Пустые тайлы (каскадов меньше 4) белые.
        let dims = vec2i(textureDimensions(shadow_atlas));
        let pix = vec2i(in.uv * vec2f(dims));
        let d = textureLoad(shadow_atlas, clamp(pix, vec2i(0), dims - vec2i(1)), 0);
        // Shadow Range Min/Max (debug_extra.xy): растяжение контраста
        // глубости в интересующем диапазоне (аналог Unity).
        let range = max(frame.debug_extra.y - frame.debug_extra.x, 1e-5);
        color = vec3f(clamp((d - frame.debug_extra.x) / range, 0.0, 1.0));
        let grid = min(abs(in.uv.x - 0.5), abs(in.uv.y - 0.5));
        if (grid < 0.0015) {
            color = vec3f(1.0, 0.15, 0.15);
        }
    } else if (mode == 11) {
        // gi (GI): SSRTGI-иррадианс (¼-res HDR) через ACES.
        color = tonemap_aces(textureSampleLevel(gi_tex, linear_sampler, in.uv, 0).rgb * exposure);
    } else if (mode == 13) {
        // gi_rays: preserve one ray direction per GI texel. Linear filtering
        // invents interpolated directions and exaggerates colored streaks.
        let dims = vec2i(textureDimensions(gi_tex));
        let pixel = clamp(vec2i(in.uv * vec2f(dims)), vec2i(0), dims - vec2i(1));
        color = textureLoad(gi_tex, pixel, 0).rgb;
    } else if (mode == 12 || mode == 14 || mode == 43 || (mode >=62 && mode<=66)) {
        // gi_hits / gi_scene / gi_proxy: diagnostic colors from GI trace.
        color = textureSampleLevel(gi_tex, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 15 || mode == 16 || (mode >= 52 && mode <= 61)) {
        // gi_indirect / gi_raw (GI): вклад GI из gi_apply (полное разрешение).
        color = textureSampleLevel(gi_applied_tex, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 17) {
        // indirect (Трассировка): изолированный вклад webray-непрямого —
        // накопитель pathtrace.wgsl копит только его (тонмап без виньетки).
        let raw = textureSampleLevel(pt_display, linear_sampler, in.uv, 0).rgb;
        let pol = textureSampleLevel(pt_display_pol, linear_sampler, in.uv, 0).rgb;
        color = tonemap_aces(select(raw, pol, frame.shadows.w > 0.5) * exposure);
    } else if (mode == 19) {
        // bloom (Кадр): пирамида up0 через ACES — дебаг порога/цепочки.
        if (post.bloom.z > 0.0) {
            color = tonemap_aces(textureSampleLevel(bloom_tex, linear_sampler, in.uv, 0.0).rgb * exposure * 2.0);
        }
    } else if (mode == 18) {
        // path_trace (Трассировка): сойдшийся кадр path-трассировщика — тот же
        // тонмаппинг с грейд/Purkinje/Daltonize/виньеткой, что и final (без
        // пульса масок), для сравнения с эталоном.
        let raw = textureSampleLevel(pt_display, linear_sampler, in.uv, 0).rgb;
        let pol = textureSampleLevel(pt_display_pol, linear_sampler, in.uv, 0).rgb;
        color = apply_vignette(
            apply_daltonize(apply_purkinje(
                apply_grade(tonemap_aces(select(raw, pol, frame.shadows.w > 0.5) * exposure)),
            )),
            in.uv,
        );
    } else if (mode == 48) {
        // ssr (Отражения): ИЗОЛИРОВАННЫЙ вклад SSR — как view mode
        // «Reflections» в UE: reflect = LightBuffer + SSR, вычитаем light_raw
        // (тот же момент кадра, оба pre-TAA) — остаётся только отражение.
        // Базовый цвет сцены не показываем.
        let refl = textureSampleLevel(reflect_tex, linear_sampler, in.uv, 0.0).rgb;
        let base = textureSampleLevel(light_raw, linear_sampler, in.uv, 0.0).rgb;
        color = tonemap_aces(max(refl - base, vec3f(0.0)) * exposure);
    } else if (mode == 49) {
        // ssr_miss (Отражения): красный — промах SSR (BVH-фолбэк/небо через
        // ssr_fallback), зелёный — попадание в экран. Покрытие SSR одним
        // взглядом; маска пишется пассом ssr (R8Unorm — читаем textureLoad).
        let dims = vec2i(textureDimensions(ssr_miss_tex));
        let pix = vec2i(in.uv * vec2f(dims));
        let miss = textureLoad(ssr_miss_tex, clamp(pix, vec2i(0), dims - vec2i(1)), 0).r;
        color = select(vec3f(0.05, 0.45, 0.1), vec3f(1.0, 0.12, 0.08), miss > 0.5);
    } else if (mode == 50) {
        // planar_reflection (Отражения): зеркальный кадр воды (960×540) —
        // что реально видит планарная камера из-под плоскости. Пасс planar
        // включён и в этом режиме (гейт в planar.rs), иначе кадр stale.
        color = tonemap_aces(textureSampleLevel(planar_reflect_tex, linear_sampler, in.uv, 0.0).rgb * exposure);
    } else if (mode == 51) {
        // glass_probe (Отражения): ИЗОЛИРОВАННЫЙ вклад GI — gi_applied −
        // reflect (оба до тумана, полное разрешение). Это та «проба», что
        // сэмплит отражение стекла (Этап 4), но без базовой сцены — как
        // «DiffuseIndirect» в UE.
        let gi = textureSampleLevel(gi_applied_tex, linear_sampler, in.uv, 0.0).rgb;
        let refl = textureSampleLevel(reflect_tex, linear_sampler, in.uv, 0.0).rgb;
        color = tonemap_aces(max(gi - refl, vec3f(0.0)) * exposure);
    }
    return vec4f(srgb_encode(clamp(color, vec3f(0.0), vec3f(1.0))), 1.0);
}
