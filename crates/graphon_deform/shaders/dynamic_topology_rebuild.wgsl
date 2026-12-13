// GPU-resident reference cloth topology transaction.
// Input remains immutable; a failed transaction never overwrites it.
// The two hierarchy passes consume the generated CSR without host readback.
struct Config { vertices: u32, faces: u32, edges: u32, neighbors: u32, mode: u32, pad0: u32, pad1: u32, pad2: u32 }
@group(0) @binding(0) var<uniform> cfg: Config;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;
@group(0) @binding(3) var<storage, read_write> graph: array<u32>;

const NONE: u32 = 0xffffffffu;
const HEADER: u32 = 12u;
const VERTEX_WORDS: u32 = 20u;
const FACE_WORDS: u32 = 16u;
const EDGE_WORDS: u32 = 12u;
const HINGE_WORDS: u32 = 8u;
const ROW: u32 = 4u;

fn vertex_at(v: u32) -> u32 { return HEADER + v * VERTEX_WORDS; }
fn face_at(f: u32) -> u32 { return vertex_at(cfg.vertices) + f * FACE_WORDS; }
fn edge_at(e: u32) -> u32 { return face_at(cfg.faces) + e * EDGE_WORDS; }
fn hinge_at(h: u32) -> u32 { return edge_at(cfg.edges) + h * HINGE_WORDS; }
fn index_at(i: u32) -> u32 { return hinge_at(cfg.edges) + i; }
fn heads() -> u32 { return index_at(cfg.faces * 3u); }
fn links() -> u32 { return heads() + cfg.vertices; }
fn parents() -> u32 { return links() + cfg.faces * 3u; }
fn targets() -> u32 { return parents() + cfg.faces * 3u; }
fn areas() -> u32 { return targets() + cfg.faces * 3u; }
fn coverage() -> u32 { return areas() + cfg.faces * 3u; }
fn graph_neighbors() -> u32 { return ROW + cfg.vertices + 1u; }

fn finite_bits(value: u32) -> bool { return (value & 0x7f800000u) != 0x7f800000u; }
fn face_live(f: u32) -> bool {
    if (f == NONE) { return false; }
    return src[face_at(f)+3u] == 0u && bitcast<f32>(src[face_at(f)+4u]) > 0.0;
}
fn corner(f: u32, v: u32) -> u32 {
    for (var k = 0u; k < 3u; k++) {
        if (src[face_at(f)+k] == v) { return f*3u+k; }
    }
    return NONE;
}
fn edge_slot(f: u32, a: u32, b: u32) -> u32 {
    for (var k = 0u; k < 3u; k++) {
        let u = src[face_at(f)+k];
        let v = src[face_at(f)+(k+1u)%3u];
        if ((u == a && v == b) || (u == b && v == a)) { return f*3u+k; }
    }
    return NONE;
}
fn root(c: u32) -> u32 {
    var r = c;
    while (dst[parents()+r] != r) {
        r = dst[parents()+r];
    }
    return r;
}
fn join(a: u32, b: u32) {
    let x = root(a);
    let y = root(b);
    dst[parents()+max(x,y)] = min(x,y);
}
fn copy_vertex(source_word: u32, destination_word: u32) {
    for (var k = 0u; k < VERTEX_WORDS; k++) {
        dst[vertex_at(destination_word)+k] = src[vertex_at(source_word)+k];
    }
}
fn mapped(f: u32, v: u32) -> u32 {
    return dst[face_at(f)+corner(f,v)%3u];
}
fn opposite(f: u32, a: u32, b: u32) -> u32 {
    for (var k = 0u; k < 3u; k++) {
        let v = dst[face_at(f)+k];
        if (v != a && v != b) { return v; }
    }
    return NONE;
}
fn emit_edge(source: u32, e: u32, h: u32, a: u32, b: u32, f0: u32, f1: u32) {
    let source_word = edge_at(source);
    let destination_word = edge_at(e);
    dst[destination_word] = min(a,b);
    dst[destination_word+1u] = max(a,b);
    dst[destination_word+2u] = f0;
    dst[destination_word+3u] = f1;
    for (var k = 4u; k < 8u; k++) { dst[destination_word+k] = src[source_word+k]; }
    dst[destination_word+8u] = 0u;
    dst[destination_word+9u] = 0u;
    dst[destination_word+10u] = NONE;
    dst[destination_word+11u] = 0u;
    if (f1 == NONE) {
        dst[destination_word+7u] = 0u;
        // Deactivation does not open a crack by copying material vertices.
        // Retain a fractured surviving boundary segment's EE exclusion.
        if(cfg.mode==0u){dst[destination_word+8u]=src[source_word+8u];}
        return;
    }
    let cut = src[source_word+8u];
    let weight = select(src[source_word+9u], 0u, cut != 0u);
    dst[destination_word+8u] = cut;
    dst[destination_word+9u] = weight;
    dst[destination_word+10u] = h;
    let base = hinge_at(h);
    dst[base] = opposite(f0,a,b);
    dst[base+1u] = opposite(f1,a,b);
    dst[base+2u] = min(a,b);
    dst[base+3u] = max(a,b);
    dst[base+4u] = weight;
    dst[base+5u] = 0u;
    dst[base+6u] = 0u;
    dst[base+7u] = 0u;
}

