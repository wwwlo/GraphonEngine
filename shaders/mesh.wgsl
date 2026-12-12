// GBuffer-пасс: геометрия → MRT { LightBuffer(emissive), GBuffer0..2 }.
// Раскладка — docs/RENDER_PIPELINE.md §5.

#import "common.wgsl"
#import "objects.wgsl"
#import "morph.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
// Палитра скиннинга (этап 13c): base блока инстанса — в Object.info.y.
// Статичный vs_mesh биндинг не объявляет — лейаут допускает неиспользуемые.
@group(1) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;
// Палитра прошлого кадра: скелетная составляющая velocity (SSR/TAA).
@group(1) @binding(25) var<storage, read> prev_skin_mats: array<mat4x4f>;

// Альбедо-текстуры материалов (этап 7b): массив слоёв, слой в info.w.
// Карты данных (44b): normal/MR — ЛИНЕЙНЫЙ массив (rgba8unorm, без sRGB-
// декода), слои в params3.x/.y; emissive-карта — в material_tex (sRGB),
// слой params3.z. Сэмплер общий.
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
// ClampToEdge-вариант (SG26e): текстурные ноды графа с флагом clamp.
@group(0) @binding(7) var material_sampler_clamp: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;

// Точечные огни кадра (SG12): нодам освещения шейдер-графа — те же данные,
// что и deferred-пассу. Биндинг уже был в bgl_frame (b1), объявляем
// (uniform — лимита сэмпл-текстур не касается). Теневой атлас сюда НЕ
// входит: лимит max_sampled_textures_per_shader_stage (16) считается по
// ЛЕЙАУТУ — декларация b6/b7 (группа 1 bgl_geometry_sg) и хелпер тени
// инжектятся кодогеном только графам с нодой shadow-atten
// (shader_graph::SG_SHADOW_DECLS).
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;

// Mesh blend (depth fade): копия prepass-глубины БЕЗ fade-инстансов
// (стадия fade_depth_copy; fade-меши в prepass discard'ятся — см.
// fs_prepass) — источник scene-z для mesh_blend_fade. Отдельная группа
// (bgl_fade), а не +1 в bgl_frame/bgl_geometry: лимит sampled textures
// считается по лейауту, а geometry-групп сотни. Используют fs_gbuffer и
// fs_gbuffer_late через общий sg_surface — prepass (fs_prepass) не требует.
@group(2) @binding(0) var fade_depth: texture_depth_2d;

// Смещение на регион меша своего дро задаёт динамический offset биндинга.

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    // Тангент (SG18a): xyz деформирует вершинная стадия шейдер-графа,
    // фрагмент получает через varying; w — знак битангента по MikkTSpace
    // (битангент = w·cross(n, t); нормал-карты графа — по-прежнему
    // screen-space TBN).
    @location(3) tangent: vec4f,
    // Цвет вершины (П4 vertex paint): COLOR_0 glTF, мультиплицируется в
    // альбедо/альфу; без атрибута в файле — белый (no-op).
    @location(6) color: vec4f,
};

// Скин-вход (этап 13c): JOINTS (loc4) + WEIGHTS (loc5) — loc3 занят
// тангентом главного буфера (SG18a).
struct VsInSkin {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) tangent: vec4f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4f,
    @location(6) color: vec4f, // П4 vertex paint
};

// Палитра скиннинга: Σ wᵢ · M[jointᵢ] (CPU нормировал веса при загрузке).
fn skin_matrix(base: u32, joints: vec4u, weights: vec4f) -> mat4x4f {
    return skin_mats[base + joints.x] * weights.x
         + skin_mats[base + joints.y] * weights.y
         + skin_mats[base + joints.z] * weights.z
         + skin_mats[base + joints.w] * weights.w;
}

fn prev_skin_matrix(base: u32, joints: vec4u, weights: vec4f) -> mat4x4f {
    return prev_skin_mats[base + joints.x] * weights.x
         + prev_skin_mats[base + joints.y] * weights.y
         + prev_skin_mats[base + joints.z] * weights.z
         + prev_skin_mats[base + joints.w] * weights.w;
}

