// GPU Morton ordering and radix topology for a preallocated BLAS arena.
// Each bitonic stage compares disjoint pairs, with a dispatch boundary
// between stages. Padding records sort after every real primitive.
struct Record { key: vec2u, tri: vec4u }
struct Params { scene: vec4u, stage: vec4u }
@group(0) @binding(0) var<storage, read_write> arena: array<vec4f>;
@group(0) @binding(1) var<storage, read_write> records: array<Record>;
@group(0) @binding(2) var<uniform> params: Params;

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
@compute @workgroup_size(64)
fn morton_keys(@builtin(global_invocation_id) id: vec3u,
               @builtin(num_workgroups) grid: vec3u) {
    let i=linear_id(id,grid);
    if i>=params.stage.x { return; }
    if i>=params.scene.w {
        records[i]=Record(vec2u(0xffffffffu),vec4u(0u));
        return;
    }
    let base=params.scene.x;
    let root=base+params.scene.y;
    let tri=bitcast<vec4u>(arena[base+params.scene.z+i]);
    let center=(arena[base+tri.x].xyz+arena[base+tri.y].xyz+arena[base+tri.z].xyz)/3.0;
    let lo=arena[root].xyz;
    let extent=max(arena[root+1u].xyz-lo,vec3f(1e-20));
    let p=vec3u(clamp((center-lo)/extent,vec3f(0.0),vec3f(1.0))*1023.0);
    let code=spread(p.x)|(spread(p.y)<<1u)|(spread(p.z)<<2u);
    records[i]=Record(vec2u(code,tri.w),tri);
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
// Leaf groups partition all sorted primitives. The host supplies capacity,
// not the spatial split; preorder offsets follow from subtree leaf counts.
fn leaf_begin(leaf:u32, leaves:u32)->u32 {
    let count=params.scene.w;
    return leaf*(count/leaves)+min(leaf,count%leaves);
}
fn radix_split(first:u32,last:u32,leaves:u32,depth:u32)->u32 {
    let a=records[leaf_begin(first,leaves)].key.x;
    let b=records[leaf_begin(last-1u,leaves)].key.x;
    var split=first+(last-first)/2u;
    if (a!=b) {
        let bit=1u<<(31u-countLeadingZeros(a^b));
        var low=first+1u;
        var high=last;
        while (low<high) {
            let mid=low+(high-low)/2u;
            if ((records[leaf_begin(mid,leaves)].key.x & bit)==(a & bit)) { low=mid+1u; }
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
    arena[slot]=vec4f(vec3f(0.0),bitcast<f32>(escape));
    arena[slot+1u]=vec4f(vec3f(0.0),bitcast<f32>(start));
    arena[slot+2u]=bitcast<vec4f>(vec4u(count,0u,0u,depth));
}

@compute @workgroup_size(64)
fn scatter(@builtin(global_invocation_id) id: vec3u,
           @builtin(num_workgroups) grid: vec3u) {
    let i=linear_id(id,grid);
    if i>=params.scene.w { return; }
    arena[params.scene.x+params.scene.z+i]=bitcast<vec4f>(records[i].tri);
}
