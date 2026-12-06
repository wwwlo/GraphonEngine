// Material override (этапы 34c/34f, режимы 27–30 и 35/38, категории
// «Материал»/«Пространства»): вся геометрия gbuffer-пасса рисуется этим
// пайплайном, атрибут пишется прямо в MRT0 (LightBuffer); свет-стадии
// скипнуты гейтом в encode_stages, композит показывает light_raw.
// Vertex-логика — зеркало mesh.wgsl (статик + скин), у GE нет COLOR_0/
// тангентов — тангент-базис считается экранными производными (тот же
// приём, что эпилог SG7b).

#import "common.wgsl"
#import "objects.wgsl"
#import "morph.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(1) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;

@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
};

struct VsInSkin {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4f,
};

fn skin_matrix(base: u32, joints: vec4u, weights: vec4f) -> mat4x4f {
    return skin_mats[base + joints.x] * weights.x
         + skin_mats[base + joints.y] * weights.y
         + skin_mats[base + joints.z] * weights.z
         + skin_mats[base + joints.w] * weights.w;
}

struct OverrideVertex {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) @interpolate(flat) obj: u32,
    @location(3) uv: vec2f,
    // Локальная позиция вершины (сырой атрибут) для режима pos_object (35);
    // у скиннеда — локаль bind-позы, до скиннинга.
    @location(4) local: vec3f,
};

@vertex
fn vs_override(in: VsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> OverrideVertex {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(morph_position(object,vi,in.pos,false), 1.0);
    var out: OverrideVertex;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(morph_normal(object,vi,in.normal), 0.0)).xyz);
    out.obj = oi;
    out.uv = in.uv;
    out.local = in.pos;
    return out;
}

@vertex
fn vs_override_skinned(in: VsInSkin, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> OverrideVertex {
    let oi = cull[ii];
    let object = instances[oi];
    let base = u32(object.info.y);
    let skin = skin_matrix(base, in.joints, in.weights);
    let skinned = skin * vec4f(morph_position(object,vi,in.pos,false), 1.0);
    let world = object.model * skinned;
    var out: OverrideVertex;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * (skin * vec4f(morph_normal(object,vi,in.normal), 0.0))).xyz);
    out.obj = oi;
    out.uv = in.uv;
    out.local = in.pos;
    return out;
}

// MRT те же, что у gbuffer-пасса (таргет-стейты общие), содержимое — только
// light; остальное — нули.
struct OverrideOut {
    @location(0) light: vec4f,
    @location(1) gbuffer0: vec4f,
    @location(2) gbuffer1: vec4f,
    @location(3) gbuffer2: vec4f,
    @location(4) velocity: vec4f,
    @location(6) sss_profile: vec4u,
    @location(5) mask: vec4u,
};

