use super::*;

/// Маркеры заменяемого блока поверхности в mesh.wgsl.
pub const SG_BEGIN: &str = "//%SG_BEGIN%";
pub const SG_END: &str = "//%SG_END%";

/// Маркеры заменяемого блока vertex-стадии (SG18b) — в ОБЕИХ vs-функциях
/// mesh.wgsl (vs_mesh и vs_mesh_skinned); кодоген вставляет между ними
/// вычисление смещений и операторы `vs_pos = vs_pos + …` и т.д.
pub const SG_VS_BEGIN: &str = "//%SG_VS_BEGIN%";
pub const SG_VS_END: &str = "//%SG_VS_END%";

/// Маркер полей кастомных интерполяторов (SG27g) в struct VsOutGBuffer:
/// кодоген заменяет строку на `@location(N) sg_v_<имя>: <тип>,`.
pub const SG_VSOUT_EXTRA: &str = "//%SG_VSOUT_EXTRA%";
/// Маркер записей интерполяторов (SG27g) в vs_mesh И vs_mesh_skinned:
/// Маркеры констант пробы экрана (SG50) в glass.wgsl: спан между ними
/// (три const SG_PROBE_*) подменяется кодогеном на значения настроек
/// glass-графа (`SgProbe`); дефолт в шаблоне — прежнее поведение пробы.
pub const SG_PROBE_BEGIN: &str = "//%SG_PROBE_BEGIN%";
pub const SG_PROBE_END: &str = "//%SG_PROBE_END%";

/// Маркеры «фиксированных» проб прелюдии стекла (SG52-follow-up) в
/// glass.wgsl: спан между ними (пробы refr/refl шаблона + Шлик) читает
/// только дефолтный блок графа; граф со своими пробами/своим цветом к нему
/// не обращается — кодоген вырезает спан целиком (двойной марш по глубине).
/// unit_rd/p_view — вне спана: их читает нода «Проба экрана».
pub const SG_FIXED_PROBE_BEGIN: &str = "//%SG_FIXED_PROBE_BEGIN%";
pub const SG_FIXED_PROBE_END: &str = "//%SG_FIXED_PROBE_END%";
/// каждый экземпляр заменяется на `out.sg_v_<имя> = …;` (String::replace
/// попадает в обе функции).
pub const SG_VSOUT_INIT: &str = "//%SG_VSOUT_INIT%";
/// Маркер деклараций целей чтения MaterialPass-пасса (group 2).
pub const SG_PASS_READ_DECLS: &str = "//%SG_PASS_READ_DECLS%";
/// Маркер полей fragment output MaterialPass-пасса.
pub const SG_PASS_OUT_FIELDS: &str = "//%SG_PASS_OUT_FIELDS%";

/// Эпилог surface-блока (SG7b): tangent-space нормаль графа → мир через
/// screen-space TBN (cotangent frame по производным мировой позиции и UV).
/// Читает sg_normal (порт normal выхода; (0,0,1) — «карты нет»), пишет
/// n_view — его код ниже маркеров ждёт так же, как раньше ждала строка с
/// in.normal. Базис строится вокруг geom_n (развёрнутая на бэкфейсе
/// нормаль, как в дефолтном теле) — иначе SG-поверхность шейдит обратную
/// сторону нормалью ОТ зрителя: один ambient, выбитая автоэкспозицией.
/// Эпилог в шаблоне не живёт: дефолтный пайплайн (без графа)
/// компилирует mesh.wgsl как есть, а генератор дописывает его в блок.
/// select, не ветвление — dpdx обязаны быть в uniform control flow.
/// Фрейм ортонормирован вокруг N (Грам–Шмидт): сырой dpdx-фрейм лежит в
/// плоскости треугольника и не ортогонален гладкой нормали — реконструкция
/// через незамкнутый фрейм скашивала нормаль к плоскости грани (фасеты на
/// гладкой поверхности с нормал-картой, 48).
pub const SURFACE_EPILOGUE: &str = concat!(
    "    // Нормаль графа (SG7b): screen-space TBN; (0,0,1) — бит-в-бит геометрия.\n",
    "    let sg_t1 = dpdx(in.world);\n",
    "    let sg_t2 = dpdy(in.world);\n",
    "    let sg_u1 = dpdx(in.uv);\n",
    "    let sg_u2 = dpdy(in.uv);\n",
    "    let sg_tan_raw = sg_t1 * sg_u2.y - sg_t2 * sg_u1.y;\n",
    "    let sg_bit_raw = sg_t2 * sg_u1.x - sg_t1 * sg_u2.x;\n",
    "    let t0 = sg_tan_raw - geom_n * dot(sg_tan_raw, geom_n);\n",
    "    let sg_tan = select(normalize(cross(geom_n, normalize(sg_bit_raw))), normalize(t0), length(t0) > 1e-9);\n",
    "    let b0 = sg_bit_raw - geom_n * dot(sg_bit_raw, geom_n) - sg_tan * dot(sg_bit_raw, sg_tan);\n",
    "    let sg_bit = select(normalize(cross(geom_n, sg_tan)), normalize(b0), length(b0) > 1e-9);\n",
    "    let sg_n = resolve_surface_normal(geom_n, sg_tan, sg_bit, sg_normal);\n",
    "    let n_view = (frame.view * vec4f(sg_n, 0.0)).xyz;\n",
);

/// Общая с экранным проходом видимость CSM без temporal accumulation.
pub const SG_SHADOW_DECLS: &str = r#"
#import "csm_visibility.wgsl"

@group(1) @binding(6) var sg_shadow_atlas: texture_depth_2d;
@group(1) @binding(7) var sg_shadow_sampler: sampler;

