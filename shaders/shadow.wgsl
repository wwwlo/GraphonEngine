// Depth-only проход теневых объёмов: каскады CSM (этапы 5b/38c), с 38d ещё
// грани точечных источников в своём атласе. Атлас 4096² = 2×2 тайла по
// 2048; вьюпорт задаёт стадия shadow_csm / point_shadow.
// GPU-driven (38c): инстанс берётся КОСВЕННО из per-(объём, меш) списка
// кастеров (binding 2, динамический offset) — cs_shadow_cull отобрал их по
// фрустуму объёма и флагу cast_shadows (38a). До 38c тени рисовали ВСЕ
// инстансы identity-списком: куллинг против фрустума камеры некорректен для
// кастеров за кадром, поэтому спискам нужен именно объём тени.
// Фильтр меша (binding 1, sel[0].x) оставлен страховкой: при корректных
// списках все инстансы уже своего меша.
// История «линз» (земля-масштаб-24 на сфер-меше) — причина и фильтра, и
// per-меш списков.

#import "objects.wgsl"
#import "morph.wgsl"
// Хэш-порог среза альфы (hashed-режим): общий с main-view модуль —
// чистые функции без биндингов (common.wgsl сюда нельзя: коллизия g0b0/g0b5).
#import "alpha_hash.wgsl"

@group(0) @binding(0) var<uniform> cascade_vp: mat4x4f;
// Слот (объём, меш) — 32 Б в 256-Б окне: каскады пишут id меша в sel[0].x,
// грани точечных (38d) — позицию огня в sel[0].xyz (биты f32) и 1/радиус в
// sel[0].w. CPU-запись: stage.rs (shadow ids / point face ids).
@group(0) @binding(1) var<uniform> sel: array<vec4<u32>, 2u>;
@group(0) @binding(2) var<storage, read> shadow_list: array<u32>;
// Альбедо-массив материалов (срез альфы): те же индексы b3/b4, что в
// mesh.wgsl. Декларация на группе 0 теневого лейаута — бинд-группы vp
// несут view массива и сэмплер всегда (лимит сэмпл-текстур по ЛЕЙАУТУ,
// но 1 текстура на теневой пасс дешевле отдельного пайплайна-варианта).
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
// Время кадра (дизер среза альфы): x — секунды (более не используются),
// y — индекс кадра (& 1023) для золотого фазирования blue-noise.
@group(0) @binding(5) var<uniform> shadow_time: vec4<f32>;
// Blue-noise тайл 64×64 дизера среза альфы (Э2, Wolfe 2021): пространство —
// синий шум, время — золотое сечение по кадрам; теневой TAA сходится
// быстрее белого time-хэша. Сэмплер общий (Repeat — тайл бесшовен).
@group(0) @binding(6) var blue_noise: texture_2d<f32>;
@group(1) @binding(0) var<storage, read> instances: array<Object>;
// binding 1 (cull-буфер) в лейауте группы есть, но depth-only шейдеру не нужен.
// Палитра скиннинга (этап 13c): статичный vs_shadow её не объявляет.
@group(1) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;

// Выход теневых vs: позиция + uv/инстанс для фрагмента (срез альфы).
// uv у каскадов раньше не выходил — фрагментной стадии не было вовсе.
// world — для hashed-режима среза (params6.y): хэш от мировой позиции,
// бит-в-бит совпадающий с main-view (листва: силуэт тени = силуэту вида).
// color — vertex paint (П4): фрагмент мультиплицирует в альфу среза,
// паритет main-view (mesh.wgsl: alpha = tex.a * in.color.a).
struct ShadowVsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) obj: u32,
    @location(2) world: vec3f,
    @location(3) color: vec4f,
};

