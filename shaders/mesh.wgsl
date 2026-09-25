// GBuffer-пасс: геометрия → MRT { LightBuffer(emissive), GBuffer0..2 }.
// Раскладка — docs/RENDER_PIPELINE.md §5.

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;

// Альбедо-текстуры материалов (этап 7b): массив слоёв, слой в info.w.
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;

// Смещение на регион меша своего дро задаёт динамический offset биндинга.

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
    @location(4) @interpolate(flat) obj: u32, // индекс инстанса (материал в FS)
    @location(5) uv: vec2f,
};

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutGBuffer {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(in.pos, 1.0);
    var out: VsOutGBuffer;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    out.clip_now = out.pos;
    out.clip_prev = frame.prev_view_proj * object.prev_model * vec4f(in.pos, 1.0);
    out.obj = oi;
    out.uv = in.uv;
    return out;
}

struct GBufferOut {
    @location(0) light: vec4f,      // HDR: emissive (Flax LightBuffer)
    @location(1) gbuffer0: vec4f,   // albedo + AO
    @location(2) gbuffer1: vec4f,   // octa-нормаль(view) + roughness
    @location(3) gbuffer2: vec4f,   // metalness, f0, shading model
    @location(4) velocity: vec4f,   // NDC-дельта для TAA (RG16F)
    @location(5) mask: vec4u,       // Material Mask R32U: биты пост-эффектов
};

@fragment
fn fs_gbuffer(in: VsOutGBuffer) -> GBufferOut {
    let object = instances[in.obj];
    var albedo = object.albedo.rgb;
    if (object.params.w > 0.5) {
        // Процедурная шахматка по world XZ (земля тест-сцены).
        let c = floor(in.world.x * 1.5) + floor(in.world.z * 1.5);
        let k = select(0.32, 0.85, fract(c * 0.5) < 0.5);
        albedo = vec3f(k);
    } else {
        // Альбедо-текстура (этап 7b): слой в info.w, 0 = белый (нет текстуры).
        // Формат слоя sRGB — сэмпл уже линейный; альбедо материала — тонировка.
        let layer = i32(object.info.w + 0.5);
        let tex = textureSample(material_tex, material_sampler, in.uv, layer);
        albedo = albedo * tex.rgb;
    }

    let n_view = (frame.view * vec4f(in.normal, 0.0)).xyz;

    // Velocity: NDC-дельта текущего и прошлого клипа (включая джиттер TAA).
    let ndc_now = in.clip_now.xy / in.clip_now.w;
    let ndc_prev = in.clip_prev.xy / in.clip_prev.w;

    var out: GBufferOut;
    out.light = vec4f(albedo * object.params.z, 1.0);
    out.gbuffer0 = vec4f(albedo, 1.0);
    out.gbuffer1 = vec4f(oct_encode(normalize(n_view)), clamp(object.params.x, 0.045, 1.0), 1.0);
    out.gbuffer2 = vec4f(clamp(object.params.y, 0.0, 1.0), 0.04, 0.0, 1.0);
    out.velocity = vec4f(ndc_now - ndc_prev, 0.0, 1.0);
    out.mask = vec4u(0u);
    return out;
}