// Fragment-private: initialized before the graph, never inside its dynamic branches.
var<private> sg_csm_surface_world: vec3f;
var<private> sg_csm_surface_plane: vec3f;
var<private> sg_csm_input_normal: vec3f;

fn sg_custom_shadow(world: vec3f, normal: vec3f) -> f32 {
    let strength = clamp(frame.shadows.x, 0.0, 1.0);
    if (strength <= 0.0001) {
        return 1.0;
    }
    // До shadow TAA используем стабильную в мире ориентацию диска.
    // Preserve deliberately overridden query positions and normals. Flipping the
    // normal has no effect on a two-sided CSM receiver.
    let surface_n = all(normal == sg_csm_input_normal) || all(normal == -sg_csm_input_normal);
    let on_surface = all(world == sg_csm_surface_world) && surface_n;
    let plane = select(normal, sg_csm_surface_plane, on_surface);
    let vis = csm_visibility(sg_shadow_atlas, world, plane, vec2f(0.0));
    return mix(1.0, vis, strength);
}

"#;

/// Fixed prologue outside user graph control flow; matched exactly on WGSL reimport.
pub(crate) const SG_SHADOW_RECEIVER_INIT: &str = "sg_csm_surface_world = in.world;\n    sg_csm_input_normal = geom_n;\n    sg_csm_surface_plane = csm_unit_plane(dpdx(in.world), dpdy(in.world), geom_n);\n    ";

/// В ShadowCaster нельзя читать sg_shadow_atlas: это depth attachment текущего
/// прохода. Нейтральная заглушка сохраняет остальную alpha/cutout-цепочку
/// вместо прежнего фолбэка всего теневого шейдера.
pub const SG_SHADOW_CASTER_STUB: &str = r#"
fn sg_custom_shadow(_world: vec3f, _normal: vec3f) -> f32 {
    return 1.0;
}

"#;

/// Декларации теней точечных огней (38d в SG): инжектятся в surface-вариант
/// ТОЛЬКО когда граф использует ноду [`SgNodeKind::PointShadowAtten`].
/// Атлас граней — bgl_geometry_sg b24 (только у SG-вариантов; лимит
/// сэмпл-текстур считается по лейауту — см. NB в bgl_frame). Сэмплер НЕ
/// объявляется: бюджет сэмплеров фрагментной стадии 16/16 (2 legacy +
/// sg_shadow_sampler + 13 пресетов), comparison-сэмплер не влезает —
/// сравнение глубины ручное (как sg_custom_shadow), сэмплер приходит
/// параметром (material_sampler g0b4 — объявлен во всех mesh-шаблонах;
/// инжект после последнего `#import` попадает ДО его декларации, поэтому
/// параметр, а не глобал). Логика — зеркало point_shadow_factor
/// (common.wgsl): normal-offset, выбор грани, кламп тапов в свой тайл,
/// bias 0.004; 4 тапа крестом через textureSampleLevel + select.
pub const SG_POINT_SHADOW_DECLS: &str = concat!(
    "\n// Атлас теней точечных (38d): только для графов с point-shadow-atten.\n",
    "@group(1) @binding(24) var sg_point_atlas: texture_depth_2d;\n\n",
    "fn sg_point_shadow(world: vec3f, n: vec3f, pl: PointLight, smp: sampler) -> f32 {\n",
    "    let tile1 = pl.cone.z;\n",
    "    if (tile1 < 0.5 || frame.shadows.x < 0.5) {\n",
    "        return 1.0;\n",
    "    }\n",
    "    let base = u32(tile1) - 1u;\n",
    "    let to_light = pl.pos_radius.xyz;\n",
    "    let texel_world = pl.pos_radius.w / 512.0;\n",
    "    let p = world + n * texel_world * 1.5;\n",
    "    let dp = p - to_light;\n",
    "    let dist_p = length(dp);\n",
    "    let dir_p = dp / max(dist_p, 1e-4);\n",
    "    let a = abs(dir_p);\n",
    "    var face = 0u;\n",
    "    if (a.x >= a.y && a.x >= a.z) {\n",
    "        face = select(1u, 0u, dir_p.x > 0.0);\n",
    "    } else if (a.y >= a.z) {\n",
    "        face = select(3u, 2u, dir_p.y > 0.0);\n",
    "    } else {\n",
    "        face = select(5u, 4u, dir_p.z > 0.0);\n",
    "    }\n",
    "    var s = vec3f(0.0, 0.0, 1.0);\n",
    "    var u = vec3f(0.0, 1.0, 0.0);\n",
    "    var fwd = vec3f(1.0, 0.0, 0.0);\n",
    "    if (face == 1u) {\n",
    "        s = vec3f(0.0, 0.0, -1.0); fwd = vec3f(-1.0, 0.0, 0.0);\n",
    "    } else if (face == 2u) {\n",
    "        s = vec3f(1.0, 0.0, 0.0); u = vec3f(0.0, 0.0, 1.0); fwd = vec3f(0.0, 1.0, 0.0);\n",
    "    } else if (face == 3u) {\n",
    "        s = vec3f(-1.0, 0.0, 0.0); u = vec3f(0.0, 0.0, 1.0); fwd = vec3f(0.0, -1.0, 0.0);\n",
    "    } else if (face == 4u) {\n",
    "        s = vec3f(-1.0, 0.0, 0.0); fwd = vec3f(0.0, 0.0, 1.0);\n",
    "    } else if (face == 5u) {\n",
    "        s = vec3f(1.0, 0.0, 0.0); fwd = vec3f(0.0, 0.0, -1.0);\n",
    "    }\n",
    "    let df = max(dot(dir_p, fwd), 1e-4);\n",
    "    let ndc = vec2f(dot(dir_p, s), dot(dir_p, u)) / df;\n",
    "    let local = vec2f(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);\n",
    "    let tile = base + face;\n",
    "    let origin = vec2f(f32(tile % POINT_ATLAS_TILES), f32(tile / POINT_ATLAS_TILES));\n",
    "    let atlas_uv = (origin + local) * POINT_ATLAS_STEP;\n",
    "    let z_ref = dist_p / pl.pos_radius.w - 0.004;\n",
    "    let t = POINT_ATLAS_STEP / 512.0;\n",
    "    let uv_origin = vec2f(f32(tile % POINT_ATLAS_TILES), f32(tile / POINT_ATLAS_TILES))\n",
    "        * POINT_ATLAS_STEP;\n",
    "    let uv_lo = uv_origin + vec2f(0.5) * t;\n",
    "    let uv_hi = uv_origin + POINT_ATLAS_STEP - vec2f(0.5) * t;\n",
    "    var sum = 0.0;\n",
    "    sum += select(0.0, 1.0, textureSampleLevel(sg_point_atlas, smp, clamp(atlas_uv + vec2f(-0.75, 0.0) * t, uv_lo, uv_hi), 0) >= z_ref);\n",
    "    sum += select(0.0, 1.0, textureSampleLevel(sg_point_atlas, smp, clamp(atlas_uv + vec2f(0.75, 0.0) * t, uv_lo, uv_hi), 0) >= z_ref);\n",
    "    sum += select(0.0, 1.0, textureSampleLevel(sg_point_atlas, smp, clamp(atlas_uv + vec2f(0.0, -0.75) * t, uv_lo, uv_hi), 0) >= z_ref);\n",
    "    sum += select(0.0, 1.0, textureSampleLevel(sg_point_atlas, smp, clamp(atlas_uv + vec2f(0.0, 0.75) * t, uv_lo, uv_hi), 0) >= z_ref);\n",
    "    return clamp(sum * 0.25, 0.0, 1.0);\n",
    "}\n\n",
);