// Atomic incidence ownership is independent of workgroup order. Each
// face slot has exactly one owner; duplicate claims fail the transaction.
@group(0) @binding(12) var<storage,read_write> incidence:array<atomic<u32>>;
fn head_slot(v:u32)->u32{return v;}
fn owner_slot(c:u32)->u32{return cfg.vertices+c;}
fn error_slot()->u32{return cfg.vertices+cfg.faces*3u;}
fn cut_slot()->u32{return error_slot()+1u;}
fn invalid(){atomicStore(&incidence[error_slot()],1u);}

@compute @workgroup_size(1)
fn rebuild(){
    for(var k=0u;k<HEADER;k++){dst[k]=0u;}
    dst[4]=1u;
    graph[0]=0u;graph[1]=0u;graph[2]=1u;graph[3]=0u;
    if(src[4]!=0u || src[0]==0u || src[0]>cfg.vertices ||
       src[1]==0u || src[1]>cfg.faces || src[2]>cfg.edges){return;}
    atomicStore(&incidence[error_slot()],0u);
    atomicStore(&incidence[cut_slot()],0u);
    atomicStore(&cursors[cfg.vertices],0u);
    dst[0]=src[0];dst[1]=src[1];dst[2]=src[2];dst[4]=0u;
}
@compute @workgroup_size(64)
fn incidence_clear(@builtin(global_invocation_id) id:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    for(var i=id.x;i<error_slot();i+=groups.x*64u){atomicStore(&incidence[i],NONE);}
}
@compute @workgroup_size(64)
fn incidence_faces(@builtin(global_invocation_id) id:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    let n=src[0];
    if(id.x<n){
        let mass=src[vertex_at(id.x)+3u];
        if(!finite_bits(mass) || bitcast<f32>(mass)<0.0){invalid();}
        copy_vertex(id.x,id.x);
    }
    for(var f=id.x;f<src[1];f+=groups.x*64u){
        let base=face_at(f);
        for(var k=0u;k<FACE_WORDS;k++){dst[base+k]=src[base+k];}
        let a=src[base];let b=src[base+1u];let c=src[base+2u];
        if(a>=n || b>=n || c>=n || !finite_bits(src[base+4u])){invalid();continue;}
        if(!face_live(f)){continue;}
        if(a==b || b==c || c==a){invalid();continue;}
        for(var k=0u;k<3u;k++){
            let at=f*3u+k;
            dst[parents()+at]=at;
            dst[links()+at]=atomicExchange(&incidence[head_slot(src[base+k])],at);
        }
    }
}
@compute @workgroup_size(64)
fn incidence_edges(@builtin(global_invocation_id) id:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    for(var e=id.x;e<src[2];e+=groups.x*64u){
        let base=edge_at(e);
        let a=src[base];let b=src[base+1u];let f0=src[base+2u];let f1=src[base+3u];
        if(a>=src[0] || b>=src[0] || a==b || f0>=src[1] ||
           (f1!=NONE && (f1>=src[1] || f0==f1)) || src[base+8u]>1u){invalid();continue;}
        for(var k=4u;k<8u;k++){if(!finite_bits(src[base+k])){invalid();}}
        if(!finite_bits(src[base+9u])){invalid();}
        for(var side=0u;side<2u;side++){
            let f=select(f0,f1,side==1u);
            if(!face_live(f)){continue;}
            let slot=edge_slot(f,a,b);
            if(slot==NONE){invalid();continue;}
            if(atomicExchange(&incidence[owner_slot(slot)],e)!=NONE){invalid();}
        }
        if(face_live(f0) && face_live(f1) && src[base+8u]!=0u){
            atomicStore(&incidence[cut_slot()],1u);
        }
    }
}
fn fan_neighbor(f:u32,v:u32,slot:u32)->u32{
    let e=atomicLoad(&incidence[owner_slot(slot)]);
    if(e==NONE){invalid();return NONE;}
    let base=edge_at(e);
    let other=select(src[base+2u],src[base+3u],src[base+2u]==f);
    if(src[base+8u]!=0u || !face_live(other)){return NONE;}
    let c=corner(other,v);
    if(c==NONE){invalid();}
    return c;
}
@compute @workgroup_size(64)
fn incidence_resolve(@builtin(global_invocation_id) id:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    // Sort only within one vertex fan; no global ordering races.
    if(id.x<src[0]){
        let v=id.x;
        var list=atomicLoad(&incidence[head_slot(v)]);
        var sorted=NONE;
        while(list!=NONE){
            let next=dst[links()+list];
            if(sorted==NONE || list<sorted){
                dst[links()+list]=sorted;sorted=list;
            }else{
                var prev=sorted;
                var after=dst[links()+prev];
                while(after!=NONE && after<list){prev=after;after=dst[links()+prev];}
                dst[links()+list]=after;dst[links()+prev]=list;
            }
            list=next;
        }
        dst[heads()+v]=sorted;
    }
    for(var f=id.x;f<src[1];f+=groups.x*64u){
        if(!face_live(f)){continue;}
        for(var k=0u;k<3u;k++){
            let at=f*3u+k;let v=src[face_at(f)+k];
            dst[areas()+at]=fan_neighbor(f,v,at);
            dst[targets()+at]=fan_neighbor(f,v,f*3u+(k+2u)%3u);
        }
    }
}
@compute @workgroup_size(1)
fn incidence_finish(){
    if(dst[4]!=0u){return;}
    if(atomicLoad(&incidence[error_slot()])!=0u){dst[4]=1u;return;}
    dst[7]=select(0u,atomicLoad(&incidence[cut_slot()]),cfg.mode==1u);
}

