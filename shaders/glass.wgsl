#import "sky_selected.wgsl"
// Реалтайм-стекло (webray-диэлектрик в реальном времени): forward-пасс
// поверх готового LightBuffer. Физика уровня RTIOW/webray:
//   • преломление — честный Снелл (dielectric_refract), η = 1/ior при входе,
//     ior при выходе (фронт по dot(n, rd)); экранная аппроксимация: выходной
//     луч проецируется в экран, сэмплится копия сцены (scene_color);
//   • отражение — один экранный проб отражённого луча (марш по глубине,
//     как в SSR), сэмпл — gi_applied (план отражений Этап 4): в отражении
//     стекла видны SSR-отражения и GI мира (псевдо-рекурсия, один уровень);
//     промах — процедурное небо;
//   • смесь — Шлик по cosθ (тот же schlick_reflectance, что в pathtrace.wgsl).
// Пишет color replace (фон уже внутри refracted-сэмпла), depth read-only —
// TransparentDepth пишется независимо; прозрачная скорость объединяется
// с opaque velocity после послойной композиции, непосредственно перед TAA.
//
// Границы (2026-11-22, Этап 4): gi_applied — буфер ДО тумана: отражённые
// стеклом объекты рисуются БЕЗ тумана (принято: отражения обычно близкие;
// дистанционное смешивание — отдельная задача). Стекло в стекле нет (один
// уровень — стекло в gi_applied само себя не видит). Графовые пробы
// (ScreenProbe, вода) сэмплят scene_color (Этап 4 их не трогал) — обе
// текстуры теперь с мип-цепочкой (пасс mip_downsample перед стеклом), нода
// ScreenProbe имеет вход roughness: LOD сэмпла = rough·(mips−1), размытие
// проб по roughness; штатная прелюдия (идеальное зеркало) читает мип 0.
//
// Отладка: GRAPHON_GLASS=0 в screenshot отключает forward-пасс целиком.

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(1) @binding(2) var scene_color: texture_2d<f32>; // копия LightBuffer до стекла
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var linear_sampler: sampler;
// gi_applied (Этап 4): reflect + GI + частицы — источник ОТРАЖЕННОЙ пробы
// (псевдо-рекурсия: в зеркале стекла видны SSR-отражения мира). Преломлённая
// проба читает scene_color (туман в преломлении сохраняется). Слот b6, не
// b5 — b5 у SG-варианта лейаута (bgl_glass_sg) занят страницей параметров.
@group(1) @binding(6) var gi_applied: texture_2d<f32>;
// Альбедо-массив материалов (SG3): декларация дублирует mesh.wgsl — слоты
// g0b3/b4 уже заняты bgl_frame, раскладка не меняется. Нужен шейдер-графам
// стекла (SampleTexture).
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
// ClampToEdge-вариант (SG26e): текстурные ноды графа с флагом clamp.
@group(0) @binding(7) var material_sampler_clamp: sampler;
// Линейный data-массив (44b): тот же слот g0b6, что и в mesh.wgsl — нужен
// ParamTexture (выбор массива по знаку слоя страницы параметров).
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
};

struct GlassVsOut {
    //%GLASS_POSITION_INVARIANT%
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) @interpolate(flat) obj: u32,
    @location(3) uv: vec2f,
    @location(4) clip_now: vec4f,
    @location(5) clip_prev: vec4f,
};

// Both the color and motion pipelines use the same Shader Graph vertex
// displacement, so their coverage and pixel positions agree.
fn glass_vertex(in: VsIn, ii: u32, vi: u32, previous_local: vec3f) -> GlassVsOut {
    let oi = cull[ii];
    let object = instances[oi];
    // Vertex-стадия графа (SG18b для стекла): смещения прибавляются к
    // vs_pos/vs_nrm — объектное пространство, до model-трансформа. Пустые
    // маркеры = бит-в-бит прежняя геометрия. Тангента у стекла нет
    // (VsIn без tangent) — пин tangent в glass не эмитится.
    var vs_pos = in.pos;
    var vs_nrm = in.normal;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: GlassVsOut;
    out.pos = frame.view_proj * world;
    out.clip_now = out.pos;
    // Deformable previous_local is GPU-published final geometry. For rigid
    // meshes it is in.pos; reapply the current SG vertex displacement to
    // both so a static vertex graph does not generate spurious motion.
    let previous_position = previous_local + (vs_pos - in.pos);
    out.clip_prev = frame.prev_view_proj * object.prev_model * vec4f(previous_position, 1.0);
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.obj = oi;
    out.uv = in.uv;
    return out;
}

