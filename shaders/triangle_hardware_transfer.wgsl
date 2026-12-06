// Copy the actual posed/tessellated positions from the software RT arena.
@group(0) @binding(0) var<storage, read> arena: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> positions: array<vec4f>;
@group(0) @binding(2) var<uniform> job: vec4u;
@compute @workgroup_size(64)
fn copy_positions(@builtin(global_invocation_id) id: vec3u,
                  @builtin(num_workgroups) grid: vec3u) {
    let v=id.x+id.y*grid.x*64u;
    if(v>=job.z){return;}
    let position = arena[job.x+job.y+v*4u].xyz;
    // NaN coordinates mark Vulkan triangles inactive; UPDATE cannot change
    // active/inactive status. Keep malformed input finite in native RT.
    let exponent = bitcast<vec3u>(position) & vec3u(0x7f800000u);
    let finite = all(exponent != vec3u(0x7f800000u));
    positions[v] = vec4f(select(vec3f(0.0), position, finite), 1.0);
}