/// Декларации equirect-окружения (SG26f): инжектятся в surface-вариант,
/// когда граф (или .gsf-функция графа) использует ноды SampleCubemap /
/// BakedCubemap. Массив sg_env_tex биндит geometry-sg группу (g1b8); сэмплер
/// — общий material_sampler (g0b4, Repeat/linear: в equirect-UV u завёрнут
/// atan2'ем, v ∈ [0, π] клампится acos'ем — адрес режима не критичен).
/// Вставляется ПОСЛЕ последнего `#import` (как SG_SHADOW_DECLS).
pub const SG_ENV_DECLS: &str = concat!(
    "\n// Equirect-окружение (SG26f): только для графов с sample-cubemap.\n",
    "@group(1) @binding(8) var sg_env_tex: texture_2d_array<f32>;\n\n",
    // Направление → equirect UV (u = atan2/2π + ½, v = acos(y)/π), строка 0 —
    // зенит (как у HDRI-неба). normalize против NaN на нулевом dir.
    "fn sg_env_sample(dir: vec3f, layer: i32) -> vec3f {\n",
    "    let d = normalize(dir);\n",
    "    let uv = vec2f(\n",
    "        atan2(d.z, d.x) * 0.15915494309189535 + 0.5,\n",
    "        acos(clamp(d.y, -1.0, 1.0)) * 0.31830988618379067);\n",
    "    return textureSample(sg_env_tex, material_sampler, uv, layer).rgb;\n",
    "}\n\n",
);

/// Декларации planar-отражения (Этап 5 плана отражений): инжектятся в
/// surface-вариант, когда граф использует ноду «Планарное отражение».
/// PlanarParams (g1b4) пишет prepare зеркальным VP + плоскостью;
/// planar_reflect_tex (g1b5) — таргет зеркального кадра (960×540 RGBA16F).
/// Биндит geometry-sg группа (bgl_geometry_sg); дефолтный gbuffer-пайплайн
/// (bgl_geometry) их не содержит. Сэмплер — общий material_sampler (g0b4).
/// Вставляется ПОСЛЕ последнего `#import` (как SG_ENV_DECLS).
pub const SG_PLANAR_DECLS: &str = concat!(
    "\n// Planar-отражение (план отражений, Этап 5): только для графов с нодой.\n",
    "struct PlanarParams {\n",
    "    view_proj: mat4x4f,\n",
    "    plane_y: f32,\n",
    "    enabled: f32,\n",
    "    inv_res_x: f32,\n",
    "    inv_res_y: f32,\n",
    "}\n\n",
    "@group(1) @binding(4) var<uniform> planar_params: PlanarParams;\n",
    "@group(1) @binding(5) var planar_reflect_tex: texture_2d<f32>;\n\n",
);

/// Декларации planar-отражения для glass-шаблонов (Этап 9 доработки
/// отражений): те же PlanarParams/зеркальная текстура, но glass-группы
/// держат их на b7/b8 — b4 занят сэмплером, b5 у SG-варианта — страница
/// параметров, b6 — gi_applied (Этап 4). Биндят build_glass_group/
/// build_glass_sg_group.
pub const SG_PLANAR_DECLS_GLASS: &str = concat!(
    "\n// Planar-отражение (Этап 9 доработки отражений): glass-слоты b7/b8.\n",
    "struct PlanarParams {\n",
    "    view_proj: mat4x4f,\n",
    "    plane_y: f32,\n",
    "    enabled: f32,\n",
    "    inv_res_x: f32,\n",
    "    inv_res_y: f32,\n",
    "}\n\n",
    "@group(1) @binding(7) var<uniform> planar_params: PlanarParams;\n",
    "@group(1) @binding(8) var planar_reflect_tex: texture_2d<f32>;\n\n",
);

