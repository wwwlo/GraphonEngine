// Collapse binary levels into BVH4/BVH8 frontiers, retaining leaf payload
// and primitive IDs. One lane owns four map entries (no partial vec4 races).
struct WideParams { tree: vec4u, output: vec4u }
@group(0) @binding(0) var<storage, read_write> arena: array<vec4f>;
@group(0) @binding(1) var<uniform> params: WideParams;
@group(0) @binding(2) var<storage, read_write> cursor: atomic<u32>;

const END: u32 = 0xffffffffu;
fn valid_node(ptr:u32)->bool {
    return ptr>=params.tree.y && (ptr-params.tree.y)%3u==0u
        && (ptr-params.tree.y)/3u<params.tree.z;
}
fn leaf(ptr:u32)->bool {
    return bitcast<u32>(arena[params.tree.x+ptr+2u].x)!=0u;
}
fn pack_xyz(v:vec3u)->u32 {return v.x|(v.y<<8u)|(v.z<<16u);}

// Return a record pointer or zero for exact binary fallback. Bounds are
// quantized relative to the full-precision source parent. An extra cell
// on each side and a decoder FP error pad ensure conservative bounds.
fn convert_node(ptr:u32)->u32 {
    let base=params.tree.x;
    if leaf(ptr) {return 0u;}
    let depth=bitcast<u32>(arena[base+ptr+2u].w);
    let levels=select(2u,3u,params.tree.w==8u);
    if depth%levels!=0u {return 0u;}
    let lo=arena[base+ptr].xyz;
    let hi=arena[base+ptr+1u].xyz;
    let span=hi-lo;
    if !all(abs(lo)<vec3f(1e30)) || !all(abs(hi)<vec3f(1e30))
        || !all(span>=vec3f(0.0)) {return 0u;}
    var frontier:array<u32,8>;
    frontier[0]=ptr;
    var count=1u;
    for(var level=0u;level<levels;level+=1u) {
        var next:array<u32,8>;
        var n=0u;
        for(var i=0u;i<count;i+=1u) {
            let child=frontier[i];
            if leaf(child) {
                next[n]=child;n+=1u;
            } else {
                let left=child+3u;
                if !valid_node(left) {return 0u;}
                let right=bitcast<u32>(arena[base+left].w);
                if right<=left || !valid_node(right) {return 0u;}
                next[n]=left;next[n+1u]=right;n+=2u;
            }
        }
        frontier=next;count=n;
    }
    if count<2u || count>params.tree.w {return 0u;}
    var record:array<vec4u,7>;
    for(var i=0u;i<7u;i+=1u) {record[i]=vec4u(0u);}
    record[0].x=count;
    // Very small spans are encoded as the complete parent interval.
    let safe_span=max(span,vec3f(1e-20));
    for(var i=0u;i<count;i+=1u) {
        let child=frontier[i];
        let child_lo=arena[base+child].xyz;
        let child_hi=arena[base+child+1u].xyz;
        if !all(child_lo>=lo) || !all(child_hi<=hi) || !all(child_hi>=child_lo) {
            return 0u;
        }
        let a=clamp(floor((child_lo-lo)/safe_span*255.0)-1.0,vec3f(0.0),vec3f(255.0));
        let b=clamp(ceil((child_hi-lo)/safe_span*255.0)+1.0,vec3f(0.0),vec3f(255.0));
        let qlo=vec3u(select(a,vec3f(0.0),span<=vec3f(1e-20)));
        let qhi=vec3u(select(b,vec3f(255.0),span<=vec3f(1e-20)));
        let word=1u+i*3u;
        record[word/4u][word%4u]=child;
        record[(word+1u)/4u][(word+1u)%4u]=pack_xyz(qlo);
        record[(word+2u)/4u][(word+2u)%4u]=pack_xyz(qhi);
    }
    let slots=(1u+3u*count+3u)/4u;
    let offset=atomicAdd(&cursor,slots);
    if offset>params.tree.z-1u || slots>params.tree.z-1u-offset {return 0u;}
    let dst=params.output.y+offset;
    for(var i=0u;i<slots;i+=1u) {arena[base+dst+i]=bitcast<vec4f>(record[i]);}
    return dst;
}

@compute @workgroup_size(64)
fn convert_wide(@builtin(global_invocation_id) id:vec3u,
                @builtin(num_workgroups) grid:vec3u) {
    let index=(id.x+id.y*grid.x*64u)*4u;
    if index>=params.tree.z {return;}
    var map=vec4u(0u);
    for(var lane=0u;lane<4u;lane+=1u) {
        if index+lane<params.tree.z {
            map[lane]=convert_node(params.tree.y+(index+lane)*3u);
        }
    }
    arena[params.tree.x+params.output.x+index/4u]=bitcast<vec4f>(map);
}
