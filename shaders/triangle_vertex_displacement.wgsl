// Same VertexOutput block as vs_mesh / vs_mesh_skinned. Input arena is
// already morphed and skinned. UV/color/handedness remain unchanged.
@group(0) @binding(30) var<storage, read_write> rt_vertex_arena: array<vec4f>;
@group(0) @binding(31) var<uniform> rt_vertex_job: vec4u;

// Independent of the raster host's VsIn layout (Glass omits tangent/color).
struct RtVertexInput {
    pos: vec3f,
    normal: vec3f,
    uv: vec2f,
    tangent: vec4f,
    color: vec4f,
};

@compute @workgroup_size(64)
fn cs_rt_vertex(@builtin(global_invocation_id) id: vec3u,
                @builtin(num_workgroups) grid: vec3u) {
    let v = id.x + id.y * grid.x * 64u;
    if v >= rt_vertex_job.z { return; }
    let slot = rt_vertex_job.x + v * 4u;
    let oi = rt_vertex_job.y;
    let object = instances[oi];
    let p = rt_vertex_arena[slot];
    let n = rt_vertex_arena[slot + 1u];
    let t = rt_vertex_arena[slot + 2u];
    let color = rt_vertex_arena[slot + 3u];
    let in = RtVertexInput(p.xyz, n.xyz, vec2f(p.w, n.w), t, color);
    var vs_pos = p.xyz;
    var vs_nrm = n.xyz;
    var vs_tan = t.xyz;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    // The RT arena receives the same Shader Graph -> raw WGSL ordering as
    // G-Buffer/Forward/Shadow. Previous-frame data is unavailable for this
    // static mesh writer, so history must remain explicitly invalid.
    var vs_prev_pos = vs_pos;
    var vs_prev_nrm = vs_nrm;
    var vs_prev_tan = vs_tan;
    let graphon_tangent_sign = t.w;
    var graphon_history_valid = 0u;
    let graphon_topology_generation = 0u;
    let graphon_previous_topology_generation = 0u;
    let graphon_tear_side = 0u;
    let graphon_previous_tear_side = 0u;
    let vi = v;
    // %GRAPHON_VERTEX_EVALUATE%
    // Never publish NaN/Inf bounds to either acceleration structure.
    if all(abs(vs_pos) <= vec3f(3.0e37)) {
        rt_vertex_arena[slot] = vec4f(vs_pos, p.w);
    }
    if all(abs(vs_nrm) <= vec3f(3.0e37)) {
        rt_vertex_arena[slot + 1u] = vec4f(vs_nrm, n.w);
    }
    if all(abs(vs_tan) <= vec3f(3.0e37)) {
        rt_vertex_arena[slot + 2u] = vec4f(vs_tan, t.w);
    }
}
