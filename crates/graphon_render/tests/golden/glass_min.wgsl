// Реалтайм-стекло (webray-диэлектрик в реальном времени): forward-пасс
// поверх готового LightBuffer. Физика уровня RTIOW/webray:
//   • преломление — честный Снелл (dielectric_refract), η = 1/ior при входе,
//     ior при выходе (фронт по dot(n, rd)); экранная аппроксимация: выходной
//     луч проецируется в экран, сэмплится копия сцены (scene_color);
//   • отражение — один экранный проб отражённого луча (марш по глубине,
//     как в SSR), промах — процедурное небо;
//   • смесь — Шлик по cosθ (тот же schlick_reflectance, что в pathtrace.wgsl).
// Пишет color replace (фон уже внутри refracted-сэмпла), depth read-only —
// прозрачные глубину и velocity не пишут (фиксируем как ограничение: TAA
// на стекле держится на общих клампах).
//
// Отладка: GRAPHON_GLASS=0 в screenshot отключает forward-пасс целиком.

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(1) @binding(2) var scene_color: texture_2d<f32>; // копия LightBuffer до стекла
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var linear_sampler: sampler;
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
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) @interpolate(flat) obj: u32,
    @location(3) uv: vec2f,
};

@vertex
fn vs_glass(in: VsIn, @builtin(instance_index) ii: u32) -> GlassVsOut {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(in.pos, 1.0);
    var out: GlassVsOut;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    out.obj = oi;
    out.uv = in.uv;
    return out;
}

// Снелл (зеркало pathtrace.wgsl / webray).
fn dielectric_refract(uv: vec3f, n: vec3f, etai_over_etat: f32) -> vec3f {
    let cos_theta = min(dot(-uv, n), 1.0);
    let r_out_perp = etai_over_etat * (uv + cos_theta * n);
    let r_out_para = -sqrt(abs(1.0 - dot(r_out_perp, r_out_perp))) * n;
    return r_out_perp + r_out_para;
}

fn schlick_reflectance(cosine: f32, refraction_ratio: f32) -> f32 {
    var r0 = (1.0 - refraction_ratio) / (1.0 + refraction_ratio);
    r0 = r0 * r0;
    return r0 + (1.0 - r0) * pow(1.0 - cosine, 5.0);
}

// Экранный проб луча: 16 шагов квадратичного марша по глубине; попадание —
// когда точка пересекает поверхность между шагами (спереди-назад), уточнение
// одной бисекцией. Промах или уход за экран — false.
fn screen_probe(p_view: vec3f, dir_view: vec3f) -> vec2f {
    let steps = 16u;
    let step0 = 0.12;
    var prev_t = 0.0;
    var prev_pos = p_view;
    for (var i = 1u; i <= steps; i++) {
        let t = step0 * f32(i * i);
        let pos = p_view + dir_view * t;
        let uv = project_to_uv(pos);
        if (any(uv < vec2f(0.0)) || any(uv > vec2f(1.0))) {
            return vec2f(-1.0);
        }
        let d = textureLoad(g_depth, vec2i(uv * vec2f(textureDimensions(g_depth))), 0);
        if (d < 1.0) {
            let surf_z = view_pos(uv, d).z;
            if (prev_pos.z >= surf_z && pos.z < surf_z) {
                // Бисекция: 4 шага между prev_t и t.
                var lo = prev_t;
                var hi = t;
                for (var b = 0u; b < 4u; b++) {
                    let mid = 0.5 * (lo + hi);
                    let m = p_view + dir_view * mid;
                    let muv = project_to_uv(m);
                    let md = textureLoad(g_depth, vec2i(muv * vec2f(textureDimensions(g_depth))), 0);
                    if (md < 1.0 && m.z < view_pos(muv, md).z) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                return project_to_uv(p_view + dir_view * hi);
            }
        }
        prev_pos = pos;
        prev_t = t;
    }
    return vec2f(-1.0);
}

@fragment
fn fs_glass(in: GlassVsOut, @builtin(front_facing) ff: bool) -> @location(0) vec4f {
    let object = instances[in.obj];
    let ior = max(object.params2.y, 1.01);
    let cam = frame.camera_pos.xyz;

    // Развёрнутая на бэкфейсе нормаль — тот же контракт, что в mesh.wgsl:
    // эмиссия SG-нод (TangentNormalToWorld) читает geom_n из шаблона.
    let glass_n = normalize(in.normal);
    let geom_n = select(-glass_n, glass_n, ff);

    let rd = normalize(in.world - cam);
    var n = normalize(in.normal);
    // Нормаль — против луча (фронтальная сторона), η по стороне границы.
    let exiting = dot(rd, n) > 0.0;
    if (exiting) {
        n = -n;
    }
    let eta = select(1.0 / ior, ior, exiting);

    // Преломлённый луч (мир) → экранная точка → сэмпл сцены.
    let unit_rd = normalize(rd);
    let refr = dielectric_refract(unit_rd, n, eta);
    let p_view = (frame.view * vec4f(in.world, 1.0)).xyz;
    let refr_view = normalize((frame.view * vec4f(refr, 0.0)).xyz);
    let refr_uv = screen_probe(p_view, refr_view);
    var refr_color = sky_radiance(refr, 0.0);
    if (refr_uv.x >= 0.0) {
        refr_color = textureSampleLevel(scene_color, linear_sampler, refr_uv, 0.0).rgb;
    }

    // Отражённый луч → экранная точка; промах — небо.
    let refl = reflect(unit_rd, n);
    let refl_view = normalize((frame.view * vec4f(refl, 0.0)).xyz);
    let refl_uv = screen_probe(p_view, refl_view);
    var refl_color = sky_radiance(refl, 0.0);
    if (refl_uv.x >= 0.0) {
        refl_color = textureSampleLevel(scene_color, linear_sampler, refl_uv, 0.0).rgb;
    }

    // Шлик-смесь: на скользящих углах — зеркало, лоб — окно.
    let f = schlick_reflectance(max(dot(-unit_rd, n), 0.0), eta);
    // Шейдер-граф (SG3): блок заменяется кодогенератором; итог обязан
    // определить sg_glass_color (дефолт — чистая смесь).
        // Шейдер-граф «golden-glass»: 2 нод, 1 связей (сгенерировано, не правится руками).
    let sg1_0 = object.albedo.rgb;
    let sg_glass_color = sg1_0;

    return vec4f(sg_glass_color, 1.0);
}
