// Stage V: GPU-only vertex packing for final-space solver positions.
// Existing raster passes all consume the canonical 64-byte mesh layout.
// Base attributes remain immutable; only per-object vertex streams change.
struct PackedVertex {
    position_normal_x: vec4<f32>,
    normal_yz_uv: vec4<f32>,
    tangent: vec4<f32>,
    color: vec4<f32>,
};
struct Config {
    vertex_count: u32,
    reset_history: u32,
    pad0: u32,
    pad1: u32,
};
@group(0) @binding(0) var<storage, read> rest_vertices: array<PackedVertex>;
@group(0) @binding(1) var<storage, read> final_current: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> render_history: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> final_normals: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read> final_tangents: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read_write> draw_vertices: array<PackedVertex>;
@group(0) @binding(6) var<storage, read_write> previous_vertices: array<vec4<f32>>;
@group(0) @binding(7) var<uniform> cfg: Config;
@group(0) @binding(8) var<storage, read> source_vertex: array<u32>;

@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) id: vec3<u32>,
           @builtin(num_workgroups) grid: vec3<u32>) {
    let v = id.x + id.y * grid.x * 64u;
    if (v >= cfg.vertex_count) { return; }
    var out = rest_vertices[source_vertex[v]];
    // Incoming positions are FINAL local-space positions (solver owns
    // skin/morph/displacement/tessellation composition); never add deltas twice.
    let p = final_current[v];
    let prev = select(render_history[v], p, cfg.reset_history != 0u);
    render_history[v] = p;
    out.position_normal_x = vec4<f32>(p.xyz, final_normals[v].x);
    out.normal_yz_uv = vec4<f32>(
        final_normals[v].y, final_normals[v].z,
        out.normal_yz_uv.z, out.normal_yz_uv.w
    );
    out.tangent = final_tangents[v];
    draw_vertices[v] = out;
    previous_vertices[v] = vec4<f32>(prev.xyz, 1.0);
}
