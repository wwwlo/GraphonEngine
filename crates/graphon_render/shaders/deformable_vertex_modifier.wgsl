// GPU post-solver vertex composition shared by raster, shadows, motion and RT.
// The user modifier runs ONCE per rendered vertex; it never runs again in
// the raster shader when object.params5.z marks a final-local deformable.
//%GRAPHON_MODIFIER_COMPUTE_V1
// %GRAPHON_VERTEX_MODULES%

struct GraphonPackedVertex {
    position_normal_x: vec4f,
    normal_yz_uv: vec4f,
    tangent: vec4f,
    color: vec4f,
};
struct GraphonModifierMatrices {
    current_view_proj: mat4x4f,
    previous_view_proj: mat4x4f,
    current_model: mat4x4f,
    previous_model: mat4x4f,
};
struct GraphonModifierConfig {
    counts: vec4u,  // vertex_count, reset_history, topology, instance index
    metadata: vec4f, // current time, render frame, reserved, reserved
    material_params: vec4f,
};
struct GraphonModifierInput { uv: vec2f, };
struct GraphonModifierFrame {
    view_proj: mat4x4f,
    prev_view_proj: mat4x4f,
    params: vec4f,
    shadows: vec4f,
};
struct GraphonModifierObject {
    model: mat4x4f,
    prev_model: mat4x4f,
    params: vec4f,
};
@group(0) @binding(0) var<storage, read_write> graphon_draw: array<GraphonPackedVertex>;
@group(0) @binding(1) var<storage, read_write> graphon_history: array<vec4f>;
@group(0) @binding(2) var<storage, read_write> graphon_previous: array<vec4f>;
@group(0) @binding(3) var<uniform> graphon_matrices: GraphonModifierMatrices;
@group(0) @binding(4) var<uniform> graphon_modifier_cfg: GraphonModifierConfig;
@group(0) @binding(5) var<storage, read_write> graphon_normals_history: array<vec4f>;
@group(0) @binding(6) var<storage, read_write> graphon_tangents_history: array<vec4f>;

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) id: vec3u,
           @builtin(num_workgroups) grid: vec3u) {
    let vi = id.x + id.y * grid.x * 64u;
    if (vi >= graphon_modifier_cfg.counts.x) { return; }
    var packed = graphon_draw[vi];
    let in = GraphonModifierInput(packed.normal_yz_uv.zw);
    let frame = GraphonModifierFrame(
        graphon_matrices.current_view_proj,
        graphon_matrices.previous_view_proj,
        vec4f(graphon_modifier_cfg.metadata.x, 0.0, 0.0, 0.0),
        vec4f(0.0, graphon_modifier_cfg.metadata.y, 0.0, 0.0)
    );
    let object = GraphonModifierObject(
        graphon_matrices.current_model,
        graphon_matrices.previous_model,
        graphon_modifier_cfg.material_params
    );
    let oi = graphon_modifier_cfg.counts.w;
    var vs_pos = packed.position_normal_x.xyz;
    var vs_nrm = vec3f(packed.position_normal_x.w, packed.normal_yz_uv.xy);
    var vs_tan = packed.tangent.xyz;
    let graphon_tangent_sign = packed.tangent.w;
    let reset = graphon_modifier_cfg.counts.y != 0u;
    let previous_final = graphon_previous[vi].xyz;
    var vs_prev_pos = select(previous_final, vs_pos, reset);
    var vs_prev_nrm = select(graphon_normals_history[vi].xyz, vs_nrm, reset);
    var vs_prev_tan = select(graphon_tangents_history[vi].xyz, vs_tan, reset);
    var graphon_history_valid = select(1u, 0u, reset);
    let graphon_topology_generation = graphon_modifier_cfg.counts.z;
    let graphon_previous_topology_generation = graphon_topology_generation;
    let graphon_tear_side = vi;
    let graphon_previous_tear_side = graphon_tear_side;

    // %GRAPHON_VERTEX_EVALUATE%

    packed.position_normal_x = vec4f(vs_pos, vs_nrm.x);
    packed.normal_yz_uv = vec4f(vs_nrm.yz, packed.normal_yz_uv.zw);
    packed.tangent = vec4f(vs_tan, graphon_tangent_sign);
    graphon_draw[vi] = packed;
    // The true previous position is the previously rendered post-modifier
    // vertex, NOT a second evaluation with the current shader parameters.
    // On reset/disocclusion the overlay must emit zero deformation velocity.
    graphon_previous[vi] = vec4f(
        select(previous_final, vs_pos, graphon_history_valid == 0u), 1.0
    );
    graphon_history[vi] = vec4f(vs_pos, 1.0);
    graphon_normals_history[vi] = vec4f(vs_nrm, 0.0);
    graphon_tangents_history[vi] = vec4f(vs_tan, graphon_tangent_sign);
}
