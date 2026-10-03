// Material override (этап 34c, режимы 27–30, категория «Материал»): вся
// геометрия gbuffer-пасса рисуется этим пайплайном, атрибут пишется прямо
// в MRT0 (LightBuffer); свет-стадии скипнуты гейтом в encode_stages,
// композит показывает light_raw. Vertex-логика — зеркало mesh.wgsl
// (статик + скин), у GE нет COLOR_0/тангентов — тангент-базис считается
// экранными производными (тот же приём, что эпилог SG7b).

#import "common.wgsl"
#import "objects.wgsl"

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
    @location(3) joints: vec4u,
    @location(4) weights: vec4f,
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
};

@vertex
fn vs_override(in: VsIn, @builtin(instance_index) ii: u32) -> OverrideVertex {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(in.pos, 1.0);
    var out: OverrideVertex;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    out.obj = oi;
    out.uv = in.uv;
    return out;
}

@vertex
fn vs_override_skinned(in: VsInSkin, @builtin(instance_index) ii: u32) -> OverrideVertex {
    let oi = cull[ii];
    let object = instances[oi];
    let base = u32(object.info.y);
    let skin = skin_matrix(base, in.joints, in.weights);
    let skinned = skin * vec4f(in.pos, 1.0);
    let world = object.model * skinned;
    var out: OverrideVertex;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * (skin * vec4f(in.normal, 0.0))).xyz);
    out.obj = oi;
    out.uv = in.uv;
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
    }
    return OverrideOut(
        vec4f(color, 1.0),
        vec4f(0.0),
        vec4f(0.0),
        vec4f(0.0),
        vec4f(0.0),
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
