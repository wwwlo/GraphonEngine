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
        let primitives=bitcast<u32>(arena[n+2u].x);
        cost+=node_area(arena[n].xyz,arena[n+1u].xyz)/root_area*f32(max(1u,primitives));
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
            arena[slot]=vec4f(previous.x,count,previous.z,previous.w);
        }
        write_dispatch(0u,(params.stage.x+63u)/64u,rebuild);
        write_dispatch(3u,(params.build_info.x+63u)/64u,rebuild);
        write_dispatch(6u,1u,rebuild);
        write_dispatch(9u,16u,rebuild);
        write_dispatch(12u,64u,rebuild);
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

// Hybrid LBVH: at most 64 contiguous Morton treelets, each retaining its
// local radix order. The upper tree can permute whole treelets along any
// axis without moving the triangle payload or changing primitive IDs.
const MAX_TREELETS: u32 = 64u;
const TREELET_WORDS: u32 = 8u;
const UPPER_WORDS: u32 = 4u;
const SAH_BINS: u32 = 8u;
const UPPER_SAH_DEPTH: u32 = 4u;

fn hybrid_base()->u32 {
    if params.stage.y==1u {
        return histogram_base()+16u*(radix_blocks()+1u);
    }
    return 0u;
}
// Two words after the hybrid treelet/upper descriptor tables.
// Keep the LBVH cost and the selected topology flag on the GPU.
fn adaptive_base()->u32 {
    return hybrid_base()+64u*8u+127u*4u;
}
@compute @workgroup_size(64)
fn measure_lbvh(@builtin(local_invocation_index) lane:u32) {
    let cost=quality_cost(lane);
    if lane==0u {radix[adaptive_base()]=bitcast<u32>(cost);}
}
@compute @workgroup_size(64)
fn select_topology(@builtin(local_invocation_index) lane:u32) {
    let hybrid=quality_cost(lane);
    if lane==0u {
        let baseline=bitcast<f32>(radix[adaptive_base()]);
        let hybrid_valid=hybrid>=0.0 && hybrid<=3.402823e38;
        let baseline_valid=baseline>=0.0 && baseline<=3.402823e38;
        // Ties prefer LBVH, including zero-area trees. A finite candidate
        // is preferred to an invalid cost; never select NaN by comparison.
        let use_hybrid=hybrid_valid && (!baseline_valid || hybrid<baseline);
        radix[adaptive_base()+1u]=select(0u,1u,use_hybrid);
        write_dispatch(0u,(params.build_info.x+63u)/64u,!use_hybrid);
        write_dispatch(3u,1u,!use_hybrid);
    }
}
@compute @workgroup_size(64)
fn save_adaptive_quality(@builtin(local_invocation_index) lane:u32) {
    if params.build_info.y==0xffffffffu {return;}
    let cost=quality_cost(lane);
    if lane==0u {
        let selected=radix[adaptive_base()+1u];
        arena[params.scene.x+params.build_info.y]=vec4f(cost,0.0,1.0,f32(selected));
    }
}

fn treelet_count(leaves:u32)->u32 {
    return min(MAX_TREELETS,(leaves+7u)/8u);
}
fn treelet_begin(i:u32,leaves:u32,count:u32)->u32 {
    return i*(leaves/count)+min(i,leaves%count);
}
fn treelet_address(i:u32)->u32 {
    return hybrid_base()+i*TREELET_WORDS;
}
fn upper_address(i:u32)->u32 {
    return hybrid_base()+MAX_TREELETS*TREELET_WORDS+i*UPPER_WORDS;
}
fn upper_node(i:u32)->vec4u {
    let a=upper_address(i);
    return vec4u(radix[a],radix[a+1u],radix[a+2u],radix[a+3u]);
}
fn write_upper_node(i:u32,value:vec4u) {
    let a=upper_address(i);
    radix[a]=value.x;
    radix[a+1u]=value.y;
    radix[a+2u]=value.z;
    radix[a+3u]=value.w;
}
struct Treelet {
    bounds: Bounds,
    weight: u32,
    leaves: u32,
}
fn read_treelet(i:u32)->Treelet {
    let a=treelet_address(i);
    return Treelet(
        Bounds(bitcast<vec3f>(vec3u(radix[a],radix[a+1u],radix[a+2u])),
               bitcast<vec3f>(vec3u(radix[a+4u],radix[a+5u],radix[a+6u]))),
        radix[a+3u],radix[a+7u]);
}
fn treelet_center(t:Treelet)->vec3f {
    return t.bounds.lo*0.5+t.bounds.hi*0.5;
}
fn merge_bounds(a:Bounds,b:Bounds)->Bounds {
    return Bounds(min(a.lo,b.lo),max(a.hi,b.hi));
}
fn empty_bounds()->Bounds {
    return Bounds(vec3f(3.402823e38),vec3f(-3.402823e38));
}