/// Декларации запечённого diffuse GI (APV) для surface-графов. Численная
/// конвенция повторяет probes.wgsl: SH L2, 8 углов, кроссфейд вольюмов и
/// irradiance E(n) = 4π·Σc_i·Y_i. Albedo сознательно не применяется.
/// New alias kept separate so legacy WGSL exports retain their exact header.
pub const SG_APV_GI_ALIAS: &str = concat!(
    "fn sg_sample_apv_gi(world: vec3f, n: vec3f) -> vec3f {\n",
    "    let l2 = dot(n,n);\n",
    "    if !(l2 > 1e-8 && l2 < 1e20) { return vec3f(0.0); }\n",
    "    let e = sg_sample_irradiance(world, n * inverseSqrt(l2));\n",
    "    if !all(abs(e) < vec3f(1e20)) { return vec3f(0.0); }\n",
    "    return max(e, vec3f(0.0));\n",
    "}\n\n",
);
pub const SG_APV_GI_SHADOW_STUB: &str =
    "fn sg_sample_apv_gi(world: vec3f, n: vec3f) -> vec3f { return vec3f(0.0); }\n";

pub const SG_APV_DECLS: &str = concat!(
    "\n// APV irradiance: только для графов с sample-irradiance.\n",
    "const SG_APV_MAX_ENTRIES: u32 = 64u;\n",
    "const SG_APV_EVAL_4PI: f32 = 12.5663706;\n",
    "const SG_APV_FADE: f32 = 1.0;\n\n",
    "struct SgApvVolumeMeta {\n",
    "    dims: vec4f,\n",
    "    origin: vec4f,\n",
    "    spacing: vec4f,\n",
    "    sh_offset: vec4f,\n",
    "}\n\n",
    "struct SgApvTable {\n",
    "    count: vec4f,\n",
    "    items: array<SgApvVolumeMeta, 64>,\n",
    "}\n\n",
    "@group(1) @binding(26) var<uniform> sg_apv_table: SgApvTable;\n",
    "@group(1) @binding(27) var<storage, read> sg_apv_sh: array<f32>;\n\n",
    "fn sg_apv_corner_offset(sh_offset: u32, o: vec3u, nx: u32, nxy: u32) -> u32 {\n",
    "    return (sh_offset + o.x + o.y * nx + o.z * nxy) * 27u;\n",
    "}\n\n",
    "fn sg_apv_sh2_eval(base: u32, n: vec3f) -> vec3f {\n",
    "    let x = n.x;\n",
    "    let y = n.y;\n",
    "    let z = n.z;\n",
    "    var acc = vec3f(0.0);\n",
    "    acc += vec3f(sg_apv_sh[base], sg_apv_sh[base + 1u], sg_apv_sh[base + 2u]) * 0.282095;\n",
    "    acc += vec3f(sg_apv_sh[base + 3u], sg_apv_sh[base + 4u], sg_apv_sh[base + 5u]) * (0.488603 * y);\n",
    "    acc += vec3f(sg_apv_sh[base + 6u], sg_apv_sh[base + 7u], sg_apv_sh[base + 8u]) * (0.488603 * z);\n",
    "    acc += vec3f(sg_apv_sh[base + 9u], sg_apv_sh[base + 10u], sg_apv_sh[base + 11u]) * (0.488603 * x);\n",
    "    acc += vec3f(sg_apv_sh[base + 12u], sg_apv_sh[base + 13u], sg_apv_sh[base + 14u]) * (1.092548 * x * y);\n",
    "    acc += vec3f(sg_apv_sh[base + 15u], sg_apv_sh[base + 16u], sg_apv_sh[base + 17u]) * (1.092548 * y * z);\n",
    "    acc += vec3f(sg_apv_sh[base + 18u], sg_apv_sh[base + 19u], sg_apv_sh[base + 20u]) * (0.315392 * (3.0 * z * z - 1.0));\n",
    "    acc += vec3f(sg_apv_sh[base + 21u], sg_apv_sh[base + 22u], sg_apv_sh[base + 23u]) * (1.092548 * x * z);\n",
    "    acc += vec3f(sg_apv_sh[base + 24u], sg_apv_sh[base + 25u], sg_apv_sh[base + 26u]) * (0.546274 * (x * x - y * y));\n",
    "    return acc * SG_APV_EVAL_4PI;\n",
    "}\n\n",
    "fn sg_apv_volume_irradiance(m: SgApvVolumeMeta, world: vec3f, n: vec3f) -> vec3f {\n",
    "    let dims = m.dims.xyz;\n",
    "    let g = (world - m.origin.xyz) / m.spacing.xyz;\n",
    "    let base = clamp(floor(g), vec3f(0.0), dims - vec3f(2.0));\n",
    "    let f = g - base;\n",
    "    let nx = u32(dims.x + 0.5);\n",
    "    let nxy = nx * u32(dims.y + 0.5);\n",
    "    let b = vec3u(u32(base.x + 0.5), u32(base.y + 0.5), u32(base.z + 0.5));\n",
    "    let sh0 = u32(m.sh_offset.x + 0.5);\n",
    "    let c000 = sg_apv_sh2_eval(sg_apv_corner_offset(sh0, b, nx, nxy), n);\n",
    "    let c100 = sg_apv_sh2_eval(sg_apv_corner_offset(sh0, b + vec3u(1u, 0u, 0u), nx, nxy), n);\n",
    "    let c010 = sg_apv_sh2_eval(sg_apv_corner_offset(sh0, b + vec3u(0u, 1u, 0u), nx, nxy), n);\n",
    "    let c110 = sg_apv_sh2_eval(sg_apv_corner_offset(sh0, b + vec3u(1u, 1u, 0u), nx, nxy), n);\n",
    "    let c001 = sg_apv_sh2_eval(sg_apv_corner_offset(sh0, b + vec3u(0u, 0u, 1u), nx, nxy), n);\n",
    "    let c101 = sg_apv_sh2_eval(sg_apv_corner_offset(sh0, b + vec3u(1u, 0u, 1u), nx, nxy), n);\n",
    "    let c011 = sg_apv_sh2_eval(sg_apv_corner_offset(sh0, b + vec3u(0u, 1u, 1u), nx, nxy), n);\n",
    "    let c111 = sg_apv_sh2_eval(sg_apv_corner_offset(sh0, b + vec3u(1u, 1u, 1u), nx, nxy), n);\n",
    "    let x00 = mix(c000, c100, f.x);\n",
    "    let x10 = mix(c010, c110, f.x);\n",
    "    let x01 = mix(c001, c101, f.x);\n",
    "    let x11 = mix(c011, c111, f.x);\n",
    "    return mix(mix(x00, x10, f.y), mix(x01, x11, f.y), f.z);\n",
    "}\n\n",
    "fn sg_sample_irradiance(world: vec3f, n: vec3f) -> vec3f {\n",
    "    let count = u32(sg_apv_table.count.x + 0.5);\n",
    "    var acc = vec3f(0.0);\n",
    "    var wsum = 0.0;\n",
    "    for (var vi = 0u; vi < SG_APV_MAX_ENTRIES; vi++) {\n",
    "        if (vi >= count) {\n",
    "            break;\n",
    "        }\n",
    "        let m = sg_apv_table.items[vi];\n",
    "        let dims = m.dims.xyz;\n",
    "        let g = (world - m.origin.xyz) / m.spacing.xyz;\n",
    "        if (any(g < vec3f(0.0)) || any(g > dims - vec3f(1.0))) {\n",
    "            continue;\n",
    "        }\n",
    "        let inside = min(g, dims - vec3f(1.0) - g) * m.spacing.xyz;\n",
    "        let w = clamp(min(inside.x, min(inside.y, inside.z)) / SG_APV_FADE, 0.0, 1.0);\n",
    "        if (w <= 0.0) {\n",
    "            continue;\n",
    "        }\n",
    "        acc += sg_apv_volume_irradiance(m, world, n) * w;\n",
    "        wsum += w;\n",
    "    }\n",
    "    if (wsum <= 0.0) {\n",
    "        return vec3f(0.0);\n",
    "    }\n",
    "    return acc / wsum;\n",
    "}\n\n",
);

