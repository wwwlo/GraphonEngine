// GPU Morton ordering and radix topology for a preallocated BLAS arena.
// Small jobs use bitonic compare/swap. Larger jobs use stable parallel
// radix histograms, prefix sums and compact-key scatter.
// Bounds are used by TLAS records; BLAS records keep their primitive payload.
struct Record { key: vec2u, tri: vec4u, lo: vec4f, hi: vec4f }
const TLAS_BUILD: u32 = 0xffffffffu;
struct Params { scene: vec4u, stage: vec4u, build_info: vec4u }
@group(0) @binding(0) var<storage, read_write> arena: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> records: array<Record>;
@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var<storage, read_write> indirect_args: array<u32>;

var<workgroup> quality_sum: array<f32,64>;
fn node_area(lo:vec3f,hi:vec3f)->f32 {
    let e=max(hi-lo,vec3f(0.0));
    return 2.0*(e.x*e.y+e.x*e.z+e.y*e.z);
}
fn quality_cost(lane:u32)->f32 {
    let root=params.scene.x+params.scene.y;
    var cost=0.0;
    let root_area=max(node_area(arena[root].xyz,arena[root+1u].xyz),1e-20);
    for(var i=lane;i<params.build_info.x;i+=64u) {
        let n=root+i*3u;
        cost+=node_area(arena[n].xyz,arena[n+1u].xyz)/root_area;
    }
    quality_sum[lane]=cost;
    workgroupBarrier();
    for(var step=32u;step>0u;step/=2u) {
        if lane<step {quality_sum[lane]+=quality_sum[lane+step];}
        workgroupBarrier();
    }
    return quality_sum[0];
}
fn write_dispatch(offset:u32,count:u32,enabled:bool) {
    let x=min(count,params.build_info.w);
    indirect_args[offset]=select(0u,x,enabled);
    indirect_args[offset+1u]=(count+x-1u)/x;
    indirect_args[offset+2u]=1u;
}
// Only the GPU decides whether a refitted tree needs a new Morton build.
@compute @workgroup_size(64)
fn schedule_build(@builtin(local_invocation_index) lane:u32) {
    var cost=0.0;
    if params.build_info.z==0u && params.build_info.y!=0xffffffffu {cost=quality_cost(lane);}
    if lane==0u {
        var rebuild=params.build_info.z!=0u;
        if !rebuild && params.build_info.y!=0xffffffffu {
            let slot=params.scene.x+params.build_info.y;
            let previous=arena[slot];
            let count=previous.y+1.0;
            rebuild=previous.z<0.5 || !(cost<=max(previous.x*1.5,1e-20)) || count>=64.0;
            arena[slot]=vec4f(previous.x,count,previous.z,0.0);
        }
        write_dispatch(0u,(params.stage.x+63u)/64u,rebuild);
        write_dispatch(3u,(params.build_info.x+63u)/64u,rebuild);
        write_dispatch(6u,1u,rebuild);
        write_dispatch(9u,16u,rebuild);
    }
}
@compute @workgroup_size(64)
fn save_quality(@builtin(local_invocation_index) lane:u32) {
    if params.build_info.y==0xffffffffu {return;}
    let cost=quality_cost(lane);
    if lane==0u {arena[params.scene.x+params.build_info.y]=vec4f(cost,0.0,1.0,0.0);}
}

