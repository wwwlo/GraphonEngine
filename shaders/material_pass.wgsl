// Шаблон прохода многопроходного материала (MaterialPass-граф).
// Кодоген подменяет:
//   %SG_PASS_READ_DECLS% — декларации целей чтения (group 2);
//   %SG_PASS_OUT_FIELDS% — поля fragment output по форматам color targets;
//   %SG_BEGIN%/%SG_END% — тело графа и присваивания выходов.
// Вершинная часть поддерживает два режима:
// - geometry повторяет контракт mesh.wgsl: pos/normal/uv/tangent/color + skin;
// - fullscreen рисует один треугольник без vertex buffers, сохраняя тот же
//   VsOut-контракт для общего MaterialPass-кодогена.

#import "common.wgsl"
#import "objects.wgsl"
#import "morph.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(1) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;
@group(1) @binding(25) var<storage, read> prev_skin_mats: array<mat4x4f>;

@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;
@group(0) @binding(7) var material_sampler_clamp: sampler;
// Тот же frame-binding, что у Surface: PointLightByIndex/SpotAtten и
// PointShadowAtten используют общие данные точечных огней кадра.
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;

//%SG_PASS_READ_DECLS%

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) tangent: vec4f,
    // loc4/5 — скиннинг: статичный вход не читает, лейаут меша допускает.
    @location(6) color: vec4f,
};

struct VsInSkin {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) tangent: vec4f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4f,
    @location(6) color: vec4f,
};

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

struct VsOutGBuffer {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) clip_now: vec4f,
    @location(3) clip_prev: vec4f,
    @location(4) @interpolate(flat) obj: u32,
    @location(5) uv: vec2f,
    @location(6) tangent: vec4f,
    @location(7) color: vec4f,
    @location(8) local: vec3f,
    //%SG_VSOUT_EXTRA%
};

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> VsOutGBuffer {
    let oi = cull[ii];
    let object = instances[oi];
    var vs_pos = morph_position(object,vi,in.pos,false);
    let morph_motion = morph_position(object,vi,in.pos,true)-vs_pos;
    var vs_nrm = morph_normal(object,vi,in.normal);
    var vs_tan = morph_tangent(object,vi,in.tangent.xyz);
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutGBuffer;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = surface_world_tangent(object.model, vs_tan, in.tangent.w);
    out.clip_now = out.pos;
    out.clip_prev = frame.prev_view_proj * object.prev_model * vec4f(vs_pos+morph_motion, 1.0);
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = vs_pos;
    //%SG_VSOUT_INIT%
    return out;
}

@vertex
fn vs_mesh_skinned(in: VsInSkin, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> VsOutGBuffer {
    let oi = cull[ii];
    let object = instances[oi];
    let base = u32(object.info.y);
    let skin = skin_matrix(base, in.joints, in.weights);
    var vs_pos = (skin * vec4f(morph_position(object,vi,in.pos,false), 1.0)).xyz;
    var vs_nrm = (skin * vec4f(morph_normal(object,vi,in.normal), 0.0)).xyz;
    var vs_tan = (skin * vec4f(morph_tangent(object,vi,in.tangent.xyz), 0.0)).xyz;
    let prev_pos = (prev_skin_matrix(base, in.joints, in.weights) * vec4f(morph_position(object,vi,in.pos,true), 1.0)).xyz;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutGBuffer;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = surface_world_tangent(object.model, vs_tan, in.tangent.w * surface_transform_handedness(skin));
    out.clip_now = out.pos;
    out.clip_prev = frame.prev_view_proj * object.prev_model * vec4f(prev_pos, 1.0);
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = vs_pos;
    //%SG_VSOUT_INIT%
    return out;
}

// Fullscreen MaterialPass: один треугольник покрывает весь attachment.
// cull[0] содержит репрезентативный активный инстанс материала — он нужен
// только для общего object/material контракта графа. Экранные эффекты должны
// опираться на uv/reads/frame; mesh-атрибуты здесь синтетические.
@vertex
fn vs_material_pass_fullscreen(@builtin(vertex_index) vi: u32) -> VsOutGBuffer {
    var p = array<vec2f, 3>(vec2f(-1.0, -3.0), vec2f(3.0, 1.0), vec2f(-1.0, 1.0));
    let xy = p[vi];
    let oi = cull[0];
    let object = instances[oi];

    var in: VsIn;
    in.pos = vec3f(xy, 0.0);
    in.normal = vec3f(0.0, 0.0, 1.0);
    in.uv = vec2f(xy.x * 0.5 + 0.5, 0.5 - xy.y * 0.5);
    in.tangent = vec4f(1.0, 0.0, 0.0, 1.0);
    in.color = vec4f(1.0);

    var vs_pos = in.pos;
    var vs_nrm = in.normal;
    var vs_tan = in.tangent.xyz;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);

    var out: VsOutGBuffer;
    out.pos = vec4f(xy, 0.0, 1.0);
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = surface_world_tangent(object.model, vs_tan, in.tangent.w);
    out.clip_now = out.pos;
    out.clip_prev = out.pos;
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = vs_pos;
    //%SG_VSOUT_INIT%
    return out;
}

struct MaterialPassOut {
    //%SG_PASS_OUT_FIELDS%
};

@fragment
fn fs_material_pass(in: VsOutGBuffer, @builtin(front_facing) ff: bool) -> MaterialPassOut {
    let object = instances[in.obj];
    let geom_n = select(-in.normal, in.normal, ff);
    let sg_frame = surface_tangent_frame(geom_n, in.normal, in.tangent, in.world, in.uv);
    var mp_out: MaterialPassOut;
    //%SG_BEGIN%
    //%SG_END%
    return mp_out;
}
