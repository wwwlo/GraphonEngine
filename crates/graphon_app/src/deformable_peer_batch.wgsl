// Multi-object peer geometry expansion: one workgroup row per object.
// Each source uses a disjoint range in the shared scene-domain buffers.
struct BuildInfo {
    face_offset: u32, face_count: u32, edge_offset: u32, edge_count: u32,
    owner_lo: u32, owner_hi: u32, _pad0: u32, _pad1: u32,
};
struct SceneTriangle { a: vec4<f32>, b: vec4<f32>, c: vec4<f32>, owner: vec4<u32> };
struct SceneEdge { a: vec4<f32>, b: vec4<f32>, owner: vec4<u32> };
@group(0) @binding(0) var<storage, read_write> scene_faces: array<SceneTriangle>;
@group(0) @binding(1) var<storage, read_write> scene_edges: array<SceneEdge>;
@group(1) @binding(0) var<uniform> info0: BuildInfo;
@group(1) @binding(1) var<storage, read> pos0: array<vec4<f32>>;
@group(1) @binding(2) var<storage, read> faces0: array<vec4<u32>>;
@group(1) @binding(3) var<storage, read> edges0: array<vec2<u32>>;
@group(2) @binding(0) var<uniform> info1: BuildInfo;
@group(2) @binding(1) var<storage, read> pos1: array<vec4<f32>>;
@group(2) @binding(2) var<storage, read> faces1: array<vec4<u32>>;
@group(2) @binding(3) var<storage, read> edges1: array<vec2<u32>>;
@group(3) @binding(0) var<uniform> info2: BuildInfo;
@group(3) @binding(1) var<storage, read> pos2: array<vec4<f32>>;
@group(3) @binding(2) var<storage, read> faces2: array<vec4<u32>>;
@group(3) @binding(3) var<storage, read> edges2: array<vec2<u32>>;
fn info(slot: u32) -> BuildInfo {
    switch slot { case 0u: { return info0; } case 1u: { return info1; } default: { return info2; } }
}
fn pos_count(slot: u32) -> u32 {
    switch slot { case 0u: { return arrayLength(&pos0); } case 1u: { return arrayLength(&pos1); } default: { return arrayLength(&pos2); } }
}
fn position(slot: u32, i: u32) -> vec4<f32> {
    switch slot { case 0u: { return pos0[i]; } case 1u: { return pos1[i]; } default: { return pos2[i]; } }
}
fn face(slot: u32, i: u32) -> vec4<u32> {
    switch slot { case 0u: { return faces0[i]; } case 1u: { return faces1[i]; } default: { return faces2[i]; } }
}
fn edge(slot: u32, i: u32) -> vec2<u32> {
    switch slot { case 0u: { return edges0[i]; } case 1u: { return edges1[i]; } default: { return edges2[i]; } }
}
@compute @workgroup_size(64)
fn expand_peer_batch(@builtin(global_invocation_id) gid: vec3<u32>) {
    let slot = gid.y;
    let id = gid.x;
    let b = info(slot);
    let count = pos_count(slot);
    let owner = vec4<u32>(b.owner_lo, b.owner_hi, 0u, 0u);
    if (id < b.face_count) {
        let f = face(slot, id);
        if (f.w == 0u && all(f.xyz < vec3<u32>(count))) {
            scene_faces[b.face_offset + id] = SceneTriangle(position(slot,f.x), position(slot,f.y), position(slot,f.z), owner + vec4<u32>(0u,0u,1u,0u));
        } else {
            scene_faces[b.face_offset + id] = SceneTriangle(vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0), owner);
        }
    }
    if (id < b.edge_count) {
        let e = edge(slot, id);
        if (all(e < vec2<u32>(count))) {
            scene_edges[b.edge_offset + id] = SceneEdge(position(slot,e.x), position(slot,e.y), owner + vec4<u32>(0u,0u,1u,0u));
        } else {
            scene_edges[b.edge_offset + id] = SceneEdge(vec4<f32>(0.0), vec4<f32>(0.0), owner);
        }
    }
}