// Кастомные интерполяторы шейдер-графа (SG27g): поля дописывает кодоген
// (location'ы с 8, до 8 слотов), записи — в обе vs-функции.
struct VsOutGBuffer {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) clip_now: vec4f,
    @location(3) clip_prev: vec4f,
    @location(4) @interpolate(flat) obj: u32, // индекс инстанса (материал в FS)
    @location(5) uv: vec2f,
    @location(6) tangent: vec4f, // мир (SG18a), w — знак битангента
    @location(7) color: vec4f,   // vertex paint (П4)
    @location(8) local: vec3f,   // объектная позиция (SG46): vs_pos до model-трансформа
    //%SG_VSOUT_EXTRA%
};

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> VsOutGBuffer {
    let oi = cull[ii];
    let object = instances[oi];
    // Vertex-стадия шейдер-графа (SG18b): кодоген вставляет между
    // маркерами %SG_VS_BEGIN%/%SG_VS_END% смещения позиции/нормали/тангента
    // (объектное пространство, после скина, до model-трансформа). Пустые
    // маркеры = бит-в-бит прежняя геометрия.
    var vs_pos = morph_position(object,vi,in.pos,false);
    let morph_motion = morph_position(object,vi,in.pos,true)-vs_pos;
    var vs_nrm = morph_normal(object,vi,in.normal);
    var vs_tan = morph_tangent(object,vi,in.tangent.xyz);
    var vs_prev_pos = vs_pos + morph_motion;
    var vs_prev_nrm = vs_nrm;
    var vs_prev_tan = vs_tan;
    let graphon_tangent_sign = in.tangent.w;
    let graphon_composition_word = bitcast<u32>(object.params5.y);
    let graphon_is_deformable = object.params5.z < -1.5;
    var graphon_history_valid = select(
        1u,
        0u,
        graphon_is_deformable && (graphon_composition_word & 0x80000000u) != 0u,
    );
    let graphon_topology_generation =
        select(0u, graphon_composition_word & 0x7fffffffu, graphon_is_deformable);
    let graphon_previous_topology_generation = graphon_topology_generation;
    let graphon_tear_side = select(0u, vi, graphon_is_deformable);
    let graphon_previous_tear_side = graphon_tear_side;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutGBuffer;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    // w знака сквозь скин/деформацию не проходит — скин жёсткий, деформация
    // тангент-плоскость не разворачивает.
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(vs_tan, 0.0)).xyz),
        in.tangent.w,
    );
    out.clip_now = out.pos;
    out.clip_prev = select(out.clip_now, frame.prev_view_proj * object.prev_model * vec4f(vs_prev_pos, 1.0), graphon_history_valid != 0u);
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = vs_pos;
    //%SG_VSOUT_INIT%
    return out;
}

// Скин-вариант (этап 13c): позиция/нормаль/тангент сначала прогоняются
// через палитру джойнтов, затем — vertex-стадия графа (SG18b); velocity
// учитывает prev_model и палитру прошлого кадра. Деформация графа в
// предыдущую позицию по-прежнему не входит (её временные входы не хранятся).
@vertex
fn vs_mesh_skinned(in: VsInSkin, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> VsOutGBuffer {
    let oi = cull[ii];
    let object = instances[oi];
    // Палитра кадра: база инстанса в info.y (этап 13c).
    let base = u32(object.info.y);
    let skin = skin_matrix(base, in.joints, in.weights);
    var vs_pos = (skin * vec4f(morph_position(object,vi,in.pos,false), 1.0)).xyz;
    var vs_nrm = (skin * vec4f(morph_normal(object,vi,in.normal), 0.0)).xyz;
    var vs_tan = (skin * vec4f(morph_tangent(object,vi,in.tangent.xyz), 0.0)).xyz;
    let prev_pos = (prev_skin_matrix(base, in.joints, in.weights) * vec4f(morph_position(object,vi,in.pos,true), 1.0)).xyz;
    let undeformed_pos = vs_pos;
    var vs_prev_pos = prev_pos;
    var vs_prev_nrm = vs_nrm;
    var vs_prev_tan = vs_tan;
    let graphon_tangent_sign = in.tangent.w;
    let graphon_composition_word = bitcast<u32>(object.params5.y);
    let graphon_is_deformable = object.params5.z < -1.5;
    var graphon_history_valid = select(
        1u,
        0u,
        graphon_is_deformable && (graphon_composition_word & 0x80000000u) != 0u,
    );
    let graphon_topology_generation =
        select(0u, graphon_composition_word & 0x7fffffffu, graphon_is_deformable);
    let graphon_previous_topology_generation = graphon_topology_generation;
    let graphon_tear_side = select(0u, vi, graphon_is_deformable);
    let graphon_previous_tear_side = graphon_tear_side;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutGBuffer;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(vs_tan, 0.0)).xyz),
        in.tangent.w,
    );
    out.clip_now = out.pos;
    // Match the static-mesh approximation: carry the current graph offset
    // into the previous pose. Exact animated graph history is separate.
    out.clip_prev = select(out.clip_now, frame.prev_view_proj * object.prev_model * vec4f(vs_prev_pos, 1.0), graphon_history_valid != 0u);
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = vs_pos;
    //%SG_VSOUT_INIT%
    return out;
}