// Срез альфы (листва), режимы материала (params6.y, паритет
// mesh_forward.wgsl): 1 — hashed alpha test (Wyman'17): тот же мировой
// хэш, что в main-view, — силуэт тени совпадает с силуэтом вида; mip по
// производным in.uv идентичен main-view. 0 — стохастическая
// полупрозрачность: ниже params3.w — всегда discard (твёрдый контур); выше
// — discard с вероятностью (params2.x — «Пропускание» материала):
// спатиотемпоральный blue-noise дизер усредняется теневым TAA (shadow_taa)
// → тень кроны частичная, без второго coverage-атласа.
// Vertex paint (П4): альфа среза мультиплицируется в in.color.a — паритет
// main-view (mesh.wgsl: alpha = tex.a * in.color.a); белый — no-op, как у вида.
// textureSampleLevel — явный LOD: после discard производные невалидны.
// Слоя нет (info.w = 0) — фрагмент живёт.
fn shadow_hashed_alpha_keep(alpha: f32, world: vec3f) -> bool {
    if shadow_time.w > 0.5 {
        let cell = dither_position_cell(world, DITHER_ALPHA_CELLS_PER_METRE, 0u);
        let phase = select(0u, u32(shadow_time.y), shadow_time.w > 1.5);
        return alpha >= dither_texture_threshold(blue_noise, cell, phase);
    }
    return hashed_alpha_keep(alpha, world);
}

