// Refit a CPU-built triangle hierarchy on the GPU. Each workgroup owns
// one BLAS; storage barriers separate the child and parent levels.
@group(0) @binding(0) var<storage, read_write> arena: array<vec4f>;
@group(0) @binding(1) var<storage, read> jobs: array<vec4u>;

@compute @workgroup_size(64)
fn refit_blas(@builtin(workgroup_id) group: vec3u,
              @builtin(local_invocation_index) lane: u32,
              @builtin(num_workgroups) grid: vec3u) {
    let index=group.x+group.y*grid.x;
    if (index >= arrayLength(&jobs)) { return; }
    let job=jobs[index];
    let base=job.x;
    let root=job.y;
    let count=job.z;
    // The host validates depth <= 30. A fixed loop gives every invocation
    // identical barrier control flow, even with divergent node types.
    for (var level=31u; level>0u; level-=1u) {
        for (var i=lane; i<count; i+=64u) {
            let node=base+root+i*3u;
            let info=bitcast<vec4u>(arena[node+2u]);
            if (info.w!=level-1u) { continue; }
            var lo=vec3f(3.402823e38);
            var hi=vec3f(-3.402823e38);
            var min_id=0xffffffffu;
            var max_id=0u;
            if (info.x==0u) {
                let left=node+3u;
                let right=base+bitcast<u32>(arena[left].w);
                lo=min(arena[left].xyz,arena[right].xyz);
                hi=max(arena[left+1u].xyz,arena[right+1u].xyz);
                let a=bitcast<vec4u>(arena[left+2u]);
                let b=bitcast<vec4u>(arena[right+2u]);
                min_id=min(a.y,b.y);
                max_id=max(a.z,b.z);
            } else {
                let first=base+bitcast<u32>(arena[node+1u].w);
                for (var j=0u;j<info.x;j+=1u) {
                    let tri=bitcast<vec4u>(arena[first+j]);
                    min_id=min(min_id,tri.w);
                    max_id=max(max_id,tri.w);
                    for (var k=0u;k<3u;k+=1u) {
                        let p=arena[base+tri[k]].xyz;
                        lo=min(lo,p);
                        hi=max(hi,p);
                    }
                }
            }
            arena[node]=vec4f(lo,arena[node].w);
            arena[node+1u]=vec4f(hi,arena[node+1u].w);
            arena[node+2u]=bitcast<vec4f>(vec4u(info.x,min_id,max_id,info.w));
        }
        storageBarrier();
    }
}

@group(0) @binding(2) var<storage, read> skin_data: array<vec4u>;

fn skin_joint(base:u32,index:u32)->mat4x4f {
    let i=base+index*4u;
    return mat4x4f(bitcast<vec4f>(skin_data[i]),bitcast<vec4f>(skin_data[i+1u]),bitcast<vec4f>(skin_data[i+2u]),bitcast<vec4f>(skin_data[i+3u]));
}

@compute @workgroup_size(64)
fn skin_vertices(@builtin(workgroup_id) group:vec3u,
                 @builtin(local_invocation_index) lane:u32,
                 @builtin(num_workgroups) grid:vec3u) {
    let job=jobs[0];
    let header=skin_data[job.w];
    let palette=header.x;
    let v=(group.x+group.y*grid.x)*64u+lane;
    if (v<job.z) {
        let dst=job.x+job.y+v*4u;
        var p=arena[dst];
        var n=arena[dst+1u];
        var t=arena[dst+2u];
        if (header.y!=0u) {
            let row=skin_data[header.y+v];
            var dp=vec3f(0.0);
            var dn=vec3f(0.0);
            var dt=vec3f(0.0);
            for (var k=0u;k<row.y;k+=1u) {
                let entry=bitcast<vec4f>(skin_data[row.x+2u*k]);
                let channel=skin_data[row.x+2u*k+1u].x;
                let delta=entry.xyz*entry.w;
                switch channel {
                    case 0u: { dp+=delta; }
                    case 1u: { dn+=delta; }
                    case 2u: { dt+=delta; }
                    default: {}
                }
            }
            p=vec4f(p.xyz+dp,p.w);
            n=vec4f(n.xyz+dn,n.w);
            t=vec4f(t.xyz+dt,t.w);
        }
        if (palette!=0u) {
            let j=skin_data[job.w+1u+v*2u];
            let w=bitcast<vec4f>(skin_data[job.w+2u+v*2u]);
            let m=skin_joint(palette,j.x)*w.x+skin_joint(palette,j.y)*w.y+
                  skin_joint(palette,j.z)*w.z+skin_joint(palette,j.w)*w.w;
            p=vec4f((m*vec4f(p.xyz,1.0)).xyz,p.w);
            n=vec4f((m*vec4f(n.xyz,0.0)).xyz,n.w);
            t=vec4f((m*vec4f(t.xyz,0.0)).xyz,t.w);
        }
        arena[dst]=p;
        arena[dst+1u]=n;
        arena[dst+2u]=t;
    }
}


// Current-frame conservative bounds for Two-Phase occlusion.
// The job is [arena base, BLAS root, raster instance index, reserved].
// BLAS root bounds already include GPU morph/skin/vertex-displacement/tessellation.
struct OcclusionObject {
    model: mat4x4f,
    normal_mat: mat4x4f,
    prev_model: mat4x4f,
    albedo: vec4f,
    params: vec4f,
    params2: vec4f,
    bounds: vec4f,
    info: vec4f,
    params3: vec4f,
    params4: vec4f,
    params5: vec4f,
    params6: vec4f,
}
@group(0) @binding(3) var<storage, read_write> occlusion_instances: array<OcclusionObject>;

fn valid_bound3(v: vec3f) -> bool {
    return all(v == v) && all(abs(v) < vec3f(1.0e30));
}

@compute @workgroup_size(64)
fn write_occlusion_bounds(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= arrayLength(&jobs)) { return; }
    let job = jobs[gid.x];
    if (job.z >= arrayLength(&occlusion_instances)) { return; }

    let lo = arena[job.x + job.y].xyz;
    let hi = arena[job.x + job.y + 1u].xyz;
    if (!valid_bound3(lo) || !valid_bound3(hi) || any(lo > hi)) {
        // Finite huge sphere = fail open in both frustum and Hi-Z tests.
        occlusion_instances[job.z].bounds = vec4f(0.0, 0.0, 0.0, 1.0e20);
        return;
    }

    let object = occlusion_instances[job.z];
    let local_center = (lo + hi) * 0.5;
    let local_extent = (hi - lo) * 0.5;
    let world_center = (object.model * vec4f(local_center, 1.0)).xyz;
    let world_extent =
        abs(object.model[0].xyz) * local_extent.x +
        abs(object.model[1].xyz) * local_extent.y +
        abs(object.model[2].xyz) * local_extent.z;
    // Sphere encloses the exact affine world AABB. Small pad covers FP drift.
    let radius = length(world_extent) * 1.0001;
    if (!valid_bound3(world_center) || !valid_bound3(world_extent) ||
        radius != radius || radius < 0.0 || radius >= 1.0e30) {
        occlusion_instances[job.z].bounds = vec4f(0.0, 0.0, 0.0, 1.0e20);
        return;
    }
    occlusion_instances[job.z].bounds = vec4f(world_center, radius);
}
