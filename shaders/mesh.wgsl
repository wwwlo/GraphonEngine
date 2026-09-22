// GBuffer-пасс: геометрия → MRT { LightBuffer(emissive), GBuffer0..2 }.
// Раскладка — docs/RENDER_PIPELINE.md §5.

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,      // time, debug_view, exposure, num_point_lights
    misc: vec4f,        // near, far, aspect, 0
    sun_dir: vec4f,     // xyz = to-light, w = intensity
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,  // split_far ×4
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,
    fog: vec4f,         // density, height_falloff, tan_half_fov, 0
    post: vec4f,        // cas_strength, ssr, 0, 0
}

struct Object {
    model: mat4x4f,
    normal_mat: mat4x4f,
    prev_model: mat4x4f, // трансформация прошлого кадра (velocity)
    albedo: vec4f,
    params: vec4f,      // roughness, metalness, emissive_intensity, checker
    bounds: vec4f,      // center.xyz, radius — только для куллинга
    info: vec4f,        // x = индекс меша — только для куллинга
}

@group(0) @binding(0) var<uniform> frame: Frame;
// GPU-driven (фаза 5): инстансы в storage, видимая компактируется списком.
@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;

// Смещение на регион меша своего дро задаёт динамический offset биндинга.

// Октаэдральная упаковка нормали в RG (Unigine-style compressed normals).
fn oct_encode(v: vec3f) -> vec2f {
    let l1 = abs(v.x) + abs(v.y) + abs(v.z);
    let p = v / vec3f(l1);
    var xy = p.xy;
    if (p.z < 0.0) {
        xy = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return xy * 0.5 + 0.5;
}

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
};

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) clip_now: vec4f,
    @location(3) clip_prev: vec4f,
    @location(4) @interpolate(flat) obj: u32, // индекс инстанса (материал в FS)
};

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32) -> VsOut {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(in.pos, 1.0);
    var out: VsOut;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    out.clip_now = out.pos;
    out.clip_prev = frame.prev_view_proj * object.prev_model * vec4f(in.pos, 1.0);
    out.obj = oi;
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
fn fs_gbuffer(in: VsOut) -> GBufferOut {
    let object = instances[in.obj];
    var albedo = object.albedo.rgb;
    if (object.params.w > 0.5) {
        // Процедурная шахматка по world XZ (земля тест-сцены).
        let c = floor(in.world.x * 1.5) + floor(in.world.z * 1.5);
        let k = select(0.32, 0.85, fract(c * 0.5) < 0.5);
        albedo = vec3f(k);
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