fn spread(v: u32) -> u32 {
    var x=v & 1023u;
    x=(x | (x<<16u)) & 0x030000ffu;
    x=(x | (x<<8u)) & 0x0300f00fu;
    x=(x | (x<<4u)) & 0x030c30c3u;
    return (x | (x<<2u)) & 0x09249249u;
}
fn linear_id(id: vec3u, grid: vec3u) -> u32 {
    return id.x+id.y*grid.x*64u;
}
// Sections share the BLAS. Prune disjoint primitive-ID intervals and
// consume fully covered subtrees, scanning only partially covered leaves.
struct Bounds { lo: vec3f, hi: vec3f }
fn section_bounds(base:u32, root:u32, first:u32, end:u32)->Bounds {
    var lo=vec3f(3.402823e38);
    var hi=vec3f(-3.402823e38);
    var ptr=root;
    loop {
        if ptr==0xffffffffu {break;}
        let node=base+ptr;
        let info=bitcast<vec4u>(arena[node+2u]);
        let escape=bitcast<u32>(arena[node].w);
        if info.z<first || info.y>=end {
            ptr=escape;
            continue;
        }
        if info.y>=first && info.z<end {
            lo=min(lo,arena[node].xyz);
            hi=max(hi,arena[node+1u].xyz);
            ptr=escape;
            continue;
        }
        if info.x==0u {
            ptr+=3u;
            continue;
        }
        let start=base+bitcast<u32>(arena[node+1u].w);
        for(var i=0u;i<info.x;i+=1u) {
            let tri=bitcast<vec4u>(arena[start+i]);
            if tri.w<first || tri.w>=end {continue;}
            for(var k=0u;k<3u;k+=1u) {
                let p=arena[base+tri[k]].xyz;
                lo=min(lo,p);
                hi=max(hi,p);
            }
        }
        ptr=escape;
    }
    // A validated nonempty section must have at least one primitive.
    // The full root is a conservative fallback if a source is malformed.
    if any(lo>hi) {return Bounds(arena[base+root].xyz,arena[base+root+1u].xyz);}
    return Bounds(lo,hi);
}
fn instance_bounds(base:u32, instance:u32, i:u32)->Bounds {
    let count=params.scene.w;
    let info=bitcast<u32>(arena[base+instance+4u].x);
    let range=bitcast<vec4u>(arena[base+instance+4u]);
    let bounds=section_bounds(base,info,range.y,range.z);
    let center=(bounds.lo+bounds.hi)*0.5;
    let extent=(bounds.hi-bounds.lo)*0.5;
    let transform=base+params.scene.y+(count*2u-1u)*3u+i*3u;
    let a=arena[transform];
    let b=arena[transform+1u];
    let c=arena[transform+2u];
    let p=vec3f(dot(a,vec4f(center,1.0)),dot(b,vec4f(center,1.0)),dot(c,vec4f(center,1.0)));
    let radius=vec3f(dot(abs(a.xyz),extent),dot(abs(b.xyz),extent),dot(abs(c.xyz),extent));
    let pad=(abs(p)+radius)*1e-6+vec3f(1e-6);
    return Bounds(p-radius-pad,p+radius+pad);
}
// Input triangles are still in their original (or previous Morton) order.
@compute @workgroup_size(64)
fn load_records(@builtin(global_invocation_id) id: vec3u,
                @builtin(num_workgroups) grid: vec3u) {
    let i=linear_id(id,grid);
    if i>=params.stage.x { return; }
    let base=params.scene.x;
    let count=params.scene.w;
    var record=Record(vec2u(0xffffffffu),vec4u(0u),vec4f(0.0),vec4f(0.0));
    if i>=count { records[i]=record; return; }
    if params.scene.z==TLAS_BUILD {
        // Read exact posed BLAS root bounds after GPU build/refit. Affine
        // transforms are supplied as three rows; section ranges prune the shared BLAS.
        let instance=params.stage.w+i*10u;
        let bounds=instance_bounds(base,instance,i);
        record.lo=vec4f(bounds.lo,0.0);
        record.hi=vec4f(bounds.hi,0.0);
        record.tri.w=instance;
    } else {
        record.tri=bitcast<vec4u>(arena[base+params.scene.z+i]);
        let a=arena[base+record.tri.x].xyz;
        let b=arena[base+record.tri.y].xyz;
        let c=arena[base+record.tri.z].xyz;
        record.lo=vec4f(min(a,min(b,c)),0.0);
        record.hi=vec4f(max(a,max(b,c)),0.0);
    }
    records[i]=record;
}

var<workgroup> bounds_lo: array<vec3f,64>;
var<workgroup> bounds_hi: array<vec3f,64>;
// The root bounds are reduced from actual input records, never CPU estimates.
@compute @workgroup_size(64)
fn reduce_bounds(@builtin(local_invocation_index) lane: u32) {
    var lo=vec3f(3.402823e38);
    var hi=vec3f(-3.402823e38);
    for(var i=lane;i<params.scene.w;i+=64u) {
        lo=min(lo,records[i].lo.xyz);
        hi=max(hi,records[i].hi.xyz);
    }
    bounds_lo[lane]=lo;
    bounds_hi[lane]=hi;
    workgroupBarrier();
    for(var step=32u;step>0u;step/=2u) {
        if lane<step {
            bounds_lo[lane]=min(bounds_lo[lane],bounds_lo[lane+step]);
            bounds_hi[lane]=max(bounds_hi[lane],bounds_hi[lane+step]);
        }
        workgroupBarrier();
    }
    if lane==0u {
        let root=params.scene.x+params.scene.y;
        arena[root]=vec4f(bounds_lo[0],0.0);
        arena[root+1u]=vec4f(bounds_hi[0],0.0);
    }
}