/// Декларации reflection-проб для surface-графов. Возвращается radiance без
/// split-sum BRDF: F0/Fresnel/AO выбирает сам граф. Выбор пробы и веса
/// повторяют gi_apply.wgsl, включая per-object Blend/Off/Simple.
pub const SG_REFLECTION_PROBE_DECLS: &str = concat!(
    "\n// Reflection probes: только для графов с sample-reflection-probe.\n",
    "const SG_REFLECTION_MIPS: f32 = 8.0;\n\n",
    "struct SgReflectionProbeParams {\n",
    "    pos_radius: vec4f,\n",
    "    blend_int: vec4f,\n",
    "    box_center: vec4f,\n",
    "    box_ext: vec4f,\n",
    "    inv_rot0: vec4f,\n",
    "    inv_rot1: vec4f,\n",
    "    inv_rot2: vec4f,\n",
    "}\n\n",
    "@group(1) @binding(28) var sg_reflection_cubes: texture_cube_array<f32>;\n",
    "@group(1) @binding(29) var<uniform> sg_reflection_params: array<SgReflectionProbeParams, 16>;\n\n",
    "fn sg_reflection_box_local(p: SgReflectionProbeParams, world: vec3f) -> vec3f {\n",
    "    let d = world - p.box_center.xyz;\n",
    "    return vec3f(dot(p.inv_rot0.xyz, d), dot(p.inv_rot1.xyz, d), dot(p.inv_rot2.xyz, d));\n",
    "}\n\n",
    "fn sg_reflection_weight(p: SgReflectionProbeParams, world: vec3f) -> f32 {\n",
    "    if (p.blend_int.z < 0.5) {\n",
    "        let d = distance(world, p.pos_radius.xyz);\n",
    "        return 1.0 - smoothstep(p.pos_radius.w - p.blend_int.x, p.pos_radius.w, d);\n",
    "    }\n",
    "    let pl = sg_reflection_box_local(p, world);\n",
    "    let q = abs(pl) - p.box_ext.xyz;\n",
    "    if (q.x > 0.0 || q.y > 0.0 || q.z > 0.0) {\n",
    "        return 0.0;\n",
    "    }\n",
    "    let d_in = -max(q.x, max(q.y, q.z));\n",
    "    return smoothstep(0.0, max(p.blend_int.x, 1e-3), d_in);\n",
    "}\n\n",
    "fn sg_reflection_project_dir(p: SgReflectionProbeParams, world: vec3f, r: vec3f) -> vec3f {\n",
    "    let pl = sg_reflection_box_local(p, world);\n",
    "    var rl = vec3f(dot(p.inv_rot0.xyz, r), dot(p.inv_rot1.xyz, r), dot(p.inv_rot2.xyz, r));\n",
    "    rl = select(vec3f(1e-9), rl, abs(rl) > vec3f(1e-9));\n",
    "    let he = p.box_ext.xyz;\n",
    "    let t1 = (-he - pl) / rl;\n",
    "    let t2 = (he - pl) / rl;\n",
    "    let tmin = max(max(min(t1.x, t2.x), min(t1.y, t2.y)), min(t1.z, t2.z));\n",
    "    let tmax = min(min(max(t1.x, t2.x), max(t1.y, t2.y)), max(t1.z, t2.z));\n",
    "    if (tmax <= 0.0 || tmin > tmax) {\n",
    "        return r;\n",
    "    }\n",
    "    let hit_local = pl + rl * tmax;\n",
    "    let hit_world = p.box_center.xyz + p.inv_rot0.xyz * hit_local.x\n",
    "        + p.inv_rot1.xyz * hit_local.y + p.inv_rot2.xyz * hit_local.z;\n",
    "    return normalize(hit_world - p.pos_radius.xyz);\n",
    "}\n\n",
    "fn sg_reflection_probe_code(params6w: f32) -> u32 {\n",
    "    return bitcast<u32>(params6w) & MASK_PROBE_MASK;\n",
    "}\n\n",
    "fn sg_sample_reflection_probe(\n",
    "    world: vec3f, n: vec3f, v: vec3f, rough: f32, pcode: u32,\n",
    ") -> vec3f {\n",
    "    if (pcode == 1u) {\n",
    "        return vec3f(0.0);\n",
    "    }\n",
    "    let r_base = reflect(-normalize(v), normalize(n));\n",
    "    let lod = clamp(rough, 0.0, 1.0) * (SG_REFLECTION_MIPS - 1.0);\n",
    "    var acc = vec3f(0.0);\n",
    "    var w_acc = 0.0;\n",
    "    if (pcode >= 2u) {\n",
    "        let slot = pcode - 2u;\n",
    "        let p = sg_reflection_params[slot];\n",
    "        if (p.pos_radius.w > 0.0) {\n",
    "            let w = sg_reflection_weight(p, world);\n",
    "            if (w > 0.0) {\n",
    "                var r = r_base;\n",
    "                if (p.blend_int.z > 0.5 && p.blend_int.w > 0.5) {\n",
    "                    r = sg_reflection_project_dir(p, world, r_base);\n",
    "                }\n",
    "                let radiance = textureSampleLevel(\n",
    "                    sg_reflection_cubes, material_sampler, r, i32(slot), lod,\n",
    "                ).rgb;\n",
    "                acc = radiance * (w * p.blend_int.y);\n",
    "                w_acc = w;\n",
    "            }\n",
    "        }\n",
    "    }\n",
    "    for (var i = 0u; i < 16u; i++) {\n",
    "        if (pcode >= 2u) {\n",
    "            break;\n",
    "        }\n",
    "        let p = sg_reflection_params[i];\n",
    "        if (p.pos_radius.w <= 0.0 || w_acc >= 1.0) {\n",
    "            continue;\n",
    "        }\n",
    "        let w = sg_reflection_weight(p, world);\n",
    "        if (w <= 0.0) {\n",
    "            continue;\n",
    "        }\n",
    "        let take = min(w, 1.0 - w_acc);\n",
    "        var r = r_base;\n",
    "        if (p.blend_int.z > 0.5 && p.blend_int.w > 0.5) {\n",
    "            r = sg_reflection_project_dir(p, world, r_base);\n",
    "        }\n",
    "        let radiance = textureSampleLevel(\n",
    "            sg_reflection_cubes, material_sampler, r, i32(i), lod,\n",
    "        ).rgb;\n",
    "        acc += radiance * (take * p.blend_int.y);\n",
    "        w_acc += take;\n",
    "    }\n",
    "    return select(vec3f(0.0), acc, w_acc > 0.0);\n",
    "}\n\n",
);

