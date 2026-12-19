// Depth-only теневой проход шейдер-графов: per-графный срез альфы в тенях
// (модель Unity Shader Graph — ShadowCaster-контекст из графа). Кодоген
// (shader_graph::shadow_fragment_source) заменяет блок между
// %SG_BEGIN%/%SG_END% телом графа, редуцированным обратным DFS до порта
// «Альфа» выхода; дефолтное тело ниже — бит-в-бит семантика fs_shadow
// (альфа слота текстуры), сгенерированный блок дополнительно поднимает
// sg_alpha_from_graph — эпилог тогда срезает по альфе графа и для мешей
// без текстуры. Эпилог после маркеров — жёсткий срез по params3.w +
// стохастический дизер по params2.x (усредняет теневой TAA), зеркало
// fs_shadow (shadow.wgsl). TBN-эпилог поверхности сюда не входит (нормаль
// тени не нужна), теневой атлас не инжектится: атлас — depth-таргет этого
// пасса, сэмплинг дал бы feedback-ошибку валидации (граф с ShadowAtten в
// поддереве альфы не скомпилируется — вариант падает на дефолтное тело).
// Маркеры %SG_VS_*%/​%SG_VSOUT_*% — vertex-стадия графа (SG18b) и
// кастомные интерполяторы (SG27g) действуют и в тени: смещённая графом
// геометрия иначе отбрасывала бы несмещённый силуэт.
// Инстансы — из CPU-слота cull (регион хвоста cull-буфера, как gbuffer-
// граф-дро), НЕ из shadow_list: списки кластеров (38c) SG-инстансы не
// содержат — cs_shadow_cull их отсекает (params5.w) против двойного дро.

#import "common.wgsl"
#import "objects.wgsl"
#import "morph.wgsl"

// Группа 0 — теневой VP-набор + контекст поверхности для редуцированного
// блока графа. b0 (frame) и b5 (post) объявляет common.wgsl — свой ресурс
// на эти слоты не кладём (frame биндится кадровым uniform, post — буфером
// пост-параметров для совпадения размера; читает их никто). Свои:
// cascade_vp b1, sel b2 (объём: id меша / позиция огня + 1/радиус),
// shadow_list b3, материальный массив b4 (+ общий сэмплер b6), shadow_time
// b7 (dither среза), точечные огни b8, data-массив карт b9, clamp-сэмплер
// b10. Каскадные VS sel/shadow_list не читают (CPU-дро идёт по cull-слоту
// группы 1), point-VS читают sel — объявлены для всего модуля.
@group(0) @binding(1) var<uniform> cascade_vp: mat4x4f;
@group(0) @binding(2) var<uniform> sel: array<vec4<u32>, 2u>;
@group(0) @binding(3) var<storage, read> shadow_list: array<u32>;
@group(0) @binding(4) var material_tex: texture_2d_array<f32>;
@group(0) @binding(6) var material_sampler: sampler;
@group(0) @binding(7) var<uniform> shadow_time: vec4<f32>;
@group(0) @binding(8) var<uniform> point_lights: array<PointLight, 32>;
@group(0) @binding(9) var material_data_tex: texture_2d_array<f32>;
// ClampToEdge-вариант (SG26e): текстурные ноды графа с флагом clamp.
@group(0) @binding(10) var material_sampler_clamp: sampler;
// Blue-noise тайл 64×64 дизера среза альфы (Э2, Wolfe 2021): пространство —
// синий шум, время — золотое сечение по кадрам (shadow_time.y). Сэмплер —
// material_sampler (Repeat, тайл бесшовен).
@group(0) @binding(11) var blue_noise: texture_2d<f32>;

// Screen Position в ShadowCaster обязан смотреть в основную камеру, а не
// в shadow-atlas. camera_pos приходит отдельным varying из теневого VS.
fn shadow_camera_uv(camera_pos: vec4f) -> vec2f {
    return camera_pos.xy / camera_pos.w * vec2f(0.5, -0.5) + vec2f(0.5);
}

