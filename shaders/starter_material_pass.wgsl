// Стартер рукописного MaterialPass (v1): geometry-only, один color target,
// без reads. Класс: vs_mesh + vs_mesh_skinned + fs_material_pass. Бинды group(1) —
// bgl_geometry_sg; group(0) — frame. MRT/custom targets и чтение целей
// задаются узловым `.gsg`.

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
    @location(3) tangent: vec4f,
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

struct VsOutPass {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) color: vec4f,
    @location(4) @interpolate(flat) obj: u32,
};

fn vertex_out(in: VsIn, ii: u32) -> VsOutPass {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(in.pos, 1.0);
    var out: VsOutPass;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    out.uv = in.uv;
    out.color = in.color;
    out.obj = oi;
    return out;
}

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutPass {
    return vertex_out(in, ii);
}

@vertex
fn vs_mesh_skinned(in: VsInSkin, @builtin(instance_index) ii: u32) -> VsOutPass {
    let oi = cull[ii];
    let object = instances[oi];
    let skin = skin_matrix(u32(object.info.y), in.joints, in.weights);
    let pos = (skin * vec4f(in.pos, 1.0)).xyz;
    let nrm = (skin * vec4f(in.normal, 0.0)).xyz;
    let world = object.model * vec4f(pos, 1.0);
    var out: VsOutPass;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(nrm, 0.0)).xyz);
    out.uv = in.uv;
    out.color = in.color;
    out.obj = oi;
    return out;
}

struct PassOut {
    @location(0) color0: vec4f,
};

@fragment
fn fs_material_pass(in: VsOutPass) -> PassOut {
    let object = instances[in.obj];
    let layer = i32(object.info.w + 0.5);
    let tex = textureSample(material_tex, material_sampler, in.uv, layer);
    var out: PassOut;
    out.color0 = vec4f(object.albedo.rgb * tex.rgb * in.color.rgb, 1.0);
    return out;
}