fn shadow_cutout(in: ShadowVsOut) {
    let object = instances[in.obj];
    let cutoff = object.params3.w;
    let layer = i32(object.info.w + 0.5);
    // Мип-сэмпл альфы (Э3, по мотивам McGuire/Green): неявный LOD из
    // производных UV — дальний футпринт даёт усреднённую альфу мипа,
    // стохастический дизер держит среднее покрытие вместо пиксельной пыли.
    // Сэмпл безусловен (textureSample требует uniform control flow, а
    // ветки по layer/cutoff её ломали у textureSampleLevel): слой клампится
    // к числу слоёв, значение берётся через select (0 = «нет текстуры»).
    let layer_c = max(min(layer, i32(textureNumLayers(material_tex)) - 1), 0);
    // Alpha LOD floor (hashed, паритет main-view mesh.wgsl): альфа среза с
    // явным LOD = max(естественный, ALPHA_CUT_MIP_FLOOR) — вблизи мип
    // усредняет микродеталь альфы (зерно), на дистанции пол прозрачен (Э3:
    // покрытие листвы сохраняет естественная мип-цепочка). Явный уровень,
    // а не bias: bias не опускает LOD ниже 0 при магнификации.
    var lod_f = 0.0;
    if (object.params6.y > 0.5) {
        lod_f = alpha_cut_lod(in.uv, vec2f(sg_material_dimensions(material_tex, layer_c, 0u)));
    }
    let tex_a = textureSampleLevel(material_tex, material_sampler, in.uv, layer_c, lod_f).a;
    let a = select(1.0, tex_a, cutoff > 0.0 && layer > 0) * in.color.a;
    if (cutoff > 0.0 && (layer > 0 || (shadow_time.w > 0.5 && object.params6.y > 0.5))) {
        if (object.params6.y > 0.5) {
            if (!shadow_hashed_alpha_keep(a, in.world)) {
                discard;
            }
        } else {
            let eff = saturate((a - cutoff) / max(1.0 - cutoff, 1e-3))
                * (1.0 - saturate(object.params2.x));
            if (eff < 1.0) {
                // Спатиотемпоральный дизер (Э2, Wolfe 2021): blue-noise по
                // пространству + золотая фаза по кадрам (shadow_time.y) —
                // высокочастотные остатки, низкочастотных пятен нет.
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
fn fs_shadow(in: ShadowVsOut) {
    shadow_cutout(in);
}

// Точная линейная дистанция считается после перспективной интерполяции world.
// Отдельный entry не замедляет CSM записью frag_depth.
@fragment
fn fs_point_shadow(in: ShadowVsOut) -> @builtin(frag_depth) f32 {
    shadow_cutout(in);
    let light_pos = vec3f(
        bitcast<f32>(sel[0].x),
        bitcast<f32>(sel[0].y),
        bitcast<f32>(sel[0].z),
    );
    let inv_range = bitcast<f32>(sel[0].w);
    return length(in.world - light_pos) * inv_range;
}

@vertex
fn vs_shadow(
    @location(0) pos: vec3f,
    @location(2) uv: vec2f,
    @location(6) color: vec4f,
    @builtin(instance_index) raw: u32,
    @builtin(vertex_index) vi: u32,
) -> ShadowVsOut {
    // Косвенная выборка: raw — позиция в списке кластеров (объём, меш).
    let ii = shadow_list[raw];
    // Страховка (списки уже per-меш): инстанс другого меша → вершины за
    // клипом, треугольник вырождается.
    if (u32(instances[ii].info.x) != sel[0].x) {
        return ShadowVsOut(vec4f(0.0, 0.0, 2.0, 1.0), vec2f(0.0), ii, vec3f(0.0), vec4f(1.0));
    }
    let world = instances[ii].model * vec4f(morph_position(instances[ii],vi,pos,false), 1.0);
    return ShadowVsOut(
        cascade_vp * world,
        uv,
        ii,
        world.xyz,
        color,
    );
}

// Скин-вариант (этап 13c): JOINTS/WEIGHTS второй записью, та же косвенная
// выборка и фильтрация.
@vertex
fn vs_shadow_skinned(
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4f,
    @location(6) color: vec4f,
    @builtin(instance_index) raw: u32,
    @builtin(vertex_index) vi: u32,
) -> ShadowVsOut {
    let ii = shadow_list[raw];
    if (u32(instances[ii].info.x) != sel[0].x) {
        return ShadowVsOut(vec4f(0.0, 0.0, 2.0, 1.0), vec2f(0.0), ii, vec3f(0.0), vec4f(1.0));
    }
    let object = instances[ii];
    let base = u32(object.info.y);
    let skin = skin_mats[base + joints.x] * weights.x
             + skin_mats[base + joints.y] * weights.y
             + skin_mats[base + joints.z] * weights.z
             + skin_mats[base + joints.w] * weights.w;
    let world = object.model * (skin * vec4f(morph_position(object,vi,pos,false), 1.0));
    return ShadowVsOut(
        cascade_vp * world,
        uv,
        ii,
        world.xyz,
        color,
    );
}

// === Грани точечных источников (38d) ========================================
// Тот же пайплайн-лейаут, что у каскадов: cascade_vp — матрица грани
// (csm.rs point_face_vp, перспектива 90°). VS сохраняет настоящий clip position
// для корректного клиппинга и интерполяции; fs_point_shadow пишет линейную
// дистанцию |world − light| / радиус через @frag_depth.
// sel[0].xyz = позиция огня (биты f32), sel[0].w = 1/радиус.

fn point_shadow_vertex(world: vec3f) -> vec4f {
    return cascade_vp * vec4f(world, 1.0);
}

@vertex
fn vs_point_shadow(
    @location(0) pos: vec3f,
    @location(2) uv: vec2f,
    @location(6) color: vec4f,
    @builtin(instance_index) raw: u32,
    @builtin(vertex_index) vi: u32,
) -> ShadowVsOut {
    let ii = shadow_list[raw];
    let world_node = instances[ii].model * vec4f(morph_position(instances[ii],vi,pos,false), 1.0);
    return ShadowVsOut(point_shadow_vertex(world_node.xyz), uv, ii, world_node.xyz, color);
}

// Скин-вариант: JOINTS/WEIGHTS второй записью, палитра как у каскадов.
@vertex
fn vs_point_shadow_skinned(
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4f,
    @location(6) color: vec4f,
    @builtin(instance_index) raw: u32,
    @builtin(vertex_index) vi: u32,
) -> ShadowVsOut {
    let ii = shadow_list[raw];
    let object = instances[ii];
    let base = u32(object.info.y);
    let skin = skin_mats[base + joints.x] * weights.x
             + skin_mats[base + joints.y] * weights.y
             + skin_mats[base + joints.z] * weights.z
             + skin_mats[base + joints.w] * weights.w;
    let world_node = object.model * (skin * vec4f(morph_position(object,vi,pos,false), 1.0));
    return ShadowVsOut(point_shadow_vertex(world_node.xyz), uv, ii, world_node.xyz, color);
}