/// Экранные GI/SSR: заглушки РАННИХ вариантов (gbuffer/forward/shadow/
/// planar/probe_capture). В этих фазах экранные текстуры текущего кадра
/// ещё не существуют (или недоступны без feedback), поэтому нода возвращает
/// 0 — ранний gbuffer-проход получается direct-only, а вклад экранного
/// indirect подключается в графе аддитивно. Настоящие значения даёт только
/// поздний custom-indirect проход (SG_SCREEN_INDIRECT_DECLS).
pub const SG_DIRECTIONAL_GI_STUBS: &str = concat!(
    "fn sg_sample_directional_gi(uv: vec2f, normal: vec3f) -> vec3f { return vec3f(0.0); }\n",
    "fn sg_gi_dominant_direction(uv: vec2f) -> vec3f { return vec3f(0.0); }\n",
    "fn sg_gi_directionality(uv: vec2f) -> f32 { return 0.0; }\n",
    "fn sg_gi_confidence(uv: vec2f) -> f32 { return 0.0; }\n",
);

pub const SG_SCREEN_INDIRECT_STUBS: &str = concat!(
    "\n// Экранные GI/SSR: ранняя фаза — данных ещё нет, честный 0.\n",
    "fn sg_sample_screen_gi(uv: vec2f) -> vec3f {\n",
    "    return vec3f(0.0);\n",
    "}\n\n",
    "fn sg_sample_ssr(uv: vec2f) -> vec3f {\n",
    "    return vec3f(0.0);\n",
    "}\n\n",
);

