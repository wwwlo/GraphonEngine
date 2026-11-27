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
    "    let sg_n_world = normalize(sg_tan * sg_normal.x + sg_bit * sg_normal.y + geom_n * sg_normal.z);\n",
    "    let sg_n = select(geom_n, sg_n_world, any(sg_normal != vec3f(0.0, 0.0, 1.0)));\n",
    "    let n_view = (frame.view * vec4f(sg_n, 0.0)).xyz;\n",
);

/// Декларации теней (SG12c): инжектятся в surface-вариант ТОЛЬКО когда граф
/// использует ноду [`SgNodeKind::ShadowAtten`] — лимит
/// `max_sampled_textures_per_shader_stage` (16) wgpu считает по БИНД-ЛЕЙАУТУ
/// (не по использованию шейдером), поэтому атлас не может жить в общем
/// bgl_frame. Биндинг — группа 1 b6/b7 (`bgl_geometry_sg`, только у
/// SG-вариантов). Вставляется ПОСЛЕ последнего `#import`: хелпер зовёт
/// cascade_* из common.wgsl (WGSL требует объявления до использования).
pub const SG_SHADOW_DECLS: &str = concat!(
    "\n// Теневой атлас (SG12): только для графов с shadow-atten.\n",
    "@group(1) @binding(6) var sg_shadow_atlas: texture_depth_2d;\n",
    "@group(1) @binding(7) var sg_shadow_sampler: sampler;\n\n",
    // Один тап атласа по каскаду текущей view-дистанции — жёсткая тень
    // (сглаженное поле shadow_vis в gbuffer-фазе ещё не существует).
    // Вне диапазона каскадов — считаем освещённым.
    "fn sg_custom_shadow(world: vec3f) -> f32 {\n",
    "    if (frame.shadows.x < 0.5) {\n",
    "        return 1.0;\n",
    "    }\n",
    "    let view_dist = -(frame.view * vec4f(world, 1.0)).z;\n",
    "    let k = cascade_index(view_dist);\n",
    "    if (view_dist > cascade_split_far(k) || view_dist < cascade_split_near(k)) {\n",
    "        return 1.0;\n",
    "    }\n",
    "    let pos = frame.csm[k] * vec4f(world, 1.0);\n",
    "    let ndc = pos.xyz / pos.w;\n",
    "    let tile = cascade_tile(k);\n",
    "    let tuv = tile + vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * 0.5;\n",
    "    return select(0.0, 1.0, textureSampleLevel(sg_shadow_atlas, sg_shadow_sampler, tuv, 0) >= ndc.z - 0.002);\n",
    "}\n\n",
);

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
/// Шаблон compute-пасса (графы [`SgKind::Compute`], SG15).
pub const COMPUTE_WGSL: &str = include_str!("../../../../shaders/compute_graph.wgsl");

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
            ],
        )),
        SgKind::Glass => Ok((GLASS_WGSL, &["sg_glass_color", "sg_glass_alpha"])),
        SgKind::Post => Ok((POST_WGSL, &["sg_color"])),
        SgKind::Sky => Ok((SKY_WGSL, &["sg_color"])),
        SgKind::Compute => Ok((COMPUTE_WGSL, &["sg_color"])),
        SgKind::Function => Err(format!(
            "{kind:?}: у функции нет своего шаблона — эмиссия через FunctionCall"
        )),
        SgKind::Free => Err(format!(
            "{kind:?}: у свободного графа нет шаблона — эмиссия через free_source"
        )),
    }
}