@fragment
fn fs_override(in: OverrideVertex) -> OverrideOut {
    let mode = i32(frame.params.y + 0.5);
    var color = vec3f(0.0);
    if (mode == 27) {
        // normal_world: мировые нормали (0.5n + 0.5).
        color = normalize(in.normal) * 0.5 + vec3f(0.5);
    } else if (mode == 28) {
        // normal_tangent: касательный базис из экранных производных
        // world/uv (SG7b); без нормал-карт это производные UV-развёртки.
        let t1 = dpdx(in.world);
        let t2 = dpdy(in.world);
        let u1 = dpdx(in.uv);
        let u2 = dpdy(in.uv);
        let tan = normalize(t1 * u2.y - t2 * u1.y);
        color = tan * 0.5 + vec3f(0.5);
    } else if (mode == 29) {
        // texcoord0: шахматка 8×8, R/G подсвечивают fract(uv) — стыки
        // островов и ориентация развёртки читаются сразу.
        let cell = floor(in.uv * 8.0);
        let checker = select(0.35, 0.75, fract((cell.x + cell.y) * 0.5) < 0.5);
        color = vec3f(
            checker + 0.25 * fract(in.uv.x),
            checker + 0.25 * fract(in.uv.y),
            checker,
        );
    } else if (mode == 30) {
        // emission: альбедо (текстура × тонировка, шахматка для процедурных)
        // × emissive-фактор params.z — что gbuffer-пасс записал бы в HDR.
        let object = instances[in.obj];
        var albedo = object.albedo.rgb;
        if (object.params.w > 0.5) {
            let c = floor(in.world.x * 1.5) + floor(in.world.z * 1.5);
            albedo = vec3f(select(0.32, 0.85, fract(c * 0.5) < 0.5));
        } else {
            let layer = i32(object.info.w + 0.5);
            albedo = albedo * textureSample(material_tex, material_sampler, in.uv, layer).rgb;
        }
        color = albedo * object.params.z;
    } else if (mode == 22 || mode == 37) {
        // world_pos (22) / pos_abs_world (37, 34f): fract мировой позиции.
        // Считается из интерполированного вариинга, а НЕ реконструкцией из
        // глубины: у нелинейного Depth32Float ошибка растёт ~z², и fract()
        // превращает её в полосы-швы, ползущие при движении камеры; вариинг
        // от буфера глубины не зависит.
        color = fract(in.world);
    } else if (mode == 34) {
        // pos_cam_world (Пространства, 34f): то же относительно камеры.
        color = fract(in.world - frame.camera_pos.xyz);
    } else if (mode == 36) {
        // pos_view (Пространства, 34f): позиция в пространстве камеры.
        color = fract((frame.view * vec4f(in.world, 1.0)).xyz);
    } else if (mode == 35) {
        // pos_object (Пространства, 34f): локальная позиция вершины
        // (сырой атрибут), fract — метровая сетка как у world_pos (22).
        color = fract(in.local);
    } else if (mode == 39 || mode == 41) {
        // сегментация: объекты (39) / материалы (41), 42c. Палитра
        // косинусом по хэшу id: у соседних инстансов цвета далеки.
        // Материалы — хэш (слой текстуры, SG-флаг, шероховатость):
        // разные материалы различимы при равном альбедо.
        let object = instances[in.obj];
        let obj_key = fract(f32(in.obj) * 0.6180339887);
        let mat_key = fract(
            object.info.w * 0.6180339887 + object.params2.z * 0.37 + object.params.x * 0.11,
        );
        let key = select(obj_key, mat_key, mode == 41);
        color = 0.55 + 0.45 * cos(6.2831853 * (vec3f(0.0, 0.33, 0.67) + vec3f(key)));
    } else if (mode == 40) {
        // сегментация: классы (40), 42c — флаги записи Object: прозрачный
        // (magenta), скин (зелёный), шейдер-граф/секции (синий), без теней
        // (тёмно-красный), прочие — серый по id (дубликаты классов видны).
        let object = instances[in.obj];
        if object.info.z > 0.5 {
            color = vec3f(1.0, 0.2, 1.0);
        } else if object.info.y > 0.5 {
            color = vec3f(0.2, 1.0, 0.3);
        } else if object.params2.z > 0.5 {
            color = vec3f(0.25, 0.45, 1.0);
        } else if object.params2.w < 0.5 {
            color = vec3f(0.55, 0.12, 0.12);
        } else {
            color = vec3f(0.6 + 0.3 * fract(f32(in.obj) * 0.618));
        }
    } else if (mode == 42) {
        // сегментация: LOD-уровни (42), 49c — выбранный уровень детализации
        // из params4.y: зелёный (0) → жёлтый → оранжевый → красный (3);
        // пурпурный — принудительный уровень (пин `#base_LODk` / оверрайд,
        // params4.z).
        let object = instances[in.obj];
        if (object.params4.z > 0.5) {
            color = vec3f(1.0, 0.2, 1.0);
        } else {
            var palette = array<vec3f, 4>(
                vec3f(0.2, 1.0, 0.3),
                vec3f(0.95, 0.95, 0.2),
                vec3f(1.0, 0.55, 0.15),
                vec3f(1.0, 0.15, 0.15),
            );
            let lod = i32(object.params4.y + 0.5);
            color = palette[clamp(lod, 0, 3)];
        }
    } else if (mode == 44 || mode == 45) {
        // тесселяция: инстансы с тесселированным материалом (флаг
        // Object.params5.y, ставит stage по материалу) — бирюзовые; режим 45
        // дополнительно подсвечивает активную стадию 2 цепной (params5.z)
        // зелёным; прочие — тёмно-серые: покрытие плана кадра одним взглядом.
        let object = instances[in.obj];
        if (mode == 45 && object.params5.z > 0.5) {
            color = vec3f(0.2, 1.0, 0.35);
        } else {
            color = select(vec3f(0.12), vec3f(0.1, 0.9, 1.0), object.params5.y > 0.5);
        }
    } else if (mode == 38) {
        // tangent_basis (Пространства, 34f): полный котангент-базис SG7b.
        // Три оси-вектора в RGB не влезают, поэтому канал показывает
        // выравнивание по мировой диагонали: R = X тангента, G = Y
        // битангента, B = Z нормали (зеркала/перекосы дают сдвиг цвета).
        let t1 = dpdx(in.world);
        let t2 = dpdy(in.world);
        let u1 = dpdx(in.uv);
        let u2 = dpdy(in.uv);
        let tan = normalize(t1 * u2.y - t2 * u1.y);
        let bit = normalize(t2 * u1.x - t1 * u2.x);
        let n = normalize(in.normal);
        color = vec3f(0.5 + 0.5 * tan.x, 0.5 + 0.5 * bit.y, 0.5 + 0.5 * n.z);
    }
    return OverrideOut(
        vec4f(color, 1.0),
        vec4f(0.0),
        vec4f(0.0),
        vec4f(0.0),
        vec4f(0.0),
        vec4u(0u),
        vec4u(0u),
    );
}

// Overdraw-хитмапа (этап 34e, режимы 32/33): каждый растровый слой добавляет
// 1/32 (аддитивный блендинг One/One в LightBuffer, depth test off) —
// композит прогоняет счёт через jet-шкалу false_color_ramp.
@fragment
fn fs_overdraw(in: OverrideVertex) -> @location(0) vec4f {
    return vec4f(1.0 / 32.0, 0.0, 0.0, 0.0);
}
