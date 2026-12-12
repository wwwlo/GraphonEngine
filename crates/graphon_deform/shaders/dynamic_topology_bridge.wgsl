// GPU bridge between native tinyNeDO SoA buffers and the topology transaction.
// All reads are from live device state. No host snapshots or vertex-count reads.
struct Config { vertices: u32, faces: u32, edges: u32, commit_groups: u32 }
@group(0) @binding(0) var<uniform> cfg: Config;
@group(0) @binding(1) var<storage, read_write> state: array<u32>;
@group(0) @binding(2) var<storage, read_write> control: array<u32>;
@group(0) @binding(3) var<storage, read_write> events: array<u32>;
@group(0) @binding(4) var<storage, read> candidate_state: array<u32>;
@group(0) @binding(5) var<storage, read> candidate_coarse: array<u32>;
@group(0) @binding(6) var<storage, read> candidate_super: array<u32>;
@group(0) @binding(7) var<storage, read_write> pos_curr: array<vec4<u32>>;
@group(0) @binding(8) var<storage, read_write> pos_prev: array<vec4<u32>>;
@group(0) @binding(9) var<storage, read_write> vel_curr: array<vec4<u32>>;
@group(0) @binding(10) var<storage, read_write> rest_pos: array<vec4<u32>>;
@group(0) @binding(11) var<storage, read_write> faces: array<vec4<u32>>;
@group(0) @binding(12) var<storage, read_write> face_area: array<u32>;
@group(0) @binding(13) var<storage, read_write> face_dm: array<vec4<u32>>;
@group(0) @binding(14) var<storage, read_write> face_fiber: array<vec4<u32>>;
@group(0) @binding(15) var<storage, read_write> edge_meta: array<vec4<u32>>;
@group(0) @binding(16) var<storage, read_write> edge_data: array<vec4<u32>>;
@group(0) @binding(17) var<storage, read_write> edge_aux: array<vec2<u32>>;
@group(0) @binding(18) var<storage, read_write> hinge_weight: array<u32>;
@group(0) @binding(19) var<storage, read_write> hinges: array<vec4<u32>>;
@group(0) @binding(20) var<storage, read_write> live_edges: array<vec2<u32>>;
@group(0) @binding(21) var<storage, read> control_ro: array<u32>;
@group(0) @binding(22) var<storage, read_write> pin_targets: array<vec4<u32>>;
@group(0) @binding(23) var<storage, read_write> last_grad: array<vec4<u32>>;
@group(0) @binding(24) var<storage, read_write> last_update: array<vec4<u32>>;

const NONE: u32 = 0xffffffffu;
fn vertex_at(i:u32)->u32 { return 12u + i*20u; }
fn face_at(i:u32)->u32 { return vertex_at(cfg.vertices)+i*16u; }
fn edge_at(i:u32)->u32 { return face_at(cfg.faces)+i*12u; }
fn hinge_at(i:u32)->u32 { return edge_at(cfg.edges)+i*8u; }
fn put4(at:u32,value:vec4<u32>) {
    for(var k=0u;k<4u;k++){state[at+k]=value[k];}
}
fn get4(at:u32)->vec4<u32> {
    return vec4<u32>(state[at],state[at+1u],state[at+2u],state[at+3u]);
}
fn groups(n:u32)->u32 { return n/64u + select(0u,1u,n%64u!=0u); }
fn args(at:u32,x:u32) {
    control[at]=x; control[at+1u]=1u; control[at+2u]=1u;
}

// Control: [pack args, rebuild args, commit args, scatter args,
// old vertex count, transaction status, successful transaction count, reserved, parallel hierarchy args].
// Status 0 = quiet, 1 = pending, 2 = committed, high bit = failed.
@compute @workgroup_size(1)
fn prepare_transaction() {
    let has_events = events[0] != 0u || events[1] != 0u;
    let valid = state[0]>0u && state[0]<=cfg.vertices &&
        state[1]<=cfg.faces && state[2]<=cfg.edges && state[3]<=cfg.edges;
    let run = has_events && valid;
    args(0u,select(0u,groups(max(state[0],max(state[1],state[2]))),run));
    args(3u,select(0u,1u,run));
    args(6u,select(0u,cfg.commit_groups,run));
    args(9u,0u);
    args(16u,select(0u,groups(cfg.vertices),run));
    control[12]=state[0];
    control[13]=select(select(0u,0x80000001u,has_events),1u,run);
}