struct GBufferOut {
    @location(0) light: vec4f,      // HDR: emissive (Flax LightBuffer)
    @location(1) gbuffer0: vec4f,   // albedo + AO
    @location(2) gbuffer1: vec4f,   // octa-нормаль(view) + roughness
    @location(3) gbuffer2: vec4f,   // metalness, f0, shading model
    @location(4) velocity: vec4f,   // NDC-дельта для TAA (RG16F)
    @location(6) sss_profile: vec4u,
    @location(5) mask: vec4u,       // Material Mask R32U: биты пост-эффектов
};

// LOD floor выборки альфы среза (hashed alpha test): при магнификации
// альфа пересэмплируется с полом LOD — мип 0..1 усреднён, зерно
// микродетали альфы-маски вблизи гасится. Общий код fs_gbuffer и
// fs_prepass — силуэты gbuffer и Z-prepass обязаны совпадать бит-в-бит
// (паритет теней: shadow.wgsl/sg_shadow.wgsl берут ту же alpha_cut_lod).
fn alpha_lod_floor(object: Object, uv: vec2f, tex_alpha: f32) -> f32 {
    let layer = i32(object.info.w + 0.5);
    if (object.params3.w > 0.0 && object.params6.y > 0.5 && layer > 0) {
        let texel = vec2f(textureDimensions(material_tex, 0));
        return textureSampleLevel(
            material_tex, material_sampler, uv, layer, alpha_cut_lod(uv, texel),
        ).a;
    }
    return tex_alpha;
}

// Mesh blend (depth fade): затухание покрытия у пересечения с чужой
// геометрией — линейная рампа по разнице view-глубин (как мягкие частицы,
// particles.wgsl), домножается на альфу ДО хэш-отсечения: hashed-режим
// даёт растворение, добираемое TAA; cutoff-режим — ползущую жёсткую
// кромку (задокументировано). Ранний выход по params6.z — uniform-ветка,
// textureLoad производных не имеет (правило divergent flow не нарушено).
// Небо под пикселем (d >= 1) — не фейдим. При fd = 0 возврат ровно 1.0 —
// умножение бит-точно, сцены без fade-материалов не меняются.
fn mesh_blend_fade(object: Object, frag_pos: vec4f) -> f32 {
    let fd = object.params6.z;
    if (fd <= 0.0) {
        return 1.0;
    }
    let d = textureLoad(fade_depth, vec2i(frag_pos.xy), 0);
    if (d >= 1.0) {
        return 1.0;
    }
    return clamp((linear_depth(d) - linear_depth(frag_pos.z)) / fd, 0.0, 1.0);
}

// Срез альфы (листва): фрагмент выбрасывается ДО записи GBuffer/глубины —
// потребители наследуют контур автоматически. Режимы (params6.y):
// 0 — жёсткий порог params3.w; 1 — hashed alpha test (Wyman'17 scaled:
// хэш-порог на мировой сетке, покрытие сохраняется на дистанции; шум
// добирает TAA). Общий код fs_gbuffer и fs_prepass; вызывать после
// эпилога: dpdx обязаны быть в uniform control flow (до discard).
// Mesh blend: гейт взводится и по params6.z — fade-only материал
// (cutoff = 0, hashed) тоже срезается.
fn alpha_cut(object: Object, sg_alpha: f32, world: vec3f) {
    if (object.params3.w > 0.0 || object.params6.z > 0.0) {
        if (object.params6.y > 0.5) {
            if (!guide_alpha_keep(sg_alpha, world)) {
                discard;
            }
        } else if (sg_alpha < object.params3.w) {
            discard;
        }
    }
}