// Группа 1 — geometry_sg БЕЗ теневого атласа (b6/b7 лейаута свободны:
// таргет пасса бинд-группой не сэмплится). Нумерация совпадает с
// bgl_geometry_sg — кодогенные шапки (sg_params g1b3, кастомные параметры
// g1b9/b10, env g1b8, пресеты сэмплеров g1b11+) общие с surface-вариантом.
@group(1) @binding(0) var<storage, read> instances: array<Object>;
// CPU-слот списка инстансов бакета (динамический offset — регион хвоста
// cull-буфера, тот же буфер, что биндит gbuffer-граф-дро).
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(1) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;

// Входы вершинного буфера: тот же лейаут, что у mesh.wgsl (16×f32,
// MikkTSpace), скин — вторая запись (JOINTS/WEIGHTS).
struct VsInSgShadow {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) tangent: vec4f,
    @location(6) color: vec4f,
};

struct VsInSgShadowSkin {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) tangent: vec4f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4f,
    @location(6) color: vec4f,
};

// Варьинги теневого VS: позиция + контекст фрагмента графа. Локации 0..6,
// camera_pos — clip-позиция основной камеры; кастомные интерполяторы
// (SG27g) — с 8 (каноничная раскладка кодогена).
struct VsOutSgShadow {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) tangent: vec4f,
    @location(4) color: vec4f,
    @location(5) @interpolate(flat) obj: u32,
    @location(6) camera_pos: vec4f,
    //%SG_VSOUT_EXTRA%
};

// Палитра скиннинга: Σ wᵢ · M[jointᵢ] (как в mesh.wgsl).
fn sg_skin_matrix(base: u32, joints: vec4u, weights: vec4f) -> mat4x4f {
    return skin_mats[base + joints.x] * weights.x
         + skin_mats[base + joints.y] * weights.y
         + skin_mats[base + joints.z] * weights.z
         + skin_mats[base + joints.w] * weights.w;
}

fn shadow_hashed_alpha_keep(alpha: f32, world: vec3f) -> bool {
    if shadow_time.w > 0.5 {
        let cell = dither_position_cell(world, DITHER_ALPHA_CELLS_PER_METRE, 0u);
        let phase = select(0u, u32(shadow_time.y), shadow_time.w > 1.5);
        return alpha >= dither_texture_threshold(blue_noise, cell, phase);
    }
    return hashed_alpha_keep(alpha, world);
}