// Each invocation discovers connected fans and exclusively owns all corners
// of one old vertex; the ordered allocator below preserves exact lineage IDs.
@compute @workgroup_size(64)
fn split_count(@builtin(global_invocation_id) gid:vec3<u32>){
    let v=gid.x;
    if(dst[4]!=0u || v>=src[0]){return;}
    atomicStore(&cursors[v],0u);
    if(dst[7]==0u){return;}
    // All neighbors of a corner refer to the same original vertex.
    // Thus independent vertex invocations can use ordinary union-find
    // writes, and minimum-corner roots preserve the serial reference order.
    var at=dst[heads()+v];
    while(at!=NONE){
        let a=dst[areas()+at];
        let b=dst[targets()+at];
        if(a!=NONE){join(at,a);}
        if(b!=NONE){join(at,b);}
        dst[areas()+at]=0u;
        dst[targets()+at]=NONE;
        at=dst[links()+at];
    }
    var total=0.0;
    at=dst[heads()+v];
    while(at!=NONE){
        let r=root(at);
        let area=bitcast<f32>(src[face_at(at/3u)+4u]);
        dst[areas()+r]=bitcast<u32>(bitcast<f32>(dst[areas()+r])+area);
        total+=area;
        at=dst[links()+at];
    }
    if(!finite_bits(bitcast<u32>(total))){
        atomicStore(&cursors[cfg.vertices],1u);
        return;
    }
    var fans=0u;
    at=dst[heads()+v];
    while(at!=NONE){
        let r=root(at);
        if(dst[targets()+r]==NONE){
            dst[targets()+r]=fans;
            fans++;
        }
        at=dst[links()+at];
    }
    atomicStore(&cursors[v],fans-min(fans,1u));
}

