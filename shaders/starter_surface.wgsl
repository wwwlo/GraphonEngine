// Стартер рукописного surface-шейдера (SG16): отправная точка своего
// материала. Класс определяют entry-пойнты (vs_mesh + vs_mesh_skinned +
// fs_gbuffer), бинды обязаны ложиться в фиксированные лейауты:
//   group(0) = bgl_frame (frame g0b0, point_lights g0b1, битмаски g0b2,
//              material_tex g0b3, material_sampler g0b4, post g0b5),
//   group(1) = bgl_geometry_sg (instances g1b0, cull g1b1, skin_mats g1b2,
//              sg_params g1b3, теневой атлас g1b6/b7 — см. SG_SHADOW_DECLS).
// В fs доступны: in, object, frame, material_tex/material_sampler,
// point_lights; хелперы common.wgsl (world_pos, sky_radiance, tonemap_aces…).
// Выход fs — 6 MRT gbuffer-пасса: velocity и mask обязательны (TAA/пост).
// Проверка ассета: двойной клик не нужен — движок валидирует при назначении.

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;

// Альбедо-массив материалов: слой инстанса — object.info.w (0 = белый слой).
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    // Тангент (SG18a): лейаут меша несёт его всегда — читать необязательно;
    // w — знак битангента по MikkTSpace.
    @location(3) tangent: vec4f,
    // Цвет вершины (П4 vertex paint, COLOR_0): читать необязательно, но
    // рукописный материал, умножающий альбедо на in.color, красится paint'ом.
    @location(6) color: vec4f,
};

struct VsOutGBuffer {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) clip_now: vec4f,
    @location(3) clip_prev: vec4f,
    @location(4) @interpolate(flat) obj: u32,
    @location(5) uv: vec2f,
    @location(6) tangent: vec4f, // мир, w — знак битангента
    @location(7) color: vec4f,   // vertex paint (П4)
    @location(8) local: vec3f,   // объектная позиция (SG46): in.pos до model-трансформа
};

// Общий код обоих entry: entry-пойнты WGSL запрещает вызывать напрямую.
fn vertex_gbuffer(in: VsIn, ii: u32) -> VsOutGBuffer {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(in.pos, 1.0);
    var out: VsOutGBuffer;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(in.tangent.xyz, 0.0)).xyz),
        in.tangent.w,
    );
    out.clip_now = out.pos;
    out.clip_prev = frame.prev_view_proj * object.prev_model * vec4f(in.pos, 1.0);
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = in.pos;
    return out;
}

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutGBuffer {
    return vertex_gbuffer(in, ii);
}

// Скин-вариант: стартер скиннинг не делает (палитра g1b2 доступна кодом
// skin_matrix из mesh.wgsl) — достаточно корректного позиционного выхода.
@vertex
fn vs_mesh_skinned(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutGBuffer {
    return vertex_gbuffer(in, ii);
}

struct GBufferOut {
    @location(0) light: vec4f,      // HDR: emissive
    @location(1) gbuffer0: vec4f,   // albedo + AO (в режимах RG16/RGB10A2 — rough)
    @location(2) gbuffer1: vec4f,   // нормаль(view, кодировка по режиму) + rough
    @location(3) gbuffer2: vec4f,   // metalness, f0, shading model
    @location(4) velocity: vec4f,   // NDC-дельта для TAA
    @location(6) sss_profile: vec4u,
    @location(5) mask: vec4u,       // биты пост-эффектов
};

@fragment
fn fs_gbuffer(in: VsOutGBuffer) -> GBufferOut {
    let object = instances[in.obj];

    // ← Здесь свой код. Пример: процедурные полосы по UV + альбедо-текстура.
    let stripe = select(0.35, 0.9, fract(in.uv.y * 8.0) < 0.5);
    let layer = i32(object.info.w + 0.5);
    let tex = textureSample(material_tex, material_sampler, in.uv, layer);
    let albedo = object.albedo.rgb * tex.rgb * vec3f(stripe) * in.color.rgb;

    // Velocity: NDC-дельта текущего и прошлого клипа (включая джиттер TAA).
    let ndc_now = in.clip_now.xy / in.clip_now.w;
    let ndc_prev = in.clip_prev.xy / in.clip_prev.w;
    let n_view = (frame.view * vec4f(normalize(in.normal), 0.0)).xyz;

    var out: GBufferOut;
    out.light = vec4f(albedo * 0.05, 1.0);
    // Каноническая запись GBuffer0/1 (общая с mesh.wgsl): pack_gbuffer1
    // кодирует нормаль и дизерит ±½LSB по режиму frame.normals.x, шероховатость
    // в режимах RG16/RGB10A2 уходит в g0.a (у GBuffer1 нет своего канала).
    let rough = 0.5;
    out.gbuffer0 = vec4f(albedo, select(1.0, rough, frame.normals.x > 0.5));
    out.gbuffer1 = pack_gbuffer1(n_view, rough, in.pos.xy);
    out.gbuffer2 = vec4f(0.0, 0.04, 0.0, 1.0);
    out.velocity = vec4f(ndc_now - ndc_prev, 0.0, 1.0);
    out.mask = vec4u(0u);
    out.sss_profile = vec4u(0u);
    return out;
}