@vertex
fn vs_glass(in: VsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> GlassVsOut {
    return glass_vertex(in, ii, vi, in.pos);
}

struct GlassMotionVsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(7) previous: vec4f,
};

@vertex
fn vs_glass_deform_motion(in: GlassMotionVsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> GlassVsOut {
    return glass_vertex(VsIn(in.pos, in.normal, in.uv), ii, vi, in.previous.xyz);
}

// The first frame after a topology rebuild must not reproject stale vertices.
@vertex
fn vs_glass_deform_motion_reset(in: GlassMotionVsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> GlassVsOut {
    var out = glass_vertex(VsIn(in.pos, in.normal, in.uv), ii, vi, in.previous.xyz);
    out.clip_prev = out.clip_now;
    return out;
}

// Снелл (зеркало pathtrace.wgsl / webray).
fn dielectric_refract(rd: vec3f, normal: vec3f, eta: f32) -> vec3f {
    let n = select(normal, -normal, dot(rd, normal) > 0.0);
    let cos_i = clamp(dot(-rd, n), 0.0, 1.0);
    let sin_t2 = eta * eta * max(0.0, 1.0 - cos_i * cos_i);
    if (sin_t2 >= 1.0) {
        return reflect(rd, n);
    }
    return eta * rd + (eta * cos_i - sqrt(max(0.0, 1.0 - sin_t2))) * n;
}

fn glass_eta(ior: f32, exiting: bool) -> f32 {
    let safe_ior = max(ior, 1.0);
    return select(1.0 / safe_ior, safe_ior, exiting);
}

fn glass_refract(rd: vec3f, normal: vec3f, ior: f32, exiting: bool) -> vec3f {
    return dielectric_refract(rd, normalize(normal), glass_eta(ior, exiting));
}

// Exact unpolarized Fresnel, with TIR on the high-to-low index side.
fn glass_dielectric_fresnel(rd: vec3f, normal: vec3f, ior: f32, exiting: bool) -> f32 {
    let eta = glass_eta(ior, exiting);
    if (eta == 1.0) {
        return 0.0;
    }
    let cos_i = clamp(abs(dot(rd, normalize(normal))), 0.0, 1.0);
    let sin_t2 = eta * eta * max(0.0, 1.0 - cos_i * cos_i);
    if (sin_t2 >= 1.0) {
        return 1.0;
    }
    let cos_t = sqrt(max(0.0, 1.0 - sin_t2));
    let rs = (eta * cos_i - cos_t) / max(eta * cos_i + cos_t, 1e-6);
    let rp = (cos_i - eta * cos_t) / max(cos_i + eta * cos_t, 1e-6);
    return clamp(0.5 * (rs * rs + rp * rp), 0.0, 1.0);
}

fn schlick_reflectance(cosine: f32, refraction_ratio: f32) -> f32 {
    var r0 = (1.0 - refraction_ratio) / (1.0 + refraction_ratio);
    r0 = r0 * r0;
    return r0 + (1.0 - r0) * pow(1.0 - cosine, 5.0);
}

// Main-camera pipelines retain the legacy fast reconstruction; only the stock
// planar capture specializes this constant. Its oblique Z depends on X/Y, so
// a sampled depth is meaningless without the corresponding texture coordinate.
override GLASS_MIRROR_PROJECTION: bool = false;

fn glass_project_to_uv(p: vec3f) -> vec2f {
    if (!GLASS_MIRROR_PROJECTION) { return project_to_uv(p); }
    let h = frame.view_proj * (frame.inv_view * vec4f(p, 1.0));
    if (h.w <= 1e-6) { return vec2f(-1.0); }
    return vec2f(0.5) + h.xy / h.w * vec2f(0.5, -0.5);
}

fn glass_view_position(uv: vec2f, d: f32) -> vec3f {
    if (!GLASS_MIRROR_PROJECTION) { return view_pos(uv, d); }
    let ndc = vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), d, 1.0);
    let h = frame.view * (frame.inv_view_proj * ndc);
    return h.xyz / max(h.w, 1e-8);
}