@compute @workgroup_size(64)
fn split_emit(@builtin(global_invocation_id) gid:vec3<u32>){
    let v=gid.x;
    if(dst[4]!=0u || dst[7]==0u || v>=src[0]){return;}
    var total=0.0;
    var at=dst[heads()+v];
    while(at!=NONE){
        total+=bitcast<f32>(src[face_at(at/3u)+4u]);
        at=dst[links()+at];
    }
    let base=src[0]+allocation_at(v).x;
    at=dst[heads()+v];
    while(at!=NONE){
        let r=root(at);
        let ordinal=dst[targets()+r];
        var id=v;
        if(ordinal!=0u){id=base+ordinal-1u;}
        // Union chooses minimum corner as root. The ascending incident
        // list encounters it exactly once, so no mass or vertex write races.
        if(at==r){
            if(ordinal!=0u){copy_vertex(v,id);}
            let mass=bitcast<f32>(src[vertex_at(v)+3u])*
                (bitcast<f32>(dst[areas()+r])/total);
            dst[vertex_at(id)+3u]=bitcast<u32>(mass);
            dst[vertex_at(id)+7u]=bitcast<u32>(mass);
        }
        dst[face_at(at/3u)+at%3u]=id;
        at=dst[links()+at];
    }
}

// One old edge owns zero, one or two consecutive output records and at
// most one hinge. The prefix order is independent of GPU scheduling.
@group(0) @binding(11) var<storage,read_write> edge_ranges:array<vec2<u32>>;
@compute @workgroup_size(64)
fn edge_classify(@builtin(global_invocation_id) gid:vec3<u32>,
                 @builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    for(var e=gid.x;e<src[2];e+=groups.x*64u){
        let base=edge_at(e);
        let a=src[base];let b=src[base+1u];
        let f0=src[base+2u];let f1=src[base+3u];
        let live0=face_live(f0);let live1=face_live(f1);
        var count=select(0u,1u,live0||live1);
        var hinges=0u;
        if(live0 && live1){
            if(mapped(f0,a)==mapped(f1,a) && mapped(f0,b)==mapped(f1,b)){
                hinges=1u;
            }else{count=2u;}
        }
        edge_ranges[e]=vec2<u32>(count,hinges);
    }
}

@compute @workgroup_size(64)
fn edge_emit(@builtin(global_invocation_id) gid:vec3<u32>,
             @builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    for(var e=gid.x;e<src[2];e+=groups.x*64u){
        let base=edge_at(e);
        let a=src[base];let b=src[base+1u];
        let f0=src[base+2u];let f1=src[base+3u];
        let live0=face_live(f0);let live1=face_live(f1);
        let allocation=allocation_at(e);
        if(!live0 && !live1){continue;}
        if(live0 && live1){
            let a0=mapped(f0,a);let b0=mapped(f0,b);
            let a1=mapped(f1,a);let b1=mapped(f1,b);
            if(a0==a1 && b0==b1){
                emit_edge(e,allocation.x,allocation.y,a0,b0,f0,f1);
            }else{
                emit_edge(e,allocation.x,0u,a0,b0,f0,NONE);
                emit_edge(e,allocation.x+1u,0u,a1,b1,f1,NONE);
            }
        }else{
            let f=select(f1,f0,live0);
            emit_edge(e,allocation.x,0u,mapped(f,a),mapped(f,b),f,NONE);
        }
    }
}