// Stable conservative coverage for the occlusion MAX hierarchy. Hashed alpha
// is stochastic in the color pass, so only texels that are fully opaque for
// every hash phase may become occluders. Cutout keeps its exact threshold.
// Mesh-blend/fade is excluded by the caller because it depends on scene depth.
fn occlusion_alpha_cut(object: Object, coverage: f32) {
    if (object.params3.w <= 0.0) {
        return;
    }
    if (object.params6.y > 0.5) {
        if (coverage < 1.0) {
            discard;
        }
    } else if (coverage < object.params3.w) {
        discard;
    }
}

struct SgSurfaceVals {
    coverage: f32,
    albedo: vec3f,
    rough: f32,
    metal: f32,
    emissive: vec3f,
    n_view: vec3f,
    shading_model: f32,
    translucency: f32,
    subsurface_weight: f32,
    subsurface_color: vec3f,
    subsurface_radius: f32,
    thickness: f32,
    custom_diffuse: vec3f,
};

fn sg_surface(in: VsOutGBuffer, ff: bool) -> SgSurfaceVals {
    let object = instances[in.obj];
    // Двусторонние поверхности (ткань, листва): куллинга в пайплайнах нет,
    // бэкфейс разворачивает нормаль к зрителю и шейдится как лицевая
    // (UE Two Sided Foliage). Тангент не флипается — базис остаётся
    // ортогональным, битангент пересчитывается через cross.
    let geom_n = select(-in.normal, in.normal, ff);
    // Шейдер-граф (этап SG1): кодогенератор shader_graph.rs заменяет блок
    // между маркерами %SG_BEGIN%/%SG_END% сгенерированным телом графа,
    // обязанным определить sg_albedo/sg_rough/sg_metal/sg_emissive/sg_normal
    // и n_view (эпилог TBN, SG7b — shader_graph::SURFACE_EPILOGUE), с SG12
    // ещё sg_shading_model (0/1/2 — канал кастомного освещения gbuffer2.b),
    // с SG-T1/T2 — sg_alpha (срез по params3.w) и sg_translucency
    // (gbuffer2.a). Дефолтное тело ниже определяет всё то же самое.
    //%SG_BEGIN%
    var albedo = object.albedo.rgb;
    // Альфа среза (листва): из альфа-канала альбедо-текстуры; без текстуры
    // и в шахматке — 1. Порог живёт в params3.w (0 = выключен).
    var alpha = 1.0;
    var sg_rough = object.params.x;
    var sg_metal = object.params.y;
    let layer = i32(object.info.w + 0.5);
    if (object.params.w > 0.5 && layer == 0) {
        // Процедурная шахматка (метка «без текстуры», дефолтный материал):
        // world-позиция проецируется на плоскость по доминантной оси
        // нормали — кубы/сферы читаются решёткой на всех гранях (UE
        // WorldGridMaterial), а не полосами, как при плоской проекции XZ.
        // Назначенная текстура сильнее шахматки.
        let n = abs(normalize(in.normal));
        let uv_xy = select(
            vec2f(in.world.x, in.world.z),
            vec2f(in.world.y, in.world.z),
            n.x > n.y,
        );
        let uv = select(uv_xy, vec2f(in.world.x, in.world.y), n.z > max(n.x, n.y));
        let c = floor(uv.x * 1.5) + floor(uv.y * 1.5);
        let k = select(0.32, 0.85, fract(c * 0.5) < 0.5);
        albedo = vec3f(k);
    } else {
        // Альбедо-текстура (этап 7b): слой в info.w, 0 = белый (нет текстуры).
        // Формат слоя sRGB — сэмпл уже линейный; альбедо материала — тонировка.
        // sRGB-декод альфу не трогает — она уже линейная маска среза.
        let tex = textureSample(material_tex, material_sampler, in.uv, layer);
        albedo = albedo * tex.rgb;
        alpha = tex.a;
        // Alpha LOD floor (hashed) — общий хелпер alpha_lod_floor.
        alpha = alpha_lod_floor(object, in.uv, alpha);
    }
    // Vertex paint (П4): цвет вершины мультиплицирует альбедо и альфу
    // (срез листвы красится маской); белый — бит-в-бит прежнее.
    albedo = albedo * in.color.rgb;
    alpha = alpha * in.color.a;
    let sg_albedo = albedo;
    let sg_alpha = alpha;
    // Emissive-карта (44b): RGB свечения × интенсивность; без карты —
    // albedo × интенсивность (слой 0 — белый, гасится селектом).
    let e_layer = i32(object.params3.z + 0.5);
    let e_tex = textureSample(material_tex, material_sampler, in.uv, e_layer);
    let sg_emissive = select(albedo, e_tex.rgb, e_layer > 0) * object.params.z;
    // MR-карта (44b): G = шероховатость, B = металличность (glTF) —
    // множители поверх скаляров; data-массив линейный, декод не нужен.
    let mr_layer = i32(object.params3.y + 0.5);
    let mr_tex = textureSample(material_data_tex, material_sampler, in.uv, mr_layer);
    sg_rough = sg_rough * select(1.0, mr_tex.g, mr_layer > 0);
    sg_metal = sg_metal * select(1.0, mr_tex.b, mr_layer > 0);
    // Нормаль-карта (44b): тангент-пространство, битангент = w·cross(N, T)
    // (w — знак MikkTSpace из атрибута тангент, зеркальные UV-острова
    // разворачиваются). Мир → проекция на
    // эпиложный базис (sg_tan, sg_bit, N): нейтральная карта даёт (0,0,1) —
    // бит-в-бит прежняя геометрия. Базис ортонормирован вокруг N (Грам–Шмидт
    // с сохранением направлений UV-осей): сырой dpdx-фрейм лежит в плоскости
    // ТРЕУГОЛЬНИКА и не ортогонален гладкой нормали — кодирование/декодирование
    // через незамкнутый фрейм скашивало нормаль к плоскости грани (фасеты на
    // гладкой ткани с нормал-картой, 48).
    let sg_t1 = dpdx(in.world);
    let sg_t2 = dpdy(in.world);
    let sg_u1 = dpdx(in.uv);
    let sg_u2 = dpdy(in.uv);
    let sg_tan_raw = sg_t1 * sg_u2.y - sg_t2 * sg_u1.y;
    let sg_bit_raw = sg_t2 * sg_u1.x - sg_t1 * sg_u2.x;
    let t0 = sg_tan_raw - geom_n * dot(sg_tan_raw, geom_n);
    let sg_tan = select(normalize(cross(geom_n, normalize(sg_bit_raw))), normalize(t0), length(t0) > 1e-9);
    let b0 = sg_bit_raw - geom_n * dot(sg_bit_raw, geom_n) - sg_tan * dot(sg_bit_raw, sg_tan);
    let sg_bit = select(normalize(cross(geom_n, sg_tan)), normalize(b0), length(b0) > 1e-9);
    let n_layer = i32(object.params3.x + 0.5);
    let map_n = textureSample(material_data_tex, material_sampler, in.uv, n_layer).rgb * 2.0 - 1.0;
    let tan_w = normalize(in.tangent.xyz);
    let map_tbn = mat3x3f(tan_w, in.tangent.w * normalize(cross(geom_n, tan_w)), geom_n);
    let map_n_world = normalize(map_tbn * map_n);
    let sg_normal = select(
        vec3f(0.0, 0.0, 1.0),
        vec3f(dot(map_n_world, sg_tan), dot(map_n_world, sg_bit), dot(map_n_world, geom_n)),
        n_layer > 0,
    );
    // Нормаль графа (SG7b): screen-space TBN; (0,0,1) — бит-в-бит геометрия.
    let sg_n_world = normalize(sg_tan * sg_normal.x + sg_bit * sg_normal.y + geom_n * sg_normal.z);
    let sg_n = select(geom_n, sg_n_world, any(sg_normal != vec3f(0.0, 0.0, 1.0)));
    let n_view = (frame.view * vec4f(sg_n, 0.0)).xyz;
    // Кастомное освещение (SG12): 0 — стандартный deferred-свет.
    let sg_shading_model = 0.0;
    // Просвечивание: маска подповерхностного рассеивания — термин
    // backlight в light.wgsl. У обычного материала — «Пропускание» ×
    // «Сила просвета» (свёрнуто на CPU, stage.rs; params2.x там же живёт
    // webray-стекло — в deferred это даёт стеклу лёгкий просвет); граф
    // задаёт маску портом translucency сам.
    let sg_translucency = object.params2.x;
    let sg_subsurface_weight = sg_translucency;
    let sg_subsurface_color = vec3f(1.0);
    let sg_subsurface_radius = 0.035;
    let sg_thickness = 0.0;
    let sg_custom_diffuse = vec3f(0.0);
    //%SG_END%

    // Срез альфы (листва) — общий хелпер alpha_cut. Паритет с forward
    // (mesh_forward.wgsl) и тенями (shadow.wgsl/sg_shadow.wgsl) — общий
    // alpha_hash.wgsl. Mesh blend: покрытие домножается на depth-fade
    // (при fade_distance = 0 множитель ровно 1.0 — бит-паритет).
    let coverage = sg_alpha * mesh_blend_fade(object, in.pos);
    alpha_cut(object, coverage, in.world);

    var surface: SgSurfaceVals;
    surface.coverage = coverage;
    surface.albedo = sg_albedo;
    surface.rough = sg_rough;
    surface.metal = sg_metal;
    surface.emissive = sg_emissive;
    surface.n_view = n_view;
    surface.shading_model = sg_shading_model;
    surface.translucency = sg_translucency;
    surface.subsurface_weight = sg_subsurface_weight;
    surface.subsurface_color = sg_subsurface_color;
    surface.subsurface_radius = sg_subsurface_radius;
    surface.thickness = sg_thickness;
    surface.custom_diffuse = sg_custom_diffuse;
    return surface;
}