// One workgroup reduces each treelet's true primitive bounds in parallel.
@compute @workgroup_size(64)
fn treelet_bounds(@builtin(workgroup_id) group:vec3u,
                  @builtin(num_workgroups) grid:vec3u,
                  @builtin(local_invocation_index) lane:u32) {
    let leaves=(params.stage.w+1u)/2u;
    let count=treelet_count(leaves);
    let i=group.x+group.y*grid.x;
    if i>=count {return;}
    let first=treelet_begin(i,leaves,count);
    let last=treelet_begin(i+1u,leaves,count);
    let begin=leaf_begin(first,leaves);
    let end=leaf_begin(last,leaves);
    var bounds=empty_bounds();
    for(var r=begin+lane;r<end;r+=64u) {
        let rec=sorted_record(r);
        bounds=merge_bounds(bounds,Bounds(rec.lo.xyz,rec.hi.xyz));
    }
    bounds_lo[lane]=bounds.lo;
    bounds_hi[lane]=bounds.hi;
    workgroupBarrier();
    for(var step=32u;step>0u;step/=2u) {
        if lane<step {
            bounds_lo[lane]=min(bounds_lo[lane],bounds_lo[lane+step]);
            bounds_hi[lane]=max(bounds_hi[lane],bounds_hi[lane+step]);
        }
        workgroupBarrier();
    }
    if lane==0u {
        let a=treelet_address(i);
        let lo=bitcast<vec3u>(bounds_lo[0]);
        let hi=bitcast<vec3u>(bounds_hi[0]);
        radix[a]=lo.x;radix[a+1u]=lo.y;radix[a+2u]=lo.z;
        radix[a+3u]=end-begin;
        radix[a+4u]=hi.x;radix[a+5u]=hi.y;radix[a+6u]=hi.z;
        radix[a+7u]=last-first;
    }
}

struct SahBin {
    bounds: Bounds,
    weight: u32,
    count: u32,
}
fn empty_bin()->SahBin {return SahBin(empty_bounds(),0u,0u);}
fn merge_bin(a:SahBin,b:SahBin)->SahBin {
    return SahBin(merge_bounds(a.bounds,b.bounds),a.weight+b.weight,a.count+b.count);
}
fn sah_bin_index(x:f32,lo:f32,span:f32)->u32 {
    return min(SAH_BINS-1u,u32(clamp((x-lo)/span,0.0,1.0)*f32(SAH_BINS)));
}
fn bin_cost(b:SahBin)->f32 {
    if b.count==0u {return 0.0;}
    return node_area(b.bounds.lo,b.bounds.hi)*f32(b.weight);
}

// The upper problem is deliberately bounded (<=127 descriptors). A single
// invocation builds it deterministically using 8-bin SAH on all three axes.
// A depth-limited median fallback bounds the upper depth by 10 levels.
@compute @workgroup_size(1)
fn upper_sah() {
    let leaves=(params.stage.w+1u)/2u;
    let count=treelet_count(leaves);
    var order:array<u32,64>;
    var begins:array<u32,127>;
    var ends:array<u32,127>;
    var depths:array<u32,127>;
    for(var i=0u;i<count;i+=1u) {order[i]=i;}
    begins[0]=0u;ends[0]=count;depths[0]=0u;
    var allocated=1u;
    for(var n=0u;n<allocated;n+=1u) {
        let first=begins[n];
        let last=ends[n];
        let depth=depths[n];
        if last-first==1u {
            let t=order[first];
            write_upper_node(n,vec4u(0xffffffffu,0u,read_treelet(t).leaves,
                treelet_begin(t,leaves,count)));
            continue;
        }
        var center_bounds=empty_bounds();
        var total_leaves=0u;
        for(var i=first;i<last;i+=1u) {
            let t=read_treelet(order[i]);
            let c=treelet_center(t);
            center_bounds=merge_bounds(center_bounds,Bounds(c,c));
            total_leaves+=t.leaves;
        }
        var best_axis=3u;
        var best_bin=0u;
        var best_cost=3.402823e38;
        if depth<UPPER_SAH_DEPTH {
            for(var axis=0u;axis<3u;axis+=1u) {
                let lo=center_bounds.lo[axis];
                let span=center_bounds.hi[axis]-lo;
                if !(span>0.0 && span<=3.402823e38) {continue;}
                var bins:array<SahBin,8>;
                for(var b=0u;b<SAH_BINS;b+=1u) {bins[b]=empty_bin();}
                for(var i=first;i<last;i+=1u) {
                    let t=read_treelet(order[i]);
                    let b=sah_bin_index(treelet_center(t)[axis],lo,span);
                    bins[b]=merge_bin(bins[b],SahBin(t.bounds,t.weight,1u));
                }
                var suffix:array<SahBin,8>;
                suffix[SAH_BINS-1u]=bins[SAH_BINS-1u];
                for(var b=SAH_BINS-1u;b>0u;b-=1u) {
                    suffix[b-1u]=merge_bin(bins[b-1u],suffix[b]);
                }
                var left=empty_bin();
                for(var b=0u;b+1u<SAH_BINS;b+=1u) {
                    left=merge_bin(left,bins[b]);
                    let right=suffix[b+1u];
                    if left.count==0u || right.count==0u {continue;}
                    let cost=bin_cost(left)+bin_cost(right);
                    if cost<best_cost {
                        best_axis=axis;best_bin=b;best_cost=cost;
                    }
                }
            }
        }
        var mid=first+(last-first)/2u;
        if best_axis<3u {
            let lo=center_bounds.lo[best_axis];
            let span=center_bounds.hi[best_axis]-lo;
            var split=first;
            for(var i=first;i<last;i+=1u) {
                let t=read_treelet(order[i]);
                if sah_bin_index(treelet_center(t)[best_axis],lo,span)<=best_bin {
                    let value=order[split];
                    order[split]=order[i];order[i]=value;
                    split+=1u;
                }
            }
            if split>first && split<last {mid=split;}
        }
        let left=allocated;
        let right=allocated+1u;
        allocated+=2u;
        begins[left]=first;ends[left]=mid;depths[left]=depth+1u;
        begins[right]=mid;ends[right]=last;depths[right]=depth+1u;
        write_upper_node(n,vec4u(left,right,total_leaves,0u));
    }
}