fn glass_sampled_view_position(uv: vec2f, d: f32) -> vec3f {
    if (!GLASS_MIRROR_PROJECTION) { return view_pos(uv, d); }
    let size = vec2f(textureDimensions(g_depth));
    let texel = clamp(floor(uv * size), vec2f(0.0), size - 1.0);
    return glass_view_position((texel + 0.5) / size, d);
}

fn glass_view_depth(uv: vec2f, d: f32) -> f32 {
    if (!GLASS_MIRROR_PROJECTION) { return linear_depth(d); }
    return -glass_view_position(uv, d).z;
}

fn glass_uv_valid(uv: vec2f) -> bool {
    return all(uv >= vec2f(0.0)) && all(uv < vec2f(1.0));
}

fn glass_depth_at(uv: vec2f) -> f32 {
    let size = vec2i(textureDimensions(g_depth));
    return textureLoad(g_depth, clamp(vec2i(uv * vec2f(size)), vec2i(0), size - vec2i(1)), 0);
}

// A bilinear color sample can include four texels. Reject the entire shifted
// footprint when any of them contains foreground geometry.
fn glass_safe_scene_uv(uv: vec2f, frag: vec4f) -> vec2f {
    let original = frag.xy * frame.viewport.zw;
    if (!glass_uv_valid(uv)) {
        return original;
    }
    let size = vec2i(textureDimensions(g_depth));
    let base = vec2i(floor(uv * vec2f(size) - vec2f(0.5)));
    let surface_depth = glass_view_depth(original, frag.z);
    for (var y = 0; y < 2; y++) {
        for (var x = 0; x < 2; x++) {
            let pix = clamp(base + vec2i(x, y), vec2i(0), size - vec2i(1));
            let d = textureLoad(g_depth, pix, 0);
            let tap_uv = (vec2f(pix) + 0.5) / vec2f(size);
            if ((!GLASS_MIRROR_PROJECTION || d < 1.0)
                && glass_view_depth(tap_uv, d) + SG_PROBE_DEPTH_BIAS < surface_depth) {
                return original;
            }
        }
    }
    return uv;
}

// Beer-Lambert transmittance in a homogeneous medium. A ray miss uses the
// bounded optical range rather than reading a negative/out-of-range UV.
// On exit, transmission is in air, while camera and reflection paths are in the medium.
fn glass_transmittance(uv: vec2f, absorption: vec3f, max_distance: f32,
                       path_mode: f32, p_view: vec3f, exiting: bool) -> vec3f {
    let limit = max(max_distance, 0.0);
    var distance_in_medium = 0.0;
    if (path_mode > 0.5 && path_mode < 1.5) {
        if (exiting) {
            distance_in_medium = length(p_view);
            if (frame.gi_accum.w > 0.5) {
                distance_in_medium = max(-p_view.z, 0.0);
            }
        }
    } else if ((path_mode < 0.5 && !exiting) || (path_mode >= 1.5 && exiting)) {
        distance_in_medium = limit;
        if (glass_uv_valid(uv)) {
            let depth = glass_depth_at(uv);
            if (depth < 1.0) {
                distance_in_medium = length(glass_sampled_view_position(uv, depth) - p_view);
            }
        }
    }
    return exp(-max(absorption, vec3f(0.0)) * clamp(distance_in_medium, 0.0, limit));
}

fn glass_entering(exiting: bool) -> f32 {
    return select(1.0, 0.0, exiting);
}

// Фолбэк промаха пробы (SG51): выше горизонта — небо, ниже — тёмная
// «глубина». Локальный хелпер стекла: градиент неба под горизонтом уходит
// в светло-серый — вода с промахом выглядела серой плёнкой неба.
// sky_radiance общий, не правится — меняется только фолбэк стекла.
fn glass_probe_hit(uv: vec2f) -> f32 {
    return select(0.0, 1.0, glass_uv_valid(uv));
}