@compute @workgroup_size(64)
fn morton_keys(@builtin(global_invocation_id) id: vec3u,
               @builtin(num_workgroups) grid: vec3u) {
    let i=linear_id(id,grid);
    if i>=params.scene.w { return; }
    let root=params.scene.x+params.scene.y;
    var record=records[i];
    let center=(record.lo.xyz+record.hi.xyz)*0.5;
    let lo=arena[root].xyz;
    let extent=max(arena[root+1u].xyz-lo,vec3f(1e-20));
    let p=vec3u(clamp((center-lo)/extent,vec3f(0.0),vec3f(1.0))*1023.0);
    let code=spread(p.x)|(spread(p.y)<<1u)|(spread(p.z)<<2u);
    record.key=vec2u(code,record.tri.w);
    records[i]=record;
}
fn less(a: vec2u,b: vec2u) -> bool {
    return a.x<b.x || (a.x==b.x && a.y<b.y);
}
@compute @workgroup_size(64)
fn bitonic(@builtin(global_invocation_id) id: vec3u,
           @builtin(num_workgroups) grid: vec3u) {
    let i=linear_id(id,grid);
    if i>=params.stage.x { return; }
    let j=i^params.stage.z;
    if j<=i || j>=params.stage.x { return; }
    let a=records[i];
    let b=records[j];
    let ascending=(i & params.stage.y)==0u;
    if (ascending && less(b.key,a.key)) || (!ascending && less(a.key,b.key)) {
        records[i]=b;
        records[j]=a;
    }
}

// Stable LSD radix sorting of (Morton, primitive ID), carrying the original
// record index. Only compact keys move; the 64-byte bounds records stay put.
// Each digit has a block-major histogram stored in digit-major order.
@group(0) @binding(4) var<storage, read_write> radix: array<u32>;
const RADIX_BINS:u32=16u;
const RADIX_BLOCK:u32=64u;
fn radix_blocks()->u32 {return (params.scene.w+63u)/64u;}
fn histogram_base()->u32 {return params.scene.w*6u;}
fn hist_address(digit:u32,block:u32)->u32 {
    return histogram_base()+digit*(radix_blocks()+1u)+block;
}
fn radix_key(i:u32,side:u32)->vec3u {
    let p=(side*params.scene.w+i)*3u;
    return vec3u(radix[p],radix[p+1u],radix[p+2u]);
}
fn radix_write(i:u32,side:u32,key:vec3u) {
    let p=(side*params.scene.w+i)*3u;
    radix[p]=key.x;radix[p+1u]=key.y;radix[p+2u]=key.z;
}
fn radix_digit(key:vec3u)->u32 {
    let shift=params.stage.z;
    // LSD: all ID bits first, then all Morton bits.
    return (select(key.y,key.x,shift>=32u)>>(shift&31u))&15u;
}
fn radix_input(i:u32)->vec3u {
    if params.stage.z==0u {return vec3u(records[i].key,i);}
    return radix_key(i,params.stage.y);
}
fn sorted_record(i:u32)->Record {
    if params.stage.y==1u {return records[radix_key(i,0u).z];}
    return records[i];
}

var<workgroup> histogram:array<atomic<u32>,16>;
@compute @workgroup_size(64)
fn radix_histogram(@builtin(workgroup_id) group:vec3u,
                   @builtin(num_workgroups) grid:vec3u,
                   @builtin(local_invocation_index) lane:u32) {
    let block=group.x+group.y*grid.x;
    if block>=radix_blocks(){return;}
    if lane<RADIX_BINS {atomicStore(&histogram[lane],0u);}
    workgroupBarrier();
    let i=block*64u+lane;
    if i<params.scene.w {atomicAdd(&histogram[radix_digit(radix_input(i))],1u);}
    workgroupBarrier();
    if lane<RADIX_BINS {radix[hist_address(lane,block)]=atomicLoad(&histogram[lane]);}
}

