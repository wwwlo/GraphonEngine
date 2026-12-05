// Пример архитектуры рукописного surface-шейдера (SG16): «вода».
// Демонстрирует ВЕРШИННУЮ часть — смещение волнами и аналитические нормали,
// и ФРАГМЕНТНУЮ — процедурный материал с френелем. Эталон секционного
// порядка файла: импорты → бинды → константы → свои функции → VS → FS.
//
// Назначение: драг на объект или GRAPHON_SHADER_GRAPH=<этот файл>.

#import "common.wgsl"
#import "objects.wgsl"

// ── Бинды: ровно слоты bgl_frame (group 0) и bgl_geometry_sg (group 1) ────
@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;

// ── Свои константы: магические числа — только именованные ─────────────────
const WAVE_AMPLITUDE = 0.05;
// Глубина цвета воды: линейный домен (до тонмапа), значения скромнее sRGB.
const WATER_DEEP = vec3f(0.04, 0.12, 0.18);
const WATER_SHALLOW = vec3f(0.12, 0.38, 0.42);
const FRESNEL_POWER = 3.0;
const SKY_GLOSS = 0.6;

// ── Свои функции уровня модуля: в теле фрагмента fn нельзя ────────────────

// Целочисленный хэш ячейки (sin-хэши плывут между GPU и на больших координатах).
fn hash21(p: vec2f) -> f32 {
    let q = vec2i(floor(p));
    let n = q.x * 374761393 + q.y * 668265263;
    let m = (n ^ (n >> 13)) * 1274126177;
    return f32((m ^ (m >> 16)) & 0x7fffffff) / f32(0x7fffffff);
}

// Value-noise: билинейная интерполяция хэшей углов ячейки.
// NB: `smooth` — зарезервированное слово WGSL, локаль зовётся k.
fn value_noise(p: vec2f) -> f32 {
    let cell = floor(p);
    let f = fract(p);
    let k = f * f * (vec2f(3.0) - 2.0 * f);
    let a = hash21(cell);
    let b = hash21(cell + vec2f(1.0, 0.0));
    let c = hash21(cell + vec2f(0.0, 1.0));
    let d = hash21(cell + vec2f(1.0, 1.0));
    return mix(mix(a, b, k.x), mix(c, d, k.x), k.y);
}

// Сумма трёх синус-волн по миру XZ; время — frame.params.x (секунды).
fn wave_height(p: vec2f, t: f32) -> f32 {
    var h = 0.0;
    h += 0.60 * sin(p.x * 1.7 + t * 1.3);
    h += 0.45 * sin((p.x * 0.6 + p.y * 1.1) * 2.1 - t * 1.7);
    h += 0.30 * sin(p.y * 3.1 + t * 2.2);
    return h * WAVE_AMPLITUDE;
}

// Аналитический градиент той же суммы — нормаль без текстуры высот.
fn wave_normal(p: vec2f, t: f32) -> vec3f {
    let dx = 0.60 * 1.7 * cos(p.x * 1.7 + t * 1.3)
        + 0.45 * 2.1 * 0.6 * cos((p.x * 0.6 + p.y * 1.1) * 2.1 - t * 1.7);
    let dz = 0.45 * 2.1 * 1.1 * cos((p.x * 0.6 + p.y * 1.1) * 2.1 - t * 1.7)
        + 0.30 * 3.1 * cos(p.y * 3.1 + t * 2.2);
    return normalize(vec3f(-dx * WAVE_AMPLITUDE, 1.0, -dz * WAVE_AMPLITUDE));
}

// ── Вершинная часть: оба entry обязательны, общий код — во внешней fn ─────

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
};

struct VsOutGBuffer {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) clip_now: vec4f,
    @location(3) clip_prev: vec4f,
    @location(4) @interpolate(flat) obj: u32,
    @location(5) uv: vec2f,
};

fn vertex_water(in: VsIn, ii: u32) -> VsOutGBuffer {
    let oi = cull[ii];
    let object = instances[oi];
    let t = frame.params.x;
    // Смещение по локальному Y до model-матрицы (для повернутых объектов
    // смещай мировую позицию ПОСЛЕ model — тогда «верх» честный).
    var local = in.pos;
    let xz = vec2f(local.x, local.z);
    local.y += wave_height(xz, t);
    let world = object.model * vec4f(local, 1.0);
    var out: VsOutGBuffer;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(wave_normal(xz, t), 0.0)).xyz);
    out.clip_now = out.pos;
    // Прошлый кадр с ТЕМ ЖЕ смещением: время прошлого кадра в uniform нет,
    // поэтому волны не дают velocity (движется только сам объект).
    out.clip_prev = frame.prev_view_proj * object.prev_model * vec4f(local, 1.0);
    out.obj = oi;
    out.uv = in.uv;
    return out;
}

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutGBuffer {
    return vertex_water(in, ii);
}

@vertex
fn vs_mesh_skinned(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutGBuffer {
    return vertex_water(in, ii);
}

// ── Фрагментная часть: контракт — шесть MRT GBufferOut ────────────────────

struct GBufferOut {
    @location(0) light: vec4f,      // HDR: emissive
    @location(1) gbuffer0: vec4f,   // albedo + AO
    @location(2) gbuffer1: vec4f,   // окт-нормаль(view) + roughness
    @location(3) gbuffer2: vec4f,   // metalness, f0, shading model
    @location(4) velocity: vec4f,   // NDC-дельта для TAA
    @location(6) sss_profile: vec4u,
    @location(5) mask: vec4u,       // биты пост-эффектов
};

@fragment
fn fs_gbuffer(in: VsOutGBuffer) -> GBufferOut {
    let object = instances[in.obj];
    let t = frame.params.x;
    let n = normalize(in.normal);

    // Альбедо: глубина воды рябью шума; текстура материала подмешивается
    // БЕЗ ветвления — textureSample в divergent flow запрещён (валидация),
    // вес выбирает select.
    let ripple = value_noise(in.world.xz * vec2f(6.0, 6.0) + vec2f(t * 0.3, -t * 0.2));
    var albedo = mix(WATER_DEEP, WATER_SHALLOW, 0.35 + 0.5 * ripple);
    let layer = i32(object.info.w + 0.5);
    let tex = textureSample(material_tex, material_sampler, in.uv, layer);
    albedo = mix(albedo, albedo * tex.rgb, select(0.0, 0.5, layer > 0));

    // Френель к камере: скользящие углы отражают небо в emissive —
    // deferred-свет сложит это с основным освещением.
    let v = normalize(frame.camera_pos.xyz - in.world);
    let fresnel = pow(1.0 - max(dot(n, v), 0.0), FRESNEL_POWER);
    let emissive = sky_radiance(reflect(-v, n), 0.0) * fresnel * SKY_GLOSS;

    // Velocity: NDC-дельта текущего и прошлого клипа (включая джиттер TAA).
    let ndc_now = in.clip_now.xy / in.clip_now.w;
    let ndc_prev = in.clip_prev.xy / in.clip_prev.w;

    var out: GBufferOut;
    out.light = vec4f(emissive, 1.0);
    out.gbuffer0 = vec4f(albedo, 1.0);
    out.gbuffer1 = vec4f(oct_encode((frame.view * vec4f(n, 0.0)).xyz), 0.08 + 0.2 * ripple, 1.0);
    out.gbuffer2 = vec4f(clamp(object.params.y, 0.0, 1.0), 0.04, 0.0, 1.0);
    out.velocity = vec4f(ndc_now - ndc_prev, 0.0, 1.0);
    out.mask = vec4u(0u);
    out.sss_profile = vec4u(0u);
    return out;
}
