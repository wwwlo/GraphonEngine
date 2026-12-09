// One invocation per render vertex. Incident-face CSR avoids global float
// atomics and supports arbitrary topology / UV seams with deterministic writes.
struct Parameters {
    vertex_count: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};
@group(0) @binding(0) var<uniform> params: Parameters;
@group(0) @binding(1) var<storage, read> positions: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> faces: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> texcoords: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read> offsets: array<u32>;
@group(0) @binding(5) var<storage, read> incident_faces: array<u32>;
@group(0) @binding(6) var<storage, read_write> normals: array<vec4<f32>>;
@group(0) @binding(7) var<storage, read_write> tangents: array<vec4<f32>>;

@compute @workgroup_size(64)
fn reconstruct_normals(@builtin(global_invocation_id) gid: vec3<u32>) {
    let v = gid.x;
    if v >= params.vertex_count { return; }
    var n = vec3<f32>(0.0);
    var tangent_sum = vec3<f32>(0.0);
    var bitangent_sum = vec3<f32>(0.0);
    for (var k = offsets[v]; k < offsets[v+1u]; k++) {
        let f = faces[incident_faces[k]];
        let a = positions[f.x].xyz;
        let b = positions[f.y].xyz;
        let c = positions[f.z].xyz;
        let e1 = b-a;
        let e2 = c-a;
        let area_normal = cross(e1, e2);
        let area = length(area_normal);
        if area <= 1e-10 { continue; }
        n += area_normal;
        let u0 = texcoords[f.x].xy;
        let u1 = texcoords[f.y].xy;
        let u2 = texcoords[f.z].xy;
        let du1 = u1-u0;
        let du2 = u2-u0;
        let det = du1.x*du2.y - du1.y*du2.x;
        if abs(det) > 1e-10 {
            let reciprocal = 1.0/det;
            tangent_sum += (e1*du2.y - e2*du1.y) * reciprocal * area;
            bitangent_sum += (e2*du1.x - e1*du2.x) * reciprocal * area;
        }
    }
    var normal = vec3<f32>(0.0, 1.0, 0.0);
    if dot(n,n) > 1e-18 { normal = normalize(n); }
    var tangent = tangent_sum - normal*dot(normal,tangent_sum);
    if dot(tangent,tangent) <= 1e-16 {
        let axis = select(vec3<f32>(1.0, 0.0, 0.0),
            vec3<f32>(0.0, 1.0, 0.0), abs(normal.y)<0.9);
        tangent = cross(axis, normal);
    }
    tangent = normalize(tangent);
    let handedness = select(1.0, -1.0,
        dot(cross(normal, tangent), bitangent_sum) < 0.0);
    normals[v] = vec4<f32>(normal, 0.0);
    tangents[v] = vec4<f32>(tangent, handedness);
}