// Each digit owns one workgroup. Each lane scans a contiguous slice of
// the block histogram; the 64 lane totals are scanned in shared memory.
// This is linear work, independent of input distribution.
var<workgroup> prefix:array<u32,64>;
@compute @workgroup_size(64)
fn radix_prefix(@builtin(workgroup_id) group:vec3u,
                @builtin(local_invocation_index) lane:u32) {
    let digit=group.x;
    let blocks=radix_blocks();
    let chunk=(blocks+63u)/64u;
    let begin=min(lane*chunk,blocks);
    let end=min(begin+chunk,blocks);
    var total=0u;
    for(var i=begin;i<end;i+=1u){total+=radix[hist_address(digit,i)];}
    prefix[lane]=total;
    workgroupBarrier();
    for(var step=1u;step<64u;step*=2u){
        var add=0u;
        if lane>=step {add=prefix[lane-step];}
        workgroupBarrier();
        prefix[lane]+=add;
        workgroupBarrier();
    }
    var running=prefix[lane]-total;
    for(var i=begin;i<end;i+=1u){
        let addr=hist_address(digit,i);
        let n=radix[addr];radix[addr]=running;running+=n;
    }
    if lane==63u {radix[hist_address(digit,blocks)]=prefix[lane];}
}

// Two 32-bit lane masks per digit provide stable local rank in O(1).
// Unlike atomicAdd ranks, this preserves input order for equal digits.
var<workgroup> masks:array<atomic<u32>,32>;
var<workgroup> digit_base:array<u32,16>;
@compute @workgroup_size(64)
fn radix_scatter(@builtin(workgroup_id) group:vec3u,
                 @builtin(num_workgroups) grid:vec3u,
                 @builtin(local_invocation_index) lane:u32) {
    let block=group.x+group.y*grid.x;
    let blocks=radix_blocks();
    if block>=blocks{return;}
    if lane<32u {atomicStore(&masks[lane],0u);}
    if lane<16u {
        var sum=0u;
        for(var d=0u;d<lane;d+=1u){sum+=radix[hist_address(d,blocks)];}
        digit_base[lane]=sum+radix[hist_address(lane,block)];
    }
    workgroupBarrier();
    let i=block*64u+lane;
    var key=vec3u(0u);
    var digit=0u;
    if i<params.scene.w {
        key=radix_input(i);digit=radix_digit(key);
        atomicOr(&masks[digit*2u+lane/32u],1u<<(lane&31u));
    }
    workgroupBarrier();
    if i<params.scene.w {
        let lower=(1u<<(lane&31u))-1u;
        let lo=atomicLoad(&masks[digit*2u]);
        let hi=atomicLoad(&masks[digit*2u+1u]);
        let rank=select(countOneBits(lo&lower),countOneBits(lo)+countOneBits(hi&lower),lane>=32u);
        radix_write(digit_base[digit]+rank,1u-params.stage.y,key);
    }
}