// Distance from the ray origin to the reconstructed opaque hit in view space.
// Negative value is an explicit miss, not a valid zero-distance hit.
fn glass_probe_distance(uv: vec2f, p_view: vec3f) -> f32 {
    if (!glass_uv_valid(uv)) {
        return -1.0;
    }
    let depth = glass_depth_at(uv);
    if (depth >= 1.0) {
        return -1.0;
    }
    return length(glass_sampled_view_position(uv, depth) - p_view);
}

// Capture the first executed probe of the selected type. The alpha lane is
// the capture flag; it is not the material alpha.
fn glass_probe_debug_capture(out: ptr<function, vec4f>, uv: vec2f, p_view: vec3f, refraction: bool) {
    if (SG_PROBE_DEBUG == 0u || (*out).a > 0.5) { return; }
    let kind = select(1u, 2u, refraction);
    if (SG_PROBE_DEBUG != kind && SG_PROBE_DEBUG != kind + 2u) { return; }
    let hit = glass_probe_hit(uv);
    var color = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), hit > 0.5);
    if (SG_PROBE_DEBUG > 2u) {
        let d = glass_probe_distance(uv, p_view);
        color = select(vec3f(1.0, 0.0, 1.0), vec3f(clamp(d / max(SG_PROBE_MAX_T, 0.001), 0.0, 1.0)), d >= 0.0);
    }
    *out = vec4f(color, 1.0);
}

// Keep the selected environment on either side of the horizon.
fn miss_radiance(dir: vec3f) -> vec3f {
    if (SG_PROBE_REFLECTION_SKY) {
        return selected_sky_radiance(dir, 1.0);
    }
    return SG_PROBE_REFLECTION_MISS;
}

fn miss_refract_radiance(dir: vec3f) -> vec3f {
    if (SG_PROBE_REFRACTION_SKY) {
        return selected_sky_radiance(dir, 1.0);
    }
    return SG_PROBE_REFRACTION_MISS;
}

//%SG_PROBE_BEGIN%
// Константы пробы экрана (SG50): кодоген подменяет спан маркеров на
// декларации из настроек glass-графа. Дефолт — прежнее поведение:
// 16 шагов, шаг 0.12, кап дистанции 0.12·16² = 30.72 view-юнитов.
const SG_PROBE_STEPS: u32 = 16u;
const SG_PROBE_STEP0: f32 = 0.12;
const SG_PROBE_MAX_T: f32 = 30.72;
const SG_PROBE_REFINE_STEPS: u32 = 4u;
const SG_PROBE_DEPTH_BIAS: f32 = 0.001;
const SG_PROBE_REFLECTION_MISS: vec3f = vec3f(0.02, 0.05, 0.07);
const SG_PROBE_REFRACTION_MISS: vec3f = vec3f(0.02, 0.05, 0.07);
const SG_PROBE_REFLECTION_SKY: bool = true;
const SG_PROBE_REFRACTION_SKY: bool = true;
const SG_PROBE_DEBUG: u32 = 0u;
//%SG_PROBE_END%