/// Экранные GI/SSR: ПОЗДНИЙ custom-indirect проход (стадия custom_indirect,
/// между gi_apply и forward_lit). Отдельная паритетная группа 3 пайплайна
/// [frame, geometry_sg, fade, sg_screen_indirect]: b0 — ¼-буфер gi_trace (сырой
/// irradiance, без albedo/AO/bossing), b1 — накопленная SSR-дельта текущего
/// кадра (specular-вклад с движковым BRDF), b2 — главная глубина для
/// depth-aware апсемпла. Группа отделена от geometry_sg, чтобы остальные
/// пайплайны и их layout не менялись.
pub const SG_SCREEN_INDIRECT_DECLS: &str = concat!(
    "\n// Экранные GI/SSR: поздний custom-indirect проход (group 3).\n",
    "@group(3) @binding(0) var sg_gi_tex: texture_2d<f32>;\n",
    "@group(3) @binding(1) var sg_ssr_delta: texture_2d<f32>;\n",
    "@group(3) @binding(2) var sg_screen_depth: texture_depth_2d;\n\n",
    include_str!("../../../../shaders/sg_directional_gi.wgsl"),
    "\n",
    "// Depth-aware 3×3 апсемпл ¼-буфера GI: упрощённый gi_filter (только\n",
    "// глубина — gbuffer1/ssao в поздней группе не биндятся). Возвращает\n",
    "// сырой irradiance: albedo/AO/bossing применяет граф.\n",
    "fn sg_sample_screen_gi(uv: vec2f) -> vec3f {\n",
    "    let d_dims = vec2f(textureDimensions(sg_screen_depth));\n",
    "    let depth = textureLoad(sg_screen_depth, vec2i(uv * d_dims), 0);\n",
    "    if (depth >= 1.0) {\n",
    "        return vec3f(0.0);\n",
    "    }\n",
    "    let z_c = linear_depth(depth);\n",
    "    let texel = 1.0 / vec2f(textureDimensions(sg_gi_tex));\n",
    "    var sum = vec3f(0.0);\n",
    "    var total = 0.0;\n",
    "    for (var j = -1; j <= 1; j++) {\n",
    "        for (var i = -1; i <= 1; i++) {\n",
    "            let tap_uv = clamp(uv + vec2f(f32(i), f32(j)) * texel, vec2f(0.0), vec2f(1.0));\n",
    "            let tap = textureSampleLevel(sg_gi_tex, material_sampler, tap_uv, 0).rgb;\n",
    "            let d_tap = textureLoad(sg_screen_depth, vec2i(tap_uv * d_dims), 0);\n",
    "            let w = 1.0 - clamp(abs(linear_depth(d_tap) - z_c) / (0.15 * max(z_c, 0.5)), 0.0, 1.0);\n",
    "            sum += tap * w;\n",
    "            total += w;\n",
    "        }\n",
    "    }\n",
    "    if (total < 0.01) {\n",
    "        return textureSampleLevel(sg_gi_tex, material_sampler, uv, 0).rgb;\n",
    "    }\n",
    "    return sum / total;\n",
    "}\n\n",
    "// Накопленная SSR-дельта текущего кадра (паритетный ресурс): готовый\n",
    "// specular-вклад с движковым BRDF, НЕ сырой radiance. При выключенном\n",
    "// SSR дельта нулевая (copy-режим накопителя).\n",
    "fn sg_sample_ssr(uv: vec2f) -> vec3f {\n",
    "    return textureSampleLevel(sg_ssr_delta, material_sampler, uv, 0).rgb;\n",
    "}\n\n",
);

/// Базовый исходник object-шейдера — шаблон кодогенерации surface-графов
/// (вариант пайплайна = mesh.wgsl с заменённым блоком между маркерами).
pub const MESH_WGSL: &str = include_str!("../../../../shaders/mesh.wgsl");
/// Шаблон forward-пасса непрозрачных forward-материалов (пасс
/// forward_lit, 2026-11-11): mesh_forward.wgsl — shading из shading.wgsl
/// поверх gi_applied. Маркеры %SG_*% те же; кодоген обязан инжектить
/// графовые ресурсы в группу 2 (световой набор shading.wgsl занимает 1).
pub const MESH_FORWARD_WGSL: &str = include_str!("../../../../shaders/mesh_forward.wgsl");
/// Depth-fill шаблон той же задачи (masked-заливка gbuffer: материал +
/// alpha-срез + velocity/mask, без шейдинга).
pub const MESH_FORWARD_FILL_WGSL: &str = include_str!("../../../../shaders/mesh_forward_fill.wgsl");
/// Шаблон теневого depth-only прохода surface-графов: per-графный срез
/// альфы в тенях (модель Unity Shader Graph — ShadowCaster из графа).
pub const SG_SHADOW_WGSL: &str = include_str!("../../../../shaders/sg_shadow.wgsl");
/// Шаблон forward-пасса стекла (графы [`SgKind::Glass`], SG3).
pub const GLASS_WGSL: &str = include_str!("../../../../shaders/glass.wgsl");
/// Шаблон пост-пасса (графы [`SgKind::Post`], SG4).
pub const POST_WGSL: &str = include_str!("../../../../shaders/post_graph.wgsl");
/// Шаблон sky-бейка (графы [`SgKind::Sky`]): радианс по направлению.
pub const SKY_WGSL: &str = include_str!("../../../../shaders/sky_graph.wgsl");
/// Шаблон частиц (графы [`SgKind::Particle`]): общий блок particle_shade —
/// color/alpha/normal/lighting/distortion/coverage до фрагментного эпилога.
pub const PARTICLES_WGSL: &str = include_str!("../../../../shaders/particles.wgsl");
/// Шаблон теневого прохода частиц (CSM/грани точечных): alpha-only depth,
/// кодоген редуцирует блок графа до порта «Альфа» ParticleOutput
/// (`sg_particle_alpha`). Дефолтное тело — albedo × particle color.
pub const PARTICLES_SHADOW_WGSL: &str = include_str!("../../../../shaders/particles_shadow.wgsl");
/// Шаблон compute-пасса (графы [`SgKind::Compute`], SG15).
pub const COMPUTE_WGSL: &str = include_str!("../../../../shaders/compute_graph.wgsl");
/// Volume host: depth-aware local raymarch.
pub const VOLUME_WGSL: &str = include_str!("../../../../shaders/volume_graph.wgsl");
/// Шаблон прохода многопроходного материала (SgKind::MaterialPass):
/// mesh-вершины + динамический fragment output под color targets пасса.
pub const MATERIAL_PASS_WGSL: &str = include_str!("../../../../shaders/material_pass.wgsl");