// Shared deterministic exclusive allocation scan. The dispatch may be
// narrower than the largest stream: groups cover logical blocks cyclically.
fn alloc_capacity()->u32{return max(cfg.vertices,max(cfg.faces,cfg.edges));}
fn alloc_blocks()->u32{return (alloc_capacity()+63u)/64u;}
var<workgroup> alloc_prefix:array<vec2<u32>,64>;
fn alloc_add(a:vec2<u32>,b:vec2<u32>)->vec2<u32>{
    return select(a+b,vec2<u32>(NONE),a>vec2<u32>(NONE)-b);
}
fn alloc_scan(lane:u32,value:vec2<u32>)->vec2<u32>{
    alloc_prefix[lane]=value;workgroupBarrier();
    for(var step=1u;step<64u;step*=2u){
        var left=vec2<u32>(0u);
        if(lane>=step){left=alloc_prefix[lane-step];}
        let current=alloc_prefix[lane];
        workgroupBarrier();alloc_prefix[lane]=alloc_add(current,left);workgroupBarrier();
    }
    return alloc_prefix[lane];
}
fn allocation_at(i:u32)->vec2<u32>{
    return edge_ranges[i]+edge_ranges[alloc_capacity()+i/64u];
}
fn allocate_local(mode:u32,lane:u32,group:u32,groups:u32){
    let cap=alloc_capacity();
    for(var block=group;block<alloc_blocks();block+=groups){
        let i=block*64u+lane;
        var count=vec2<u32>(0u);
        if(dst[4]==0u){
            if(mode==0u && i<src[0]){count.x=atomicLoad(&cursors[i]);}
            if(mode==1u && i<src[2]){count=edge_ranges[i];}
            if(mode==2u && i<src[1]){count.x=select(0u,3u,face_live(i));}
        }
        let sum=alloc_scan(lane,count);
        var exclusive=vec2<u32>(0u);
        if(lane>0u){exclusive=alloc_prefix[lane-1u];}
        workgroupBarrier();
        if(i<cap){edge_ranges[i]=exclusive;}
        if(lane==63u){edge_ranges[cap+block]=sum;}
        storageBarrier();workgroupBarrier();
    }
}
fn allocate_totals(mode:u32,lane:u32){
    let cap=alloc_capacity();let blocks=alloc_blocks();
    let chunk=(blocks+63u)/64u;
    let start=min(lane*chunk,blocks);let end=min(start+chunk,blocks);
    let valid=dst[4]==0u;
    var sum=vec2<u32>(0u);
    for(var b=start;b<end;b++){sum=alloc_add(sum,edge_ranges[cap+b]);}
    let inclusive=alloc_scan(lane,sum);
    var offset=vec2<u32>(0u);
    if(lane>0u){offset=alloc_prefix[lane-1u];}
    let total=alloc_prefix[63u];
    let old_n=src[0];
    let error=atomicLoad(&cursors[cfg.vertices]);
    storageBarrier();
    for(var b=start;b<end;b++){
        let value=edge_ranges[cap+b];edge_ranges[cap+b]=offset;offset=alloc_add(offset,value);
    }
    if(lane==63u && valid){
        if(mode==0u){
            if(error!=0u){dst[4]=1u;}
            else if(total.x>cfg.vertices-old_n){dst[4]=2u;}
            else{dst[0]=old_n+total.x;}
        }else if(mode==1u){
            if(total.x>cfg.edges || total.y>cfg.edges){dst[4]=2u;}
            else{dst[2]=total.x;dst[3]=total.y;}
        }else{
            if(total.x>cfg.faces*3u){dst[4]=2u;}
            else{dst[6]=total.x;}
        }
    }
}
@compute @workgroup_size(64)
fn split_alloc_local(@builtin(local_invocation_index) lane:u32,@builtin(workgroup_id) g:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){allocate_local(0u,lane,g.x,groups.x);}
@compute @workgroup_size(64)
fn split_alloc_totals(@builtin(local_invocation_index) lane:u32){allocate_totals(0u,lane);}
@compute @workgroup_size(64)
fn edge_alloc_local(@builtin(local_invocation_index) lane:u32,@builtin(workgroup_id) g:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){allocate_local(1u,lane,g.x,groups.x);}
@compute @workgroup_size(64)
fn edge_alloc_totals(@builtin(local_invocation_index) lane:u32){allocate_totals(1u,lane);}
@compute @workgroup_size(64)
fn draw_alloc_local(@builtin(local_invocation_index) lane:u32,@builtin(workgroup_id) g:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){allocate_local(2u,lane,g.x,groups.x);}
@compute @workgroup_size(64)
fn draw_alloc_totals(@builtin(local_invocation_index) lane:u32){allocate_totals(2u,lane);}
@compute @workgroup_size(64)
fn draw_emit(@builtin(global_invocation_id) id:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    for(var f=id.x;f<src[1];f+=groups.x*64u){
        if(!face_live(f)){continue;}
        let first=allocation_at(f).x;
        for(var k=0u;k<3u;k++){dst[index_at(first+k)]=dst[face_at(f)+k];}
    }
}
@compute @workgroup_size(1)
fn topology_finalize(){
    if(dst[4]!=0u){return;}
    dst[4]=1u;
    let n=src[0];let e_count=src[2];let f_count=src[1];
    let new_n=dst[0];let new_e=dst[2];let new_h=dst[3];

    // Match the CPU full-rebuild policy: exclude same-rest-layer neighbors
    // using the average length of the *committed* edge set, including split
    // boundary copies. The reserved header word is separate from draw args.
    var length_sum=0.0;
    for(var e=0u;e<new_e;e++){
        let at=edge_at(e);
        let a=vertex_at(dst[at])+12u;
        let b=vertex_at(dst[at+1u])+12u;
        let delta=vec3<f32>(
            bitcast<f32>(dst[a])-bitcast<f32>(dst[b]),
            bitcast<f32>(dst[a+1u])-bitcast<f32>(dst[b+1u]),
            bitcast<f32>(dst[a+2u])-bitcast<f32>(dst[b+2u]));
        length_sum+=length(delta);
    }
    let radius=2.35*length_sum/f32(max(new_e,1u));
    let radius_bits=bitcast<u32>(radius*radius);
    if(!finite_bits(radius_bits)){return;}
    dst[11]=radius_bits;

    let index_count=dst[6];
    dst[0] = new_n;
    dst[1] = f_count;
    dst[2] = new_e;
    dst[3] = new_h;
    dst[5] = src[5];
    if ((new_n != n || new_e != e_count || index_count != src[6]) && src[5] != NONE) {
        dst[5]++;
    }
    // DrawIndexedIndirect: index_count, instance_count, first_index, base_vertex, first_instance.
    dst[6] = index_count;
    dst[7] = 1u;
    graph[0] = new_n;
    // The following parallel CSR passes validate and publish graph[2].
    dst[4] = 0u;
}