// Экранный проб луча: SG_PROBE_STEPS шагов квадратичного марша по глубине;
// попадание — когда точка пересекает поверхность между шагами
// (спереди-назад), уточнение одной бисекцией. Промах, уход за экран или
// превышение SG_PROBE_MAX_T — false.
fn screen_probe(p_view: vec3f, dir_view: vec3f) -> vec2f {
    var prev_t = 0.0;
    var prev_pos = p_view;
    for (var i = 1u; i <= SG_PROBE_STEPS; i++) {
        let t = SG_PROBE_STEP0 * f32(i * i);
        if (t > SG_PROBE_MAX_T) {
            return vec2f(-1.0);
        }
        let pos = p_view + dir_view * t;
        let uv = glass_project_to_uv(pos);
        if (!glass_uv_valid(uv)) {
            return vec2f(-1.0);
        }
        let d = glass_depth_at(uv);
        if (d < 1.0) {
            let surf_z = glass_sampled_view_position(uv, d).z;
            if (prev_pos.z >= surf_z && pos.z < surf_z) {
                // Бисекция: 4 шага между prev_t и t.
                var lo = prev_t;
                var hi = t;
                for (var b = 0u; b < SG_PROBE_REFINE_STEPS; b++) {
                    let mid = 0.5 * (lo + hi);
                    let m = p_view + dir_view * mid;
                    let muv = glass_project_to_uv(m);
                    let md = glass_depth_at(muv);
                    if (glass_uv_valid(muv) && md < 1.0 && m.z < glass_sampled_view_position(muv, md).z) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                let hit_uv = glass_project_to_uv(p_view + dir_view * hi);
                if (!glass_uv_valid(hit_uv) || glass_depth_at(hit_uv) >= 1.0) {
                    return vec2f(-1.0);
                }
                return hit_uv;
            }
        }
        prev_pos = pos;
        prev_t = t;
    }
    return vec2f(-1.0);
}

// Screen-space refraction may miss opaque depth even though another glass
// layer was already drawn at this pixel (for example windows against sky).
// Project a short segment behind this surface and sample the composited
// HDR background. Out-of-screen rays still use the environment fallback.
// This is a screen-space approximation, not a second geometry ray query.
fn refracted_background_uv(p_view: vec3f, dir_view: vec3f) -> vec2f {
    let travel = clamp(-p_view.z * 0.06, 0.12, 0.85);
    let sample_point = p_view + dir_view * travel;
    if (sample_point.z >= -0.02) {
        return vec2f(-1.0);
    }
    let uv = glass_project_to_uv(sample_point);
    if (!glass_uv_valid(uv)) {
        return vec2f(-1.0);
    }
    return uv;
}

fn shade_glass(in: GlassVsOut, ff: bool) -> vec4f {
    let object = instances[in.obj];
    let ior = max(object.params2.y, 1.0);
    let cam = frame.camera_pos.xyz;

    // Развёрнутая на бэкфейсе нормаль — тот же контракт, что в mesh.wgsl:
    // эмиссия SG-нод (TangentNormalToWorld) читает geom_n из шаблона.
    let glass_n = normalize(in.normal);
    let geom_n = select(-glass_n, glass_n, ff);
    let sg_frame = surface_tangent_frame(geom_n, in.normal, vec4f(0.0), in.world, in.uv);

    let rd = select(normalize(in.world - cam), normalize((frame.inv_view * vec4f(0.0, 0.0, -1.0, 0.0)).xyz), frame.gi_accum.w > 0.5);
    var n = normalize(in.normal);
    // Нормаль — против луча (фронтальная сторона), η по стороне границы.
    let exiting = !ff;
    if (dot(rd, n) > 0.0) {
        n = -n;
    }
    let eta = glass_eta(ior, exiting);

    // unit_rd/p_view — скоуп графа (нода «Проба экрана» читает оба), поэтому
    // ВНЕ элизируемого спана. Фиксированные пробы прелюдии + Шлик — только
    // для дефолтного смешения: граф со своими пробами/цветом их не читает,
    // кодоген вырезает спан по маркерам (иначе двойной марш по глубине).
    let unit_rd = normalize(rd);
    let p_view = (frame.view * vec4f(in.world, 1.0)).xyz;
    var sg_probe_debug = vec4f(0.0);
    //%SG_FIXED_PROBE_BEGIN%
    // Преломлённый луч (мир) → экранная точка → сэмпл сцены.
    let refr = dielectric_refract(unit_rd, n, eta);
    let refr_view = normalize((frame.view * vec4f(refr, 0.0)).xyz);
    let refr_uv = screen_probe(p_view, refr_view);
    glass_probe_debug_capture(&sg_probe_debug, refr_uv, p_view, true);
    // When opaque ray marching misses, a rear transparent layer can still
    // be present in scene_color. Do not lose it to the sky fallback.
    let refr_layer_uv = select(
        refracted_background_uv(p_view, refr_view),
        refr_uv,
        refr_uv.x >= 0.0
    );
    var refr_color = miss_refract_radiance(refr);
    if (refr_layer_uv.x >= 0.0) {
        refr_color = textureSampleLevel(scene_color, linear_sampler, glass_safe_scene_uv(refr_layer_uv, in.pos), 0.0).rgb;
    }

    // Отражённый луч → экранная точка; сэмпл — gi_applied (SSR+GI мира,
    // псевдо-рекурсия Этапа 4); промах — небо.
    let refl = reflect(unit_rd, n);
    let refl_view = normalize((frame.view * vec4f(refl, 0.0)).xyz);
    let refl_uv = screen_probe(p_view, refl_view);
    glass_probe_debug_capture(&sg_probe_debug, refl_uv, p_view, false);
    var refl_color = miss_radiance(refl);
    if (refl_uv.x >= 0.0) {
        refl_color = textureSampleLevel(gi_applied, linear_sampler, refl_uv, 0.0).rgb;
    }

    // Шлик-смесь: на скользящих углах — зеркало, лоб — окно.
    let f = glass_dielectric_fresnel(unit_rd, n, ior, exiting);
    //%SG_FIXED_PROBE_END%
    // Шейдер-граф (SG3): блок заменяется кодогенератором; итог обязан
    // определить sg_glass_color и sg_glass_alpha (дефолт — чистая смесь,
    // непрозрачная: альфа оживает при «Смешение = Alpha» в настройках).
    //%SG_BEGIN%
    let sg_glass_color = mix(refr_color, refl_color, f);
    let sg_glass_alpha = 1.0;
    //%SG_END%
    if (SG_PROBE_DEBUG != 0u) {
        return vec4f(sg_probe_debug.rgb, 1.0);
    }
    return vec4f(sg_glass_color, sg_glass_alpha);
}

@fragment
fn fs_glass(in: GlassVsOut, @builtin(front_facing) ff: bool) -> @location(0) vec4f {
    return shade_glass(in, ff);
}

// Transparent motion uses the identical Shader Graph evaluation (including
// discard) as the color/depth passes. Alpha-over accumulates premultiplied
// NDC motion into RGBA16F; the final resolve blends it over opaque velocity.
@fragment
fn fs_glass_motion(in: GlassVsOut, @builtin(front_facing) ff: bool) -> @location(0) vec4f {
    return glass_motion_value(in, clamp(shade_glass(in, ff).a, 0.0, 1.0));
}

fn glass_motion_value(in: GlassVsOut, alpha: f32) -> vec4f {
    let now = in.clip_now;
    let prev = in.clip_prev;
    let motion = select(vec2f(0.0), clamp(now.xy / max(now.w, 0.000001) - prev.xy / max(prev.w, 0.000001), vec2f(-2.0), vec2f(2.0)), now.w > 0.0 && prev.w > 0.0);
    return vec4f(motion, 0.0, alpha);
}

// TransparentDepth uses the exact same fragment evaluation as the color pass.
// Discard nodes in a Shader Graph must reject depth just as they reject color;
// unlike a vertex-only depth pipeline, this entry point executes those nodes.
@fragment
fn fs_glass_depth(in: GlassVsOut, @builtin(front_facing) ff: bool) {
    _ = shade_glass(in, ff);
}

struct GlassOitOut {
    @location(0) accum: vec4f,
    @location(1) reveal: vec4f,
    @location(2) additive: vec4f,
};

fn oit_weight(alpha: f32, depth: f32) -> f32 {
    let a = clamp(alpha, 0.0, 1.0);
    let proximity = clamp(1.0 - clamp(depth, 0.0, 1.0) * 0.9, 0.1, 1.0);
    return clamp((a * 8.0 + 0.01) * proximity * proximity * proximity, 0.01, 32.0);
}

@fragment
fn fs_glass_oit_alpha(
    in: GlassVsOut,
    @builtin(front_facing) ff: bool,
) -> GlassOitOut {
    let shaded = shade_glass(in, ff);
    let alpha = clamp(shaded.a, 0.0, 1.0);
    let weight = oit_weight(alpha, in.pos.z);
    var out: GlassOitOut;
    out.accum = vec4f(shaded.rgb * alpha * weight, alpha * weight);
    out.reveal = vec4f(alpha);
    out.additive = vec4f(0.0);
    return out;
}

@fragment
fn fs_glass_oit_additive(
    in: GlassVsOut,
    @builtin(front_facing) ff: bool,
) -> GlassOitOut {
    let shaded = shade_glass(in, ff);
    var out: GlassOitOut;
    out.accum = vec4f(0.0);
    out.reveal = vec4f(0.0);
    out.additive = vec4f(shaded.rgb, 0.0);
    return out;
}
