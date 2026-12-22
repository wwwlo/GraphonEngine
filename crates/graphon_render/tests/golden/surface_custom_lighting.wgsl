// Параметры и константы шейдер-графа (SG8/SG17a): страница uniform кадра; строки 0..16 — параметры (позиция в таблице params), 16..32 — трансформы UV текстурных параметров (по слоту параметра: tiling .xy, offset .zw), 32..48 — константы (позиция по возрастанию id ноды).
struct SgParams {
    data: array<vec4f, 48>,
}
@group(1) @binding(3) var<uniform> sg_params: SgParams;

// GBuffer-пасс: геометрия → MRT { LightBuffer(emissive), GBuffer0..2 }.
// Раскладка — docs/RENDER_PIPELINE.md §5.

#import "common.wgsl"
#import "objects.wgsl"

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


// Атлас теней точечных (38d): только для графов с point-shadow-atten.
@group(1) @binding(24) var sg_point_atlas: texture_depth_2d;

fn sg_point_shadow(world: vec3f, n: vec3f, pl: PointLight, smp: sampler) -> f32 {
    let tile1 = pl.cone.z;
    if (tile1 < 0.5 || frame.shadows.x < 0.5) {
        return 1.0;
    }
    let base = u32(tile1) - 1u;
    let to_light = pl.pos_radius.xyz;
    let texel_world = pl.pos_radius.w / 512.0;
    let p = world + n * texel_world * 1.5;
    let dp = p - to_light;
    let dist_p = length(dp);
    let dir_p = dp / max(dist_p, 1e-4);
    let a = abs(dir_p);
    var face = 0u;
    if (a.x >= a.y && a.x >= a.z) {
        face = select(1u, 0u, dir_p.x > 0.0);
    } else if (a.y >= a.z) {
        face = select(3u, 2u, dir_p.y > 0.0);
    } else {
        face = select(5u, 4u, dir_p.z > 0.0);
    }
    var s = vec3f(0.0, 0.0, 1.0);
    var u = vec3f(0.0, 1.0, 0.0);
    var fwd = vec3f(1.0, 0.0, 0.0);
    if (face == 1u) {
        s = vec3f(0.0, 0.0, -1.0); fwd = vec3f(-1.0, 0.0, 0.0);
    } else if (face == 2u) {
        s = vec3f(1.0, 0.0, 0.0); u = vec3f(0.0, 0.0, 1.0); fwd = vec3f(0.0, 1.0, 0.0);
    } else if (face == 3u) {
        s = vec3f(-1.0, 0.0, 0.0); u = vec3f(0.0, 0.0, 1.0); fwd = vec3f(0.0, -1.0, 0.0);
    } else if (face == 4u) {
        s = vec3f(-1.0, 0.0, 0.0); fwd = vec3f(0.0, 0.0, 1.0);
    } else if (face == 5u) {
        s = vec3f(1.0, 0.0, 0.0); fwd = vec3f(0.0, 0.0, -1.0);
    }
    let df = max(dot(dir_p, fwd), 1e-4);
    let ndc = vec2f(dot(dir_p, s), dot(dir_p, u)) / df;
    let local = vec2f(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);
    let tile = base + face;
    let origin = vec2f(f32(tile % POINT_ATLAS_TILES), f32(tile / POINT_ATLAS_TILES));
    let atlas_uv = (origin + local) * POINT_ATLAS_STEP;
    let z_ref = dist_p / pl.pos_radius.w - 0.004;
    let t = POINT_ATLAS_STEP / 512.0;
    let uv_origin = vec2f(f32(tile % POINT_ATLAS_TILES), f32(tile / POINT_ATLAS_TILES))
        * POINT_ATLAS_STEP;
    let uv_lo = uv_origin + vec2f(0.5) * t;
    let uv_hi = uv_origin + POINT_ATLAS_STEP - vec2f(0.5) * t;
    var sum = 0.0;
    sum += select(0.0, 1.0, textureSampleLevel(sg_point_atlas, smp, clamp(atlas_uv + vec2f(-0.75, 0.0) * t, uv_lo, uv_hi), 0) >= z_ref);
    sum += select(0.0, 1.0, textureSampleLevel(sg_point_atlas, smp, clamp(atlas_uv + vec2f(0.75, 0.0) * t, uv_lo, uv_hi), 0) >= z_ref);
    sum += select(0.0, 1.0, textureSampleLevel(sg_point_atlas, smp, clamp(atlas_uv + vec2f(0.0, -0.75) * t, uv_lo, uv_hi), 0) >= z_ref);
    sum += select(0.0, 1.0, textureSampleLevel(sg_point_atlas, smp, clamp(atlas_uv + vec2f(0.0, 0.75) * t, uv_lo, uv_hi), 0) >= z_ref);
    return clamp(sum * 0.25, 0.0, 1.0);
}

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
    @invariant @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) clip_now: vec4f,
    @location(3) clip_prev: vec4f,
    @location(4) @interpolate(flat) obj: u32, // индекс инстанса (материал в FS)
    @location(5) uv: vec2f,
    @location(6) tangent: vec4f, // мир (SG18a), w — знак битангента
    @location(7) color: vec4f,   // vertex paint (П4)
    @location(8) local: vec3f,   // объектная позиция (SG46): vs_pos до model-трансформа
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
        let texel = vec2f(sg_material_dimensions(material_tex, layer, 0u));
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
    sg_csm_surface_world = in.world;
    sg_csm_input_normal = geom_n;
    sg_csm_surface_plane = csm_unit_plane(dpdx(in.world), dpdy(in.world), geom_n);
        // Шейдер-граф «custom lighting»: 42 нод, 53 связей (сгенерировано, не правится руками).
    // graphon-default: 1 custom_lighting = 2.0
    // graphon-default: 1 emissive = vec3f(0.0)
    let sg2_0 = textureSample(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5)).rgb;
    let sg2_1 = textureSample(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5)).a;
    let sg2_2 = textureSample(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5));
    let sg2_3 = textureSample(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5)).r;
    let sg2_4 = textureSample(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5)).g;
    let sg2_5 = textureSample(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5)).b;
    let sg3_0 = sg_params.data[0].rgb;
    let sg4_0 = (sg2_0 * sg3_0);
    let sg5_0 = in.normal;
    let sg6_0 = frame.sun_dir.xyz;
    let sg7_0 = dot(sg5_0, sg6_0);
    let sg8_0 = saturate(sg7_0);
    let sg9_0 = sg_custom_shadow(in.world, geom_n);
    let sg10_0 = (sg8_0 * sg9_0);
    let sg11_0 = (frame.sun_color.rgb * frame.sun_dir.w);
    let sg12_0 = (vec3f(sg10_0) * sg11_0);
    let sg13_0 = frame.ambient_sky.rgb;
    let sg15_0 = (sg13_0 * vec3f(sg_params.data[32].x));
    let sg16_0 = (sg12_0 + sg15_0);
    let sg17_0 = frame.params.w;
    var sg18_acc = sg_params.data[33].rgb;
    for (var sg18_i = 0u; sg18_i < u32(max(sg17_0, 0.0)); sg18_i++) {
        let sg20_0 = point_lights[u32(max(f32(sg18_i), 0.0))].pos_radius.xyz;
        let sg20_1 = point_lights[u32(max(f32(sg18_i), 0.0))].pos_radius.w;
        let sg20_2 = point_lights[u32(max(f32(sg18_i), 0.0))].color.rgb;
        let sg20_3 = point_lights[u32(max(f32(sg18_i), 0.0))].dir_kind.xyz;
        let sg20_4 = point_lights[u32(max(f32(sg18_i), 0.0))].dir_kind.w;
        let sg20_5 = point_lights[u32(max(f32(sg18_i), 0.0))].cone.xy;
        let sg21_0 = in.world;
        let sg22_0 = (sg20_0 - sg21_0);
        let sg23_0 = normalize(sg22_0);
        let sg26_0 = dot(sg22_0, sg22_0);
        let sg27_0 = (sg20_1 * sg20_1);
        let sg28_0 = (sg26_0 / sg27_0);
        let sg29_0 = (1.0 - sg28_0);
        let sg30_0 = saturate(sg29_0);
        let sg37_0 = in.normal;
        let sg24_0 = dot(sg37_0, sg23_0);
        let sg25_0 = saturate(sg24_0);
        let sg31_0 = (sg25_0 * sg30_0);
        let sg38_0 = spot_factor(point_lights[u32(max(f32(sg18_i), 0.0))], sg23_0);
        let sg39_0 = sg_point_shadow(sg21_0, sg37_0, point_lights[u32(max(f32(sg18_i), 0.0))], material_sampler);
        let sg40_0 = (sg31_0 * sg38_0);
        let sg41_0 = (sg40_0 * sg39_0);
        let sg32_0 = (vec3f(sg41_0) * sg20_2);
        sg18_acc = (sg18_acc + sg32_0);
    }
    let sg18_0 = sg18_acc;
    let sg33_0 = (sg16_0 + sg18_0);
    let sg34_0 = (sg4_0 * sg33_0);
    let sg36_0 = (sg34_0 * vec3f(sg_params.data[34].x));
    let sg42_0 = sg_params.data[1].x;
    let sg_albedo = sg4_0;
    let sg_rough = sg42_0;
    let sg_metal = object.params.y;
    let sg_emissive = vec3f(0.0);
    let sg_normal = vec3f(0.0, 0.0, 1.0);
    let sg_shading_model = 2.0;
    let sg_alpha = 1.0;
    let sg_translucency = 0.0;
    let sg_subsurface_weight = 0.0;
    let sg_subsurface_color = vec3f(1.0);
    let sg_subsurface_radius = 0.035;
    let sg_thickness = 0.0;
    let sg_custom_diffuse = sg36_0;
    // Нормаль графа (SG7b): screen-space TBN; (0,0,1) — бит-в-бит геометрия.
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
    let sg_n = resolve_surface_normal(geom_n, sg_tan, sg_bit, sg_normal);
    let n_view = (frame.view * vec4f(sg_n, 0.0)).xyz;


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

@fragment
fn fs_gbuffer(in: VsOutGBuffer, @builtin(front_facing) ff: bool) -> GBufferOut {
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
    var mask_val = bitcast<u32>(object.params4.w) << 1u;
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