// Leaf groups partition all sorted primitives. The host supplies capacity,
// not the spatial split; preorder offsets follow from subtree leaf counts.
fn leaf_begin(leaf:u32, leaves:u32)->u32 {
    let count=params.scene.w;
    return leaf*(count/leaves)+min(leaf,count%leaves);
}
fn radix_split(first:u32,last:u32,leaves:u32,depth:u32)->u32 {
    let a=sorted_record(leaf_begin(first,leaves)).key.x;
    let b=sorted_record(leaf_begin(last-1u,leaves)).key.x;
    var split=first+(last-first)/2u;
    if (a!=b) {
        let bit=1u<<(31u-countLeadingZeros(a^b));
        var low=first+1u;
        var high=last;
        while (low<high) {
            let mid=low+(high-low)/2u;
            if ((sorted_record(leaf_begin(mid,leaves)).key.x & bit)==(a & bit)) { low=mid+1u; }
            else { high=mid; }
        }
        // Keep enough levels for either subtree under the traversal stack cap.
        let capacity=1u<<min(30u-depth-1u,30u);
        if (low>first && low<last && low-first<=capacity && last-low<=capacity) {split=low;}
    }
    return split;
}
@compute @workgroup_size(64)
fn topology(@builtin(global_invocation_id) id:vec3u,
            @builtin(num_workgroups) grid:vec3u) {
    let node_id=linear_id(id,grid);
    let nodes=params.stage.w;
    if (node_id>=nodes) {return;}
    let leaves=(nodes+1u)/2u;
    var first=0u;
    var last=leaves;
    var index=0u;
    var depth=0u;
    while (index!=node_id && last-first>1u) {
        let split=radix_split(first,last,leaves,depth);
        let right=index+2u*(split-first);
        if (node_id<right) {index+=1u;last=split;}
        else {index=right;first=split;}
        depth+=1u;
    }
    if (index!=node_id) {return;}
    let root=params.scene.y;
    let slot=params.scene.x+root+index*3u;
    let next=index+2u*(last-first)-1u;
    let escape=select(root+next*3u,0xffffffffu,next==nodes);
    var start=0u;
    var count=0u;
    if (last-first==1u) {
        start=params.scene.z+leaf_begin(first,leaves);
        count=leaf_begin(last,leaves)-leaf_begin(first,leaves);
    }
    var lo=vec3f(0.0);
    var hi=vec3f(0.0);
    var min_id=0xffffffffu;
    var max_id=0u;
    if last-first==1u {
        let begin=leaf_begin(first,leaves);
        let end=leaf_begin(last,leaves);
        lo=sorted_record(begin).lo.xyz;
        hi=sorted_record(begin).hi.xyz;
        for(var i=begin;i<end;i+=1u) {
            let record=sorted_record(i);
            lo=min(lo,record.lo.xyz);
            hi=max(hi,record.hi.xyz);
            min_id=min(min_id,record.tri.w);
            max_id=max(max_id,record.tri.w);
        }
        if params.scene.z==TLAS_BUILD {start=sorted_record(first).tri.w;count=1u;}
    }
    arena[slot]=vec4f(lo,bitcast<f32>(escape));
    arena[slot+1u]=vec4f(hi,bitcast<f32>(start));
    arena[slot+2u]=bitcast<vec4f>(vec4u(count,min_id,max_id,depth));
}

@compute @workgroup_size(64)
fn scatter(@builtin(global_invocation_id) id: vec3u,
           @builtin(num_workgroups) grid: vec3u) {
    let i=linear_id(id,grid);
    if params.scene.z==TLAS_BUILD || i>=params.scene.w { return; }
    arena[params.scene.x+params.scene.z+i]=bitcast<vec4f>(sorted_record(i).tri);
}

// One workgroup owns a tree. Only internal nodes are reduced; leaves already
// contain exact GPU bounds. Every node is processed once, child levels first.
fn reduce_internal_nodes(lane:u32) {
    let base=params.scene.x;
    let root=params.scene.y;
    for(var level=31u;level>0u;level-=1u) {
        for(var i=lane;i<params.build_info.x;i+=64u) {
            let node=base+root+i*3u;
            let info=bitcast<vec4u>(arena[node+2u]);
            if info.x!=0u || info.w!=level-1u {continue;}
            let left=node+3u;
            let right=base+bitcast<u32>(arena[left].w);
            let lo=min(arena[left].xyz,arena[right].xyz);
            let hi=max(arena[left+1u].xyz,arena[right+1u].xyz);
            let a=bitcast<vec4u>(arena[left+2u]);
            let b=bitcast<vec4u>(arena[right+2u]);
            arena[node]=vec4f(lo,arena[node].w);
            arena[node+1u]=vec4f(hi,arena[node+1u].w);
            arena[node+2u]=bitcast<vec4f>(vec4u(0u,min(a.y,b.y),max(a.z,b.z),info.w));
        }
        storageBarrier();
    }
}

@compute @workgroup_size(64)
fn finalize_nodes(@builtin(local_invocation_index) lane:u32) {
    reduce_internal_nodes(lane);
}

@compute @workgroup_size(64)
fn refit_tlas(@builtin(local_invocation_index) lane:u32) {
    let base=params.scene.x;
    let root=params.scene.y;
    for(var i=lane;i<params.build_info.x;i+=64u) {
        let node=base+root+i*3u;
        let info=bitcast<vec4u>(arena[node+2u]);
        if info.x==0u {continue;}
        let instance=bitcast<u32>(arena[node+1u].w);
        let index=(instance-params.stage.w)/10u;
        let bounds=instance_bounds(base,instance,index);
        arena[node]=vec4f(bounds.lo,arena[node].w);
        arena[node+1u]=vec4f(bounds.hi,arena[node+1u].w);
    }
    storageBarrier();
    reduce_internal_nodes(lane);
}
