// Independent oblique WebGPU frustum, stable stream compaction and indexed-indirect args.
// The three dispatches share scratch only within this capture. No viewport Hi-Z or visibility bits.
struct Work { header: vec4u, jobs: array<Job> }
struct Job {
    source: u32, count: u32, destination: u32, first_index: u32,
    indices: u32, flags: u32, first_chunk: u32, chunks: u32,
}
struct Indirect { indices: u32, count: u32, first: u32, base_vertex: i32, first_instance: u32 }
@group(0) @binding(0) var<uniform> vp: mat4x4f;
@group(0) @binding(1) var<storage, read> objects: array<Object>;
@group(0) @binding(2) var<storage, read> source_words: array<u32>;
@group(0) @binding(3) var<storage, read> base_words: array<u32>;
@group(0) @binding(4) var<storage, read> work: Work;
@group(0) @binding(5) var<storage, read_write> masks: array<vec4u>;
@group(0) @binding(6) var<storage, read_write> visible_ids: array<u32>;
@group(0) @binding(7) var<storage, read_write> draws: array<Indirect>;
var<workgroup> bits: array<atomic<u32>, 2>;

fn chunk_job(chunk: u32) -> Job {
    var lo = 0u; var hi = work.header.x;
    while lo + 1u < hi {
        let mid = lo + (hi-lo)/2u;
        if work.jobs[mid].first_chunk <= chunk { lo = mid; } else { hi = mid; }
    }
    return work.jobs[lo];
}
fn member(j: Job, offset: u32) -> u32 {
    if (j.flags & 1u) != 0u { return base_words[j.source+offset]; }
    return source_words[j.source+offset];
}
fn keep(j: Job, id: u32) -> bool {
    // GPU-generated slots and uncertified deformation do not have a trusted CPU eligibility row.
    if (j.flags & 2u) == 0u || id >= work.header.y { return true; }
    if source_words[work.header.z + id] == 0u { return true; }
    let b = objects[id].bounds;
    if !(all(abs(b) < vec4f(1e29)) && b.w >= 0.0) { return true; }
    let r0=vec4f(vp[0].x,vp[1].x,vp[2].x,vp[3].x);
    let r1=vec4f(vp[0].y,vp[1].y,vp[2].y,vp[3].y);
    let r2=vec4f(vp[0].z,vp[1].z,vp[2].z,vp[3].z);
    let r3=vec4f(vp[0].w,vp[1].w,vp[2].w,vp[3].w);
    let planes=array<vec4f,6>(r3+r0,r3-r0,r3+r1,r3-r1,r2,r3-r2);
    for (var k=0u;k<6u;k++) {
        let p=planes[k]; let extent=b.w*length(p.xyz);
        // Includes cancellation at large world coordinates and grazing boundaries.
        let error=1e-5*(1.0+dot(abs(p.xyz),abs(b.xyz))+abs(p.w)+extent);
        if dot(p.xyz,b.xyz)+p.w < -extent-error { return false; }
    }
    return true;
}
@compute @workgroup_size(64)
fn classify(@builtin(workgroup_id) g:vec3u,@builtin(local_invocation_index) lane:u32) {
    if lane < 2u { atomicStore(&bits[lane],0u); } workgroupBarrier();
    let j=chunk_job(g.x); let i=(g.x-j.first_chunk)*64u+lane;
    if i<j.count && keep(j,member(j,i)) { atomicOr(&bits[lane>>5u],1u<<(lane&31u)); }
    workgroupBarrier();
    if lane==0u {
        let a=atomicLoad(&bits[0]); let b=atomicLoad(&bits[1]);
        masks[g.x]=vec4u(a,b,countOneBits(a)+countOneBits(b),0u);
    }
}
@compute @workgroup_size(64)
fn prefix(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= work.header.x { return; }
    let j=work.jobs[id.x]; var n=0u;
    for (var c=j.first_chunk;c<j.first_chunk+j.chunks;c++) {
        masks[c].w=n;
        n+=masks[c].z;
    }
    // Dynamic binding offsets select lists; no INDIRECT_FIRST_INSTANCE capability required.
    draws[id.x]=Indirect(j.indices,n,j.first_index,0,0u);
}
@compute @workgroup_size(64)
fn compact(@builtin(workgroup_id) g:vec3u,@builtin(local_invocation_index) lane:u32) {
    let m=masks[g.x]; let mask=select(m.x,m.y,lane>=32u); let bit=1u<<(lane&31u);
    if (mask & bit)==0u { return; }
    let j=chunk_job(g.x); let i=(g.x-j.first_chunk)*64u+lane;
    let rank=countOneBits(mask & (bit-1u))+select(0u,countOneBits(m.x),lane>=32u);
    visible_ids[j.destination+m.w+rank]=member(j,i);
}
