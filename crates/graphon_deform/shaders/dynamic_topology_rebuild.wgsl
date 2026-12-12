// GPU-resident reference cloth topology transaction.
// Input remains immutable; a failed transaction never overwrites it.
// The two hierarchy passes consume the generated CSR without host readback.
struct Config { vertices: u32, faces: u32, edges: u32, neighbors: u32 }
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
// A triangle corner has at most two incident material edges. Reserve the
// area and target words as temporary neighbor slots until fan discovery.
// The preceding incidence validation ensures at most two links per corner.
fn add_fan_neighbor(a:u32,b:u32)->bool{
    if(dst[areas()+a]==NONE){dst[areas()+a]=b;return true;}
    if(dst[targets()+a]==NONE){dst[targets()+a]=b;return true;}
    return false;
}
fn link_fan(a:u32,b:u32)->bool{
    if(a==NONE || b==NONE){return false;}
    if(!add_fan_neighbor(a,b)){return false;}
    return add_fan_neighbor(b,a);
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

// Ordered incidence validation and fan adjacency. Union-find discovery and splitting run per vertex in parallel.
// Uses linear storage; union-find of face corners preserves connected fans.
// No host mapping, no buffer reallocation, no readback-dependent branches.
@compute @workgroup_size(1)
fn rebuild() {
    for (var k = 0u; k < HEADER; k++) { dst[k] = 0u; }
    dst[4] = 1u;
    graph[0] = 0u; graph[1] = 0u; graph[2] = 1u; graph[3] = 0u;
    let n = src[0];
    let f_count = src[1];
    let e_count = src[2];
    if (src[4] != 0u || n == 0u || n > cfg.vertices ||
        f_count == 0u || f_count > cfg.faces || e_count > cfg.edges) { return; }
    for (var v = 0u; v < cfg.vertices; v++) { dst[heads()+v] = NONE; }
    for (var v = 0u; v < n; v++) {
        let mass = src[vertex_at(v)+3u];
        if (!finite_bits(mass) || bitcast<f32>(mass) < 0.0) { return; }
        copy_vertex(v,v);
    }
    // Visit faces in reverse so each incident list is in ascending face order.
    for (var remaining = f_count; remaining > 0u; remaining--) {
        let f = remaining-1u;
        let base = face_at(f);
        for (var k = 0u; k < FACE_WORDS; k++) { dst[base+k] = src[base+k]; }
        let a = src[base]; let b = src[base+1u]; let c = src[base+2u];
        if (a >= n || b >= n || c >= n || !finite_bits(src[base+4u])) { return; }
        if (!face_live(f)) { continue; }
        if (a == b || b == c || c == a) { return; }
        for (var k = 0u; k < 3u; k++) {
            let at = f*3u+k;
            let v = src[base+k];
            dst[parents()+at] = at;
            dst[targets()+at] = NONE;
            dst[areas()+at] = NONE;
            dst[coverage()+at] = 0u;
            dst[links()+at] = dst[heads()+v];
            dst[heads()+v] = at;
        }
    }

    var has_cut = false;
    for (var e = 0u; e < e_count; e++) {
        let base = edge_at(e);
        let a = src[base]; let b = src[base+1u];
        let f0 = src[base+2u]; let f1 = src[base+3u];
        if (a >= n || b >= n || a == b || f0 >= f_count ||
            (f1 != NONE && (f1 >= f_count || f0 == f1)) ||
            src[base+8u] > 1u) { return; }
        for (var k = 4u; k < 8u; k++) {
            if (!finite_bits(src[base+k])) { return; }
        }
        if (!finite_bits(src[base+9u])) { return; }
        let live0 = face_live(f0);
        let live1 = face_live(f1);
        for (var side = 0u; side < 2u; side++) {
            let f = select(f0,f1,side == 1u);
            if (!face_live(f)) { continue; }
            let slot = edge_slot(f,a,b);
            if (slot == NONE) { return; }
            if (dst[coverage()+slot] != 0u) { return; }
            dst[coverage()+slot] = 1u;
        }
        if (live0 && live1) {
            if (src[base+8u] == 0u) {
                if(!link_fan(corner(f0,a),corner(f1,a))){return;}
                if(!link_fan(corner(f0,b),corner(f1,b))){return;}
            } else {
                has_cut = true;
            }
        }
    }
    for (var f = 0u; f < f_count; f++) {
        if (!face_live(f)) { continue; }
        for (var k = 0u; k < 3u; k++) {
            if (dst[coverage()+f*3u+k] != 1u) { return; }
        }
    }

    // Candidate counts and the temporary has-cut flag. No graph publication
    // occurs until the remaining topology and CSR passes succeed.
    dst[0]=n;dst[1]=f_count;dst[2]=e_count;
    dst[7]=select(0u,1u,has_cut);
    atomicStore(&cursors[cfg.vertices],0u);
    dst[4]=0u;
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

@compute @workgroup_size(1)
fn split_allocate(){
    if(dst[4]!=0u){return;}
    if(atomicLoad(&cursors[cfg.vertices])!=0u){dst[4]=1u;return;}
    var next=src[0];
    for(var v=0u;v<src[0];v++){
        let count=atomicLoad(&cursors[v]);
        if(count>cfg.vertices-next){dst[4]=2u;return;}
        atomicStore(&cursors[v],next);
        next+=count;
    }
    dst[0]=next;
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
    let base=atomicLoad(&cursors[v]);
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

@compute @workgroup_size(1)
fn edge_allocate(){
    if(dst[4]!=0u){return;}
    var edges=0u;var hinges=0u;
    for(var e=0u;e<src[2];e++){
        let count=edge_ranges[e];
        if(count.x>cfg.edges-edges || count.y>cfg.edges-hinges){dst[4]=2u;return;}
        edge_ranges[e]=vec2<u32>(edges,hinges);
        edges+=count.x;hinges+=count.y;
    }
    dst[2]=edges;dst[3]=hinges;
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
        let allocation=edge_ranges[e];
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

    var index_count = 0u;
    for (var f = 0u; f < f_count; f++) {
        if (!face_live(f)) { continue; }
        for (var k = 0u; k < 3u; k++) {
            dst[index_at(index_count)] = dst[face_at(f)+k];
            index_count++;
        }
    }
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