// Поздний custom-indirect: тот же граф и alpha-cut, но единственная цель —
// gi_applied. Не собираем неиспользуемые GBuffer/velocity/mask.
@fragment
fn fs_gbuffer_late(in: VsOutGBuffer, @builtin(front_facing) ff: bool) -> @location(0) vec4f {
    let surface = sg_surface(in, ff);
    return vec4f(surface.emissive, 1.0);
}

fn fs_gbuffer_impl(in: VsOutGBuffer, ff: bool, forward_fill: bool) -> GBufferOut {
    let surface = sg_surface(in, ff);
    let object = instances[in.obj];

    // Velocity: NDC-дельта текущего и прошлого клипа (включая джиттер TAA).
    let ndc_now = in.clip_now.xy / in.clip_now.w;
    let ndc_prev = in.clip_prev.xy / in.clip_prev.w;

    var out: GBufferOut;
    out.light = vec4f(surface.emissive, 1.0);
    let rough = clamp(surface.rough, 0.045, 1.0);
    // g0.a: в режиме 0 зарезервирован под запечённый AO (1.0); в режимах
    // RG16/RGB10A2 у GBuffer1 нет канала под шероховатость — она здесь.
    out.gbuffer0 = vec4f(surface.albedo, select(1.0, rough, frame.normals.x > 0.5));
    // Нормаль: oct квантуется в RGBA8 (~0.9° у полюса) — на гладких
    // поверхностях с медленным полем нормалей узкий лоб GGX (rough ≤ 0.5)
    // прорисовывает ячейки квантования полигональными ступенями. Дизер
    // ±½LSB формата (хэш по фрагменту, common.wgsl pack_gbuffer1) до
    // квантования превращает ступени в мелкий шум — тот же приём, что у
    // HDRP/Decima для 8-битных нормалей. Режимы 16/10-бит (настройки
    // редактора): запас, при котором бэндинг перестаёт быть предметом.
    out.gbuffer1 = pack_gbuffer1(dither_guide_normal(surface.n_view), rough, in.pos.xy);
    // Канал b — shading model (SG12): 0 стандарт / 1 кастомный прямой /
    // 2 кастомный без GI. RGBA8 unorm хранит [0,1] — код ×0.5 (0/0.5/1.0).
    // Канал a — просвечивание (листва): маска SSS для backlight-термина
    // light.wgsl.
    out.gbuffer2 = vec4f(
        clamp(surface.metal, 0.0, 1.0),
        0.04,
        clamp(surface.shading_model * 0.5, 0.0, 1.0),
        clamp(surface.translucency, 0.0, 1.0),
    );
    out.velocity = vec4f(ndc_now - ndc_prev, 0.0, 1.0);
    // Material Mask (R32U): бит 0 — пост-эффекты (декали), бит 30 — hashed
    // alpha (taa.wgsl релаксит по нему валидацию истории), бит 31 — forward-
    // проход (common.wgsl), биты 1..29 — хэш стабильного id объекта
    // (stage.rs params4.w). Потребители: composite/ssr_fallback (бит 0),
    // composite (бит 31), TAA (биты 30/31, id через >> 1u), pathtracer —
    // валидация истории и edge-stop денойза по id (чужая поверхность =
    // разрыв, silhouette-ghost).
    var mask_val = (bitcast<u32>(object.params4.w) << 1u) |
        select(0u, MASK_BIT_FORWARD, forward_fill);
    // Биты 25..29 — код reflection-пробы объекта (common.wgsl, этап Г).
    mask_val |= (bitcast<u32>(object.params6.w) & MASK_PROBE_MASK) << MASK_PROBE_SHIFT;
    // Бит 30 — hashed-срез (включая mesh blend: та же стохастика покрытия,
    // TAA обязан релаксить валидацию истории и на fade-зоне).
    if ((object.params3.w > 0.0 || object.params6.z > 0.0) && object.params6.y > 0.5) {
        mask_val |= MASK_BIT_ALPHA_HASH;
    }
    out.mask = vec4u(dither_guide_mask(mask_val, surface.coverage, in.world));
    out.sss_profile = pack_sss_profile(
        surface.subsurface_weight, surface.subsurface_color,
        surface.subsurface_radius, surface.thickness,
        select(vec3f(0.0), surface.custom_diffuse, surface.shading_model >= 0.25),
    );
    return out;
}