fn sg_shadow_cutout(in: VsOutSgShadow, ff: bool) {
    let object = instances[in.obj];
    // Двусторонняя геометрия (ткань/листва): бэкфейс разворачивает нормаль
    // к источнику — как geom_n в mesh.wgsl (ноды Normal/нормали графа).
    let geom_n = select(-in.normal, in.normal, ff);
    // Шейдер-граф: кодоген заменяет блок между маркерами телом графа,
    // редуцированным до порта «Альфа» (обязан определить sg_alpha и
    // sg_alpha_from_graph); дефолтное тело — альфа материала, бит-в-бит
    // семантика fs_shadow (срез только при слое текстуры > 0).
    //%SG_BEGIN%
    // Дефолтное тело: альфа материала (слот текстуры), бит-в-бит
    // семантика fs_shadow — включая мип-сэмпл альфы (Э3): неявный LOD из
    // производных UV, дальняя листва усредняется мипом вместо пиксельной
    // пыли. Сэмпл безусловен (uniform control flow у textureSample), слой
    // клампится к числу слоёв, значение — через select.
    let layer = i32(object.info.w + 0.5);
    let layer_c = max(min(layer, i32(textureNumLayers(material_tex)) - 1), 0);
    // Alpha LOD floor (hashed, паритет main-view): см. shadow.wgsl — тот же
    // max(естественный, пол) у альфы среза, иначе тень разойдётся с видом.
    var lod_f = 0.0;
    if (object.params6.y > 0.5) {
        lod_f = alpha_cut_lod(in.uv, vec2f(sg_material_dimensions(material_tex, layer_c, 0u)));
    }
    let tex_a = textureSampleLevel(material_tex, material_sampler, in.uv, layer_c, lod_f).a;
    // Vertex paint (П4): цвет вершины мультиплицирует альфу (как mesh.wgsl).
    let alpha = select(1.0, tex_a, layer > 0) * in.color.a;
    let sg_alpha = alpha;
    let sg_alpha_from_graph = false;
    //%SG_END%

    // Срез альфы (листва), режимы материала (params6.y, паритет
    // mesh.wgsl/mesh_forward.wgsl): 1 — hashed alpha test (Wyman'17 scaled):
    // тот же мировой хэш, что в main-view, — силуэт тени совпадает с
    // силуэтом вида (масштаб сетки выводится из footprint внутри
    // alpha_hash.wgsl). 0 — жёсткий контур params3.w
    // + стохастический дизер по params2.x («Пропускание»), паттерн от кадра
    // к кадру усредняет теневой TAA. Гейт «слой > 0 | альфа графа» —
    // дефолтная альфа бит-в-бит fs_shadow (текстурный срез), граф срезает
    // всегда (он замещает текстуру слота).
    let cutoff = object.params3.w;
    let gated = sg_alpha_from_graph || i32(object.info.w + 0.5) > 0;
    if (cutoff > 0.0 && (gated || (shadow_time.w > 0.5 && object.params6.y > 0.5))) {
        if (object.params6.y > 0.5) {
            if (!shadow_hashed_alpha_keep(sg_alpha, in.world)) {
                discard;
            }
        } else {
            if (sg_alpha < cutoff) {
                discard;
            }
            let eff = saturate((sg_alpha - cutoff) / max(1.0 - cutoff, 1e-3))
                * (1.0 - saturate(object.params2.x));
            if (eff < 1.0) {
                // Спатиотемпоральный дизер (Э2, Wolfe 2021): blue-noise по
                // пространству + золотая фаза по кадрам (shadow_time.y) —
                // как у fs_shadow: высокочастотные остатки, низкочастотных
                // пятен нет.
                var r: f32;
                if shadow_time.z > 0.5 {
                    let cell = dither_screen_cell(vec2i(in.pos.xy), 0u);
                    r = dither_texture_threshold(blue_noise, cell, u32(shadow_time.y));
                } else {
                    let bn = textureSampleLevel(blue_noise, material_sampler, in.pos.xy / 64.0, 0.0).r;
                    r = fract(bn + fract(shadow_time.y * 0.61803398875));
                }
                if (r > eff) {
                    discard;
                }
            }
        }
    }
}

@fragment
fn fs_sg_shadow(in: VsOutSgShadow, @builtin(front_facing) ff: bool) {
    sg_shadow_cutout(in, ff);
}

// Линейная point-depth вычисляется из перспективно интерполированного world.
// Общий helper сохраняет единственный SG-блок для кодогена.
@fragment
fn fs_sg_point_shadow(
    in: VsOutSgShadow,
    @builtin(front_facing) ff: bool,
) -> @builtin(frag_depth) f32 {
    sg_shadow_cutout(in, ff);
    let light_pos = vec3f(
        bitcast<f32>(sel[0].x),
        bitcast<f32>(sel[0].y),
        bitcast<f32>(sel[0].z),
    );
    let inv_range = bitcast<f32>(sel[0].w);
    return length(in.world - light_pos) * inv_range;
}

@vertex
fn vs_sg_shadow(
    in: VsInSgShadow,
    @builtin(instance_index) ii: u32,
    @builtin(vertex_index) vi: u32,
) -> VsOutSgShadow {
    // CPU-слот бакета: косвенность cull[ii], как у gbuffer-граф-дро.
    let oi = cull[ii];
    let object = instances[oi];
    // Vertex-стадия графа (SG18b): деформации позиции/нормали/тангента
    // (объектное пространство, до model-трансформа) — смещённая геометрия
    // отбрасывает смещённую тень.
    var vs_pos = morph_position(object,vi,in.pos,false);
    var vs_nrm = morph_normal(object,vi,in.normal);
    var vs_tan = morph_tangent(object,vi,in.tangent.xyz);
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutSgShadow;
    out.pos = cascade_vp * world;
    out.world = world.xyz;
    out.camera_pos = frame.view_proj * world;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(vs_tan, 0.0)).xyz),
        in.tangent.w,
    );
    out.uv = in.uv;
    out.color = in.color;
    out.obj = oi;
    //%SG_VSOUT_INIT%
    return out;
}