/// Шаблон под класс графа: исходник + имена финальных переменных,
/// которые блок обязан определить (их читает код после маркеров).
/// Err — у класса нет шаблона: Function эмиссится только через вызов
/// (FunctionCall), Free — через `shader_graph_universal::free_source`
/// (SG24a: ошибка вместо паники — класс приходит из ассета).
pub fn template_for(kind: SgKind) -> Result<(&'static str, &'static [&'static str]), String> {
    match kind {
        SgKind::Surface => Ok((
            MESH_WGSL,
            &[
                "sg_albedo",
                "sg_rough",
                "sg_metal",
                "sg_emissive",
                "sg_normal",
                // Кастомное освещение (SG12): 0/1/2 → канал gbuffer2.b (×0.5).
                "sg_shading_model",
                // Срез альфы (листва): discard в шаблоне после маркеров
                // режет фрагмент, если sg_alpha < params3.w.
                "sg_alpha",
                // Просвечивание (листва): маска SSS → gbuffer2.a →
                // backlight-термин light.wgsl.
                "sg_translucency",
                "sg_subsurface_weight",
                "sg_subsurface_color",
                "sg_subsurface_radius",
                "sg_thickness",
                "sg_custom_diffuse",
            ],
        )),
        // У MaterialPass финалы динамические (по color targets пасса) —
        // шаблонный кодоген surface-класса к нему не применяется.
        SgKind::MaterialPass => Ok((MATERIAL_PASS_WGSL, &[])),
        SgKind::Glass => Ok((GLASS_WGSL, &["sg_glass_color", "sg_glass_alpha"])),
        SgKind::Post => Ok((POST_WGSL, &["sg_color"])),
        SgKind::Sky => Ok((SKY_WGSL, &["sg_color"])),
        SgKind::Particle => Ok((
            PARTICLES_WGSL,
            &[
                "sg_particle_color",
                "sg_particle_alpha",
                // Этап 6: append-only порты эпилога.
                "sg_particle_normal",
                "sg_particle_lighting",
                "sg_particle_distortion",
                "sg_particle_coverage",
            ],
        )),
        SgKind::Compute => Ok((COMPUTE_WGSL, &["sg_color"])),
        SgKind::Decal => Ok((
            include_str!("../../../../shaders/decal.wgsl"),
            &[
                "sg_albedo",
                "sg_opacity",
                "sg_normal",
                "sg_normal_strength",
                "sg_rough",
                "sg_metal",
                "sg_angle_fade",
                "sg_depth_fade",
            ],
        )),
        SgKind::Volume => Ok((
            VOLUME_WGSL,
            &["sg_density", "sg_albedo", "sg_emission", "sg_anisotropy"],
        )),
        SgKind::Function => Err(format!(
            "{kind:?}: у функции нет своего шаблона — эмиссия через FunctionCall"
        )),
        SgKind::Free => Err(format!(
            "{kind:?}: у свободного графа нет шаблона — эмиссия через free_source"
        )),
    }
}

/// Contact mask is neutral in phases preceding shadow_taa and in ShadowCaster.
pub const SG_CONTACT_STUB: &str = r#"
fn sg_contact_shadow(_world: vec3f, _index: f32) -> f32 { return 1.0; }
"#;
pub const SG_CONTACT_LATE: &str = r#"
@group(3) @binding(10) var sg_contact_sun: texture_2d<f32>;
@group(3) @binding(11) var sg_contact_local: texture_2d<u32>;
fn sg_contact_shadow(world: vec3f, index: f32) -> f32 {
    return sg_contact_read(sg_contact_sun, sg_contact_local, world, index);
}
"#;
pub const SG_CONTACT_FORWARD: &str = r#"
@group(1) @binding(18) var sg_contact_sun: texture_2d<f32>;
fn sg_contact_shadow(world: vec3f, index: f32) -> f32 {
    return sg_contact_read(sg_contact_sun, local_contact_mask, world, index);
}
"#;
pub const SG_CONTACT_READ: &str = include_str!("../../../../shaders/sg_contact_read.wgsl");

/// No read of the current shadow history in early/forward/caster variants.
pub const SG_VGSF_STUBS: &str = concat!(
    "fn sg_vgsf_raw(_world: vec3f) -> f32 { return 1.0; }\n",
    "fn sg_vgsf_variance(_world: vec3f) -> f32 { return 0.0; }\n",
    "fn sg_vgsf_penumbra(_world: vec3f) -> f32 { return 0.0; }\n",
    "fn sg_vgsf_hit_distance(_world: vec3f) -> f32 { return -1.0; }\n",
    "fn sg_vgsf_confidence(_world: vec3f) -> f32 { return 0.0; }\n",
);
pub const SG_VGSF_LATE: &str = include_str!("../../../../shaders/sg_vgsf.wgsl");