@compute @workgroup_size(64)
fn pack_vertices(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if(i>=state[0]){return;}
    let at=vertex_at(i);
    put4(at,pos_curr[i]);
    put4(at+4u,pos_prev[i]);
    put4(at+8u,vel_curr[i]);
    put4(at+12u,rest_pos[i]);
    state[at+16u]=vel_curr[i].w;
    // word 17: stable original material lineage (preserved).
    // word 18: source vertex in this transaction, inherited by split copies.
    state[at+18u]=i;
    state[at+19u]=0u;
}
@compute @workgroup_size(64)
fn pack_faces(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if(i>=state[1]){return;}
    let at=face_at(i);
    put4(at,faces[i]);
    state[at+4u]=face_area[i];
    put4(at+5u,face_dm[i]);
    put4(at+9u,face_fiber[i]);
}
@compute @workgroup_size(64)
fn pack_edges(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if(i>=state[2]){return;}
    let at=edge_at(i);
    put4(at,edge_meta[i]);
    put4(at+4u,edge_data[i]);
    let aux=edge_aux[i];
    state[at+8u]=aux.y;
    state[at+9u]=0u;
    if(aux.x<state[3]){state[at+9u]=hinge_weight[aux.x];}
    state[at+10u]=aux.x;
    state[at+11u]=0u;
}

@compute @workgroup_size(1)
fn finish_transaction() {
    if(control[13]!=1u){return;}
    let failure=candidate_state[4] | (candidate_coarse[2]<<8u) | (candidate_super[2]<<16u);
    if(failure!=0u) {
        control[13]=0x80000000u | failure;
        return;
    }
    args(9u,groups(max(max(state[0],state[1]),max(state[2],state[3]))));
    control[13]=2u;
    control[14]++;
}

@compute @workgroup_size(64)
fn scatter_vertices(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if(i>=state[0]){return;}
    let at=vertex_at(i);
    pos_curr[i]=get4(at);
    pos_prev[i]=get4(at+4u);
    vel_curr[i]=get4(at+8u);
    rest_pos[i]=get4(at+12u);
}
@compute @workgroup_size(64)
fn scatter_history(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    let old_count=control_ro[12];
    if(i<old_count || i>=state[0]){return;}
    let source=state[vertex_at(i)+18u];
    if(source>=old_count){return;}
    // Existing histories are never written in this pass, so every source
    // remains immutable while multiple new vertices copy from it.
    pin_targets[i]=pin_targets[source];
    last_grad[i]=last_grad[source];
    last_update[i]=last_update[source];
}
@compute @workgroup_size(64)
fn scatter_faces(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if(i>=state[1]){return;}
    let at=face_at(i);
    faces[i]=get4(at);
    face_area[i]=state[at+4u];
    face_dm[i]=get4(at+5u);
    face_fiber[i]=get4(at+9u);
}
@compute @workgroup_size(64)
fn scatter_edges(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if(i>=state[2]){return;}
    let at=edge_at(i);
    let edge_record=get4(at);
    edge_meta[i]=edge_record;
    edge_data[i]=get4(at+4u);
    let cut=state[at+8u];
    edge_aux[i]=vec2<u32>(state[at+10u],cut);
    live_edges[i]=select(edge_record.xy,vec2<u32>(NONE),cut!=0u);
}
@compute @workgroup_size(64)
fn scatter_hinges(@builtin(global_invocation_id) gid:vec3<u32>) {
    let i=gid.x;
    if(i>=state[3]){return;}
    let at=hinge_at(i);
    hinges[i]=get4(at);
    hinge_weight[i]=state[at+4u];
}

@compute @workgroup_size(64)
fn clear_committed_events(@builtin(global_invocation_id) gid:vec3<u32>) {
    if(gid.x!=0u){return;}
    events[0]=0u;
    events[1]=0u;
    events[2]=state[5];
    events[3]=0u;
}

 // Peer BVH expansion uses a stable reserved edge range. Invalidating
 // inactive slots prevents stale or zero-filled edges from entering it.
 @compute @workgroup_size(64)
 fn clear_inactive_edges(@builtin(global_invocation_id) gid:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){
     for(var i=gid.x;i<arrayLength(&live_edges);i+=groups.x*64u){
         if(i>=state[2]){live_edges[i]=vec2<u32>(NONE);}
     }
 }