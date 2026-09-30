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

// ACES fitted (Stephen Hill, fit for RRT+ODT). Аргументы mat3x3f — столбцы
// GLSL-листинга Hill: сумма столбцов = (1,1,1), серое остаётся серым на всех
// уровнях. Транспонированная запись давала белый → маджента («картинка розовит»).
const ACES_IN = mat3x3f(
    vec3f(0.59719, 0.07600, 0.02840),
    vec3f(0.35458, 0.90834, 0.01566),
    vec3f(0.04823, 0.01566, 0.83777),
);
const ACES_OUT = mat3x3f(
    vec3f(1.60475, -0.10208, -0.00327),
    vec3f(-0.53108, 1.10813, -0.07276),
    vec3f(-0.07367, -0.00605, 1.07602),
);

fn rrt_odt_fit(v: vec3f) -> vec3f {
    let a = v * (v + 0.0245786) - 0.000090537;
    let b = v * (0.983729 * v + 0.4329510) + 0.238081;
    return a / b;
}

fn tonemap_aces(color: vec3f) -> vec3f {
    var c = ACES_IN * color;
    c = rrt_odt_fit(c);
    return clamp(ACES_OUT * c, vec3f(0.0), vec3f(1.0));
}

// Грейд после тонмапа (нейтраль sat=1, contrast=1, temp=0 — без изменений).
fn apply_grade(color: vec3f) -> vec3f {
    let luma = dot(color, vec3f(0.2126, 0.7152, 0.0722));
    var c = mix(vec3f(luma), color, post.grade.x);
    c = clamp((c - 0.5) * post.grade.y + 0.5, vec3f(0.0), vec3f(1.0));
    c *= vec3f(1.0 + post.grade.z * 0.1, 1.0, 1.0 - post.grade.z * 0.1);
    return c;
}

// Виньетка (дефолты 0.22/0.85/0 = прежний хардкод 1 − 0.22·r², цвет чёрный).
fn apply_vignette(color: vec3f, uv: vec2f) -> vec3f {
    let r = length((uv - 0.5) * vec2f(1.0, post.vignette.y));
    let f = clamp(1.0 - post.vignette.x * pow(r, 2.0 + post.vignette.z * 2.0), 0.0, 1.0);
    return color * f + post.vignette_col.rgb * (1.0 - f);
}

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

@fragment
fn fs_composite(in: VsOut) -> @location(0) vec4f {
    // mode — frame.params.y; нумерация задана в debug_view.rs (DebugView::mode):
    //   Кадр 0–5, Геометрия 6–8, Тени 9–10, GI 11–16, Трассировка 17–18.
    let mode = i32(frame.params.y + 0.5);
    // Автоэкспозиция (Beautify): адаптированное значение вместо ручного.
    let exposure = select(frame.params.z, exposure_state.adapted, post.exposure.x > 0.5);
    let hdr = textureSampleLevel(light_buffer, linear_sampler, in.uv, 0).rgb;

    var color = vec3f(0.0);
    if (mode == 0) {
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
        hdr_px += textureSampleLevel(bloom_tex, linear_sampler, uv, 0.0).rgb * post.bloom.z;
        hdr_px += textureSampleLevel(flare_tex, linear_sampler, uv, 0.0).rgb;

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
    } else if (mode == 1) {
        // unlit (Кадр): альбедо+AO без света (GBuffer0).
        color = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 2) {
        // light_buffer (Кадр): HDR-превью света тем же ACES, без виньетки.
        color = tonemap_aces(hdr * exposure);
    } else if (mode == 3) {
        // ssao (Кадр).
        color = vec3f(textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r);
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
        // normals (Геометрия): окта-нормали view (GBuffer1).
        color = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 8) {
        // metal_f0 (Геометрия): metalness/f0/shading model (GBuffer2).
        color = textureSampleLevel(g_metal, linear_sampler, in.uv, 0).rgb;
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
    } else if (mode == 11) {
        // gi (GI): SSRTGI-иррадианс (¼-res HDR) через ACES.
        color = tonemap_aces(textureSampleLevel(gi_tex, linear_sampler, in.uv, 0).rgb * exposure);
    } else if (mode == 12 || mode == 13 || mode == 14) {
        // gi_hits / gi_rays / gi_scene (GI): готовые viz-цвета из gi_trace
        // (пишутся прямо в ¼-буфер).
        color = textureSampleLevel(gi_tex, linear_sampler, in.uv, 0).rgb;
    } else if (mode == 15 || mode == 16) {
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
        color = tonemap_aces(textureSampleLevel(bloom_tex, linear_sampler, in.uv, 0.0).rgb * exposure * 2.0);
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
    }
    return vec4f(color, 1.0);
}
