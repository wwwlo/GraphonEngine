// Raster vertex format: position, normal, UV, tangent, color (16 floats).
// RT arena: position/u, normal/v, tangent, color (four vec4 slots).
@group(0) @binding(0) var<storage, read> source: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> arena: array<vec4f>;
@group(0) @binding(2) var<uniform> job: vec4u;

@compute @workgroup_size(64)
fn copy_vertices(@builtin(global_invocation_id) id: vec3u,
                 @builtin(num_workgroups) grid: vec3u) {
    let v=id.x+id.y*grid.x*64u;
    if(v>=job.z){return;}
    let src=v*4u;
    let dst=job.x+job.y+src;
    let a=source[src];
    let b=source[src+1u];
    arena[dst]=vec4f(a.xyz,b.z);
    arena[dst+1u]=vec4f(a.w,b.xy,b.w);
    arena[dst+2u]=source[src+2u];
    arena[dst+3u]=source[src+3u];
}
