// Pack cage output into GraphonEngine's 64-byte mesh::vertex_layout ABI:
// pos.xyz | normal.xyz | uv.xy | tangent.xyzw | color.rgba.
// vec4 blocks deliberately cross the position/normal boundary to preserve
// the exact 12/24/32/48 byte vertex attribute offsets.
struct Parameters {
    vertex_count: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};
struct PackedVertex {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    d: vec4<f32>,
};
@group(0) @binding(0) var<uniform> params: Parameters;
@group(0) @binding(1) var<storage, read> positions: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> normals: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> tangents: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read> texcoords: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read> colors: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> packed: array<PackedVertex>;

@compute @workgroup_size(64)
fn pack_cage_render(@builtin(global_invocation_id) gid: vec3<u32>) {
    let v=gid.x;
    if v>=params.vertex_count { return; }
    let p=positions[v];
    let n=normals[v];
    let uv=texcoords[v];
    packed[v].a=vec4<f32>(p.xyz,n.x);
    packed[v].b=vec4<f32>(n.y,n.z,uv.x,uv.y);
    packed[v].c=tangents[v];
    packed[v].d=colors[v];
}