// Parallel fine CSR reconstruction. The serial topology phase publishes
// candidate counts and edge records; only a validated compact CSR can commit.
// Atomic cursors are per vertex, with one additional error word.
@group(0) @binding(10) var<storage, read_write> cursors: array<atomic<u32>>;
var<workgroup> fine_prefix: array<u32,64>;

@compute @workgroup_size(64)
fn fine_clear(@builtin(global_invocation_id) gid:vec3<u32>){
    if(dst[4]!=0u){return;}
    let v=gid.x;
    if(v<cfg.vertices){atomicStore(&cursors[v],select(0u,1u,v<dst[0]));}
    if(v==0u){atomicStore(&cursors[cfg.vertices],0u);}
}

@compute @workgroup_size(64)
fn fine_count(@builtin(global_invocation_id) gid:vec3<u32>,
              @builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    let stride=groups.x*64u;
    for(var e=gid.x;e<dst[2];e+=stride){
        let at=edge_at(e);
        let a=dst[at];let b=dst[at+1u];
        if(a>=dst[0] || b>=dst[0] || a==b){
            atomicStore(&cursors[cfg.vertices],1u);
            continue;
        }
        atomicAdd(&cursors[a],1u);
        atomicAdd(&cursors[b],1u);
    }
}

fn fine_add(a:u32,b:u32)->u32 {
    if(a>cfg.neighbors || b>cfg.neighbors){return NONE;}
    if(a>cfg.neighbors-b){return NONE;}
    return a+b;
}
fn fine_scan_shared(lane:u32,value:u32)->u32{
    fine_prefix[lane]=value;
    workgroupBarrier();
    for(var step=1u;step<64u;step*=2u){
        var left=0u;
        if(lane>=step){left=fine_prefix[lane-step];}
        let current=fine_prefix[lane];
        workgroupBarrier();
        fine_prefix[lane]=fine_add(current,left);
        workgroupBarrier();
    }
    return fine_prefix[lane];
}