// Скин-вариант: JOINTS/WEIGHTS второй записью, палитра из Object.info.y.
@vertex
fn vs_sg_shadow_skinned(
    in: VsInSgShadowSkin,
    @builtin(instance_index) ii: u32,
    @builtin(vertex_index) vi: u32,
) -> VsOutSgShadow {
    let oi = cull[ii];
    let object = instances[oi];
    let base = u32(object.info.y);
    let skin = sg_skin_matrix(base, in.joints, in.weights);
    var vs_pos = (skin * vec4f(morph_position(object,vi,in.pos,false), 1.0)).xyz;
    var vs_nrm = (skin * vec4f(morph_normal(object,vi,in.normal), 0.0)).xyz;
    var vs_tan = (skin * vec4f(morph_tangent(object,vi,in.tangent.xyz), 0.0)).xyz;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutSgShadow;
    out.pos = cascade_vp * world;
    out.world = world.xyz;
    out.camera_pos = frame.view_proj * world;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(vs_tan, 0.0)).xyz),
        in.tangent.w,
    );
    out.uv = in.uv;
    out.color = in.color;
    out.obj = oi;
    //%SG_VSOUT_INIT%
    return out;
}

// === Грани точечных источников (38d) ========================================
// VS сохраняет настоящий clip position для клиппинга и интерполяции world;
// fs_sg_point_shadow пишет линейную дистанцию/радиус через @frag_depth.
// sel[0].xyz = позиция огня (биты f32), sel[0].w = 1/радиус.
fn sg_point_shadow_vertex(world: vec3f) -> vec4f {
    return cascade_vp * vec4f(world, 1.0);
}

// Группа 0 граней биндит sel из слота огня (позиция + 1/радиус) — декларация
// в шапке модуля (WGSL: объявление до использования).
@vertex
fn vs_sg_point_shadow(
    in: VsInSgShadow,
    @builtin(instance_index) ii: u32,
    @builtin(vertex_index) vi: u32,
) -> VsOutSgShadow {
    let oi = cull[ii];
    let object = instances[oi];
    var vs_pos = morph_position(object,vi,in.pos,false);
    var vs_nrm = morph_normal(object,vi,in.normal);
    var vs_tan = morph_tangent(object,vi,in.tangent.xyz);
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world_node = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutSgShadow;
    out.pos = sg_point_shadow_vertex(world_node.xyz);
    out.world = world_node.xyz;
    out.camera_pos = frame.view_proj * world_node;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(vs_tan, 0.0)).xyz),
        in.tangent.w,
    );
    out.uv = in.uv;
    out.color = in.color;
    out.obj = oi;
    //%SG_VSOUT_INIT%
    return out;
}

@vertex
fn vs_sg_point_shadow_skinned(
    in: VsInSgShadowSkin,
    @builtin(instance_index) ii: u32,
    @builtin(vertex_index) vi: u32,
) -> VsOutSgShadow {
    let oi = cull[ii];
    let object = instances[oi];
    let base = u32(object.info.y);
    let skin = sg_skin_matrix(base, in.joints, in.weights);
    var vs_pos = (skin * vec4f(morph_position(object,vi,in.pos,false), 1.0)).xyz;
    var vs_nrm = (skin * vec4f(morph_normal(object,vi,in.normal), 0.0)).xyz;
    var vs_tan = (skin * vec4f(morph_tangent(object,vi,in.tangent.xyz), 0.0)).xyz;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world_node = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutSgShadow;
    out.pos = sg_point_shadow_vertex(world_node.xyz);
    out.world = world_node.xyz;
    out.camera_pos = frame.view_proj * world_node;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(vs_tan, 0.0)).xyz),
        in.tangent.w,
    );
    out.uv = in.uv;
    out.color = in.color;
    out.obj = oi;
    //%SG_VSOUT_INIT%
    return out;
}