// The same material surface contract is used in the deferred path and in
// the Forward opaque geometry fill. The latter must mark its pixels so
// SSR, GI, temporal history and the editor never see background metadata.
@fragment
fn fs_gbuffer(in: VsOutGBuffer, @builtin(front_facing) ff: bool) -> GBufferOut {
    return fs_gbuffer_impl(in, ff, false);
}

@fragment
fn fs_forward_fill_default(in: VsOutGBuffer, @builtin(front_facing) ff: bool) -> GBufferOut {
    return fs_gbuffer_impl(in, ff, true);
}

// Depth-prepass (Z-prepass): силуэт gbuffer без записи в MRT — только
// глубина. Путь альфы бит-в-бит совпадает с fs_gbuffer (общие хелперы
// alpha_lod_floor/alpha_cut): шахматка и слой 0 — альфа 1 (сэмпл белого
// слоя не нужен), иначе альфа-канал альбедо-текстуры; vertex paint
// применяется. Глубина пишется fixed-function — выходы не нужны.
// Ограничение: SG surface-граф с нестандартной sg_alpha (тело графа)
// имеет силуэт gbuffer от графа — prepass такой инстанс не рисует
// (гейт этапа 2, хвост — графовый вариант fs_prepass).
@fragment
fn fs_prepass(in: VsOutGBuffer) {
    let object = instances[in.obj];
    var alpha = 1.0;
    let layer = i32(object.info.w + 0.5);
    if (!(object.params.w > 0.5 && layer == 0)) {
        let tex = textureSample(material_tex, material_sampler, in.uv, layer);
        alpha = alpha_lod_floor(object, in.uv, tex.a);
    }
    alpha = alpha * in.color.a;
    // Mesh blend: fade-инстансы в prepass-глубину НЕ пишут — копия этой
    // глубины (стадия fade_depth_copy) есть scene-z для их собственного
    // фейда в gbuffer; self-hit дал бы fade = 0 на всём меше. Осознанное
    // расхождение силуэта prepass↔gbuffer: паритет не требуется, gbuffer
    // рисует их по чужой глубине (LessEqual). Discard — после сэмплов
    // (uniform control flow для производных, как у alpha_cut).
    if (object.params6.z > 0.0) {
        discard;
    }
    alpha_cut(object, alpha, in.world);
}