@compute @workgroup_size(64)
fn fine_scan_local(@builtin(global_invocation_id) gid:vec3<u32>,
                   @builtin(local_invocation_index) lane:u32,
                   @builtin(workgroup_id) group:vec3<u32>){
    let v=gid.x;
    let live=dst[4]==0u && v<dst[0] && v<cfg.vertices;
    var count=0u;
    if(live){
        count=atomicLoad(&cursors[v]);
        if(count==0u){count=NONE;}
    }
    let sum=fine_scan_shared(lane,count);
    if(live){graph[ROW+v+1u]=sum;}
    // Old fan lists are dead at this point; reuse their head scratch.
    if(lane==63u){dst[heads()+group.x]=sum;}
}

@compute @workgroup_size(64)
fn fine_scan_totals(@builtin(local_invocation_index) lane:u32){
    let valid=dst[4]==0u;
    let blocks=(cfg.vertices+63u)/64u;
    let per_lane=(blocks+63u)/64u;
    let begin=min(lane*per_lane,blocks);
    let end=min(begin+per_lane,blocks);
    let at=heads();
    var sum=0u;
    if(valid){
        for(var b=begin;b<end;b++){sum=fine_add(sum,dst[at+b]);}
    }
    let inclusive=fine_scan_shared(lane,sum);
    var offset=0u;
    if(lane>0u){offset=fine_prefix[lane-1u];}
    let total=fine_prefix[63u];
    let edge_error=atomicLoad(&cursors[cfg.vertices]);
    storageBarrier();
    if(valid && total!=NONE && edge_error==0u){
        for(var b=begin;b<end;b++){
            let value=dst[at+b];
            dst[at+b]=offset;
            offset=fine_add(offset,value);
        }
    }
    if(lane==63u && valid){
        if(inclusive==NONE || edge_error!=0u){dst[4]=2u;return;}
        graph[ROW]=0u;
        graph[1]=total;
        // Remain unpublished until cursor and duplicate validation succeeds.
    }
}

