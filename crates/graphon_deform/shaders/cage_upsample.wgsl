// GPU render upsample from persistent low-resolution simulation positions.
// The fourth cage vertex is used for tetrahedra; surface bindings carry a
// rotating tangent-space offset to preserve visual thickness.
struct Parameters {
    vertex_count: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};
struct Binding {
    indices: vec4<u32>,
    weights: vec4<f32>,
    offset: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: Parameters;
@group(0) @binding(1) var<storage, read> sim_current: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> sim_previous: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> cage: array<Binding>;
@group(0) @binding(4) var<storage, read_write> render_current: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> render_previous: array<vec4<f32>>;

fn sample_cage(binding: Binding, a: vec3<f32>, b: vec3<f32>,
               c: vec3<f32>, d: vec3<f32>) -> vec3<f32> {
    var p = binding.weights.x*a + binding.weights.y*b
          + binding.weights.z*c + binding.weights.w*d;
    if binding.offset.w < 0.5 {
        var t = vec3<f32>(1.0, 0.0, 0.0);
        let edge = b-a;
        if dot(edge, edge) > 1e-16 {
            t = normalize(edge);
        }
        let area = cross(edge, c-a);
        var normal = vec3<f32>(0.0, 1.0, 0.0);
        if dot(area, area) > 1e-20 {
            normal = normalize(area);
        } else {
            // A collapsed triangle must not poison the render frame with NaNs.
            let fallback = select(vec3<f32>(0.0, 0.0, 1.0),
                vec3<f32>(0.0, 1.0, 0.0), abs(t.y) < 0.9);
            normal = normalize(cross(t, fallback));
        }
        let bitangent = cross(normal, t);
        p += t*binding.offset.x + bitangent*binding.offset.y
           + normal*binding.offset.z;
    }
    return p;
}

@compute @workgroup_size(64)
fn upsample_cage(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if i >= params.vertex_count { return; }
    let b = cage[i];
    let c = sample_cage(
        b, sim_current[b.indices.x].xyz, sim_current[b.indices.y].xyz,
        sim_current[b.indices.z].xyz, sim_current[b.indices.w].xyz);
    let p = sample_cage(
        b, sim_previous[b.indices.x].xyz, sim_previous[b.indices.y].xyz,
        sim_previous[b.indices.z].xyz, sim_previous[b.indices.w].xyz);
    render_current[i] = vec4<f32>(c, 1.0);
    render_previous[i] = vec4<f32>(p, 1.0);
}