// Convert the compact upper descriptor tree into global preorder offsets.
// Within a treelet the existing radix traversal takes over. The source leaf
// range remains in the original sorted array, even when treelets reorder.
fn hybrid_range(node_id:u32)->vec4u {
    var descriptor=0u;
    var index=0u;
    var depth=0u;
    loop {
        let d=upper_node(descriptor);
        if d.x==0xffffffffu {
            return vec4u(d.w,d.w+d.z,index,depth);
        }
        if index==node_id {
            return vec4u(0u,d.z,index,depth);
        }
        let right=index+2u*upper_node(d.x).z;
        if node_id<right {
            descriptor=d.x;index+=1u;
        } else {
            descriptor=d.y;index=right;
        }
        depth+=1u;
    }
    return vec4u(0u);
}

// Small lower ranges can refine the radix split by testing every legal
// boundary between existing leaves. The candidate uses exact posed bounds
// and keeps the original primitive order and the fixed leaf/node budget.
fn refine_treelet_split(first:u32,last:u32,leaves:u32,depth:u32,radix_choice:u32)->u32 {
    let count=last-first;
    if count>8u || count<3u {return radix_choice;}
    var leaf_bounds:array<Bounds,8>;
    for(var l=0u;l<count;l+=1u) {
        var b=empty_bounds();
        for(var i=leaf_begin(first+l,leaves);i<leaf_begin(first+l+1u,leaves);i+=1u) {
            let r=sorted_record(i);
            b=merge_bounds(b,Bounds(r.lo.xyz,r.hi.xyz));
        }
        leaf_bounds[l]=b;
    }
    var suffix:array<Bounds,8>;
    suffix[count-1u]=leaf_bounds[count-1u];
    for(var l=count-1u;l>0u;l-=1u) {
        suffix[l-1u]=merge_bounds(leaf_bounds[l-1u],suffix[l]);
    }
    let capacity=1u<<min(30u-depth-1u,30u);
    let begin=leaf_begin(first,leaves);
    let end=leaf_begin(last,leaves);
    var left=empty_bounds();
    var best=radix_choice;
    var best_cost=3.402823e38;
    for(var l=1u;l<count;l+=1u) {
        left=merge_bounds(left,leaf_bounds[l-1u]);
        if l>capacity || count-l>capacity {continue;}
        let right=suffix[l];
        let split=leaf_begin(first+l,leaves);
        let cost=node_area(left.lo,left.hi)*f32(split-begin)
                +node_area(right.lo,right.hi)*f32(end-split);
        if cost<best_cost || (cost==best_cost && first+l==radix_choice) {
            best=first+l;best_cost=cost;
        }
    }
    return best;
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
    if params.stage.z!=0u {
        let range=hybrid_range(node_id);
        first=range.x;last=range.y;index=range.z;depth=range.w;
    }
    while (index!=node_id && last-first>1u) {
        var split=radix_split(first,last,leaves,depth);
        if params.stage.z!=0u {
            split=refine_treelet_split(first,last,leaves,depth,split);
        }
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