@compute @workgroup_size(64)
fn fine_begin_rows(@builtin(global_invocation_id) gid:vec3<u32>,
                   @builtin(workgroup_id) group:vec3<u32>){
    let v=gid.x;
    if(dst[4]!=0u || v>=dst[0]){return;}
    let end=graph[ROW+v+1u]+dst[heads()+group.x];
    let count=atomicLoad(&cursors[v]);
    let begin=end-count;
    graph[ROW+v+1u]=end;
    graph[graph_neighbors()+begin]=v;
    atomicStore(&cursors[v],begin+1u);
}

fn fine_append(v:u32,other:u32){
    let slot=atomicAdd(&cursors[v],1u);
    if(slot>=graph[ROW+v+1u]){
        atomicStore(&cursors[cfg.vertices],1u);
        return;
    }
    graph[graph_neighbors()+slot]=other;
}

@compute @workgroup_size(64)
fn fine_scatter(@builtin(global_invocation_id) gid:vec3<u32>,
                @builtin(num_workgroups) groups:vec3<u32>){
    if(dst[4]!=0u){return;}
    let stride=groups.x*64u;
    for(var e=gid.x;e<dst[2];e+=stride){
        let a=dst[edge_at(e)];let b=dst[edge_at(e)+1u];
        fine_append(a,b);
        fine_append(b,a);
    }
}

@compute @workgroup_size(64)
fn fine_sort(@builtin(global_invocation_id) gid:vec3<u32>){
    let v=gid.x;
    if(dst[4]!=0u || v>=dst[0]){return;}
    let begin=graph[ROW+v];let end=graph[ROW+v+1u];
    if(atomicLoad(&cursors[v])!=end){
        atomicStore(&cursors[cfg.vertices],1u);
        return;
    }
    let nb=graph_neighbors();
    for(var i=begin+1u;i<end;i++){
        let value=graph[nb+i];
        var j=i;
        while(j>begin){
            if(graph[nb+j-1u]<=value){break;}
            graph[nb+j]=graph[nb+j-1u];
            j--;
        }
        graph[nb+j]=value;
    }
    for(var i=begin+1u;i<end;i++){
        if(graph[nb+i]==graph[nb+i-1u]){
            atomicStore(&cursors[cfg.vertices],1u);
            return;
        }
    }
}

@compute @workgroup_size(1)
fn fine_finalize(){
    if(dst[4]!=0u){return;}
    if(atomicLoad(&cursors[cfg.vertices])!=0u){
        dst[4]=1u;
        return;
    }
    graph[2]=0u;
}


@group(0) @binding(4) var<storage, read_write> state: array<u32>;
@group(0) @binding(5) var<storage, read> coarse_candidate: array<u32>;
@group(0) @binding(6) var<storage, read> super_candidate: array<u32>;
@group(0) @binding(7) var<storage, read_write> fine_published: array<u32>;
@group(0) @binding(8) var<storage, read_write> coarse_published: array<u32>;
@group(0) @binding(9) var<storage, read_write> super_published: array<u32>;

// Transaction commit is GPU-conditional: a failed topology or hierarchy
// rebuild never replaces the authoritative state OR the last valid hierarchy.
// Scratch is not published.
@compute @workgroup_size(64)
fn commit(@builtin(global_invocation_id) gid: vec3<u32>,
          @builtin(num_workgroups) groups: vec3<u32>) {
    if (dst[4] != 0u || graph[2] != 0u || coarse_candidate[2] != 0u || super_candidate[2] != 0u) { return; }
    let stride = groups.x * 64u;
    let fine_words = graph_neighbors()+cfg.neighbors;
    let level_words = fine_words+2u*cfg.vertices;
    let end = max(heads(),level_words);
    var i = gid.x;
    while (i < end) {
        if (i < heads()) { state[i] = dst[i]; }
        if (i < fine_words) { fine_published[i] = graph[i]; }
        if (i < level_words) {
            coarse_published[i] = coarse_candidate[i];
            super_published[i] = super_candidate[i];
        }
        if (stride >= end-i) { break; }
        i += stride;
    }
}
