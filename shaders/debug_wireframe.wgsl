// Wireframe (этап 34d, режим 32 «Производительность»): те же инстансы, что
// у gbuffer-пасса, но LineList по edge-индексам меша (уникальные рёбра,
// см. mesh.rs::edge_indices). Пасс рисует в LightBuffer с тёмным clear,
// глубина read-only (скрытые линии за поверхностями не видны); свет-стадии
// скипнуты, композит показывает light_raw. Vertex — зеркало debug_override.

#import "common.wgsl"
#import "objects.wgsl"
#import "morph.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(1) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;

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

struct WireVertex {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) obj: u32,
};

@vertex
fn vs_wireframe(in: VsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> WireVertex {
    let oi = cull[ii];
    let object = instances[oi];
    var out: WireVertex;
    out.pos = frame.view_proj * (object.model * vec4f(morph_position(object,vi,in.pos,false), 1.0));
    out.obj = oi;
    return out;
}

@vertex
fn vs_wireframe_skinned(in: VsInSkin, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> WireVertex {
    let oi = cull[ii];
    let object = instances[oi];
    let base = u32(object.info.y);
    let skin = skin_matrix(base, in.joints, in.weights);
    let skinned = skin * vec4f(morph_position(object,vi,in.pos,false), 1.0);
    var out: WireVertex;
    out.pos = frame.view_proj * (object.model * skinned);
    out.obj = oi;
    return out;
}

@fragment
fn fs_wireframe(in: WireVertex) -> @location(0) vec4f {
    // Цвет по инстансу: золотое сечение по кругу оттенков — соседние
    // объекты гарантированно различимы.
    let h = fract(f32(in.obj) * 0.6180339887);
    return vec4f(fract(h), fract(h + 0.333), fract(h + 0.667), 1.0);
}
