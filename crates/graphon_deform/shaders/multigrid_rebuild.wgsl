struct Config { vertices: u32, neighbors: u32, cluster_size: u32, _pad: u32 }
@group(0) @binding(0) var<uniform> cfg: Config;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;
const INVALID: u32 = 0xffffffffu;
const ROW: u32 = 4u;
fn neighbor_offset() -> u32 { return ROW + cfg.vertices + 1u; }
fn ids_offset() -> u32 { return neighbor_offset() + cfg.neighbors; }
fn inv_offset() -> u32 { return ids_offset() + cfg.vertices; }
fn queue_offset() -> u32 { return inv_offset() + cfg.vertices; }
fn mark_offset() -> u32 { return queue_offset() + cfg.vertices; }
fn members_offset() -> u32 { return mark_offset() + cfg.vertices; }
fn scratch_offset() -> u32 { return members_offset() + cfg.vertices + 1u; }

fn valid_header() -> bool {
    let n=src[0]; let nnz=src[1];
    if(src[2]!=0u || n==0u || n>cfg.vertices || nnz>cfg.neighbors || cfg.cluster_size==0u){return false;}
    return src[ROW]==0u && src[ROW+n]==nnz;
}

// One invocation validates each CSR row, including sortedness, self entry,
// and reverse adjacency. Per-row flags are consumed by the deterministic BFS.
@compute @workgroup_size(64)
fn validate_rows(@builtin(global_invocation_id) gid:vec3<u32>){
    let i=gid.x;
    if(i>=cfg.vertices){return;}
    let mark=mark_offset();
    dst[mark+i]=1u;
    if(!valid_header() || i>=src[0]){return;}
    let n=src[0];let nnz=src[1];let nb=neighbor_offset();
    let start=src[ROW+i];let end=src[ROW+i+1u];
    if(start>=end || end>nnz){return;}
    var self_found=false;
    for(var j=start;j<end;j++){
        let v=src[nb+j];
        if(v>=n){return;}
        if(j>start){if(src[nb+j-1u]>=v){return;}}
        if(v==i){self_found=true;}
        let a=src[ROW+v];let b=src[ROW+v+1u];
        if(a>=b || b>nnz){return;}
        var lo=a;var hi=b;
        while(lo<hi){
            let mid=lo+(hi-lo)/2u;
            if(src[nb+mid]<i){lo=mid+1u;}else{hi=mid;}
        }
        if(lo==b){return;}
        if(src[nb+lo]!=i){return;}
    }
    if(self_found){dst[mark+i]=0u;}
}

// Connected components have independent exact greedy BFS histories.
// The atomic forest always hooks a larger root to a smaller root.
// Each component then runs its own ordered bounded BFS concurrently;
// global cluster IDs are compacted by seed order to match the CPU.
@group(0) @binding(3) var<storage,read_write> work:array<atomic<u32>>;
fn cp(v:u32)->u32{return v;}
fn ch(v:u32)->u32{return cfg.vertices+v;}
fn cl(v:u32)->u32{return 2u*cfg.vertices+v;}
fn cq(v:u32)->u32{return 3u*cfg.vertices+v;}
fn cc(v:u32)->u32{return 4u*cfg.vertices+v;}
fn cd(v:u32)->u32{return 5u*cfg.vertices+v;}
fn cluster_error()->u32{return 6u*cfg.vertices;}
fn large_count()->u32{return cluster_error()+1u;}
fn cluster_blocks()->u32{return (cfg.vertices+63u)/64u;}
fn block_at(b:u32)->u32{return cluster_error()+2u+b*3u;}
fn component_root(v:u32)->u32{
    var r=v;
    loop{let p=atomicLoad(&work[cp(r)]);if(p==r){return r;}let g=atomicLoad(&work[cp(p)]);atomicMin(&work[cp(r)],g);r=g;}
    return r;
}
fn component_join(a:u32,b:u32){
    loop{
        let x=component_root(a);let y=component_root(b);
        if(x==y){return;}
        let hi=max(x,y);let lo=min(x,y);
        let result=atomicCompareExchangeWeak(&work[cp(hi)],hi,lo);
        if(result.exchanged){return;}
    }
}
@compute @workgroup_size(1)
fn cluster_begin(){
    dst[0]=0u;dst[1]=0u;dst[2]=1u;dst[3]=0u;
    atomicStore(&work[cluster_error()],0u);
    atomicStore(&work[large_count()],0u);
    if(valid_header()){dst[2]=0u;}
}
@compute @workgroup_size(64)
fn component_init(@builtin(global_invocation_id) id:vec3<u32>){
    let v=id.x;
    if(v>=cfg.vertices){return;}
    atomicStore(&work[cp(v)],v);
    atomicStore(&work[ch(v)],INVALID);
    atomicStore(&work[cl(v)],INVALID);
    atomicStore(&work[cq(v)],INVALID);
    atomicStore(&work[cc(v)],0u);
    atomicStore(&work[cd(v)],0u);
    dst[ids_offset()+v]=INVALID;
    if(dst[2]==0u && v<src[0] && dst[mark_offset()+v]!=0u){
        atomicStore(&work[cluster_error()],1u);
    }
}
fn component_valid()->bool{return dst[2]==0u && atomicLoad(&work[cluster_error()])==0u;}
@compute @workgroup_size(64)
fn component_union(@builtin(global_invocation_id) id:vec3<u32>){
    let v=id.x;
    if(!component_valid() || v>=src[0] || cfg.cluster_size==1u){return;}
    for(var k=src[ROW+v];k<src[ROW+v+1u];k++){
        let u=src[neighbor_offset()+k];
        if(u<v){component_join(v,u);}
    }
}
@compute @workgroup_size(64)
fn component_collect(@builtin(global_invocation_id) id:vec3<u32>){
    let v=id.x;
    if(!component_valid() || v>=src[0] || cfg.cluster_size==1u){return;}
    let r=component_root(v);
    atomicStore(&work[cl(v)],atomicExchange(&work[ch(r)],v));
    atomicAdd(&work[cc(r)],1u);
}
fn next_member(v:u32)->u32{return atomicLoad(&work[cl(v)]);}
fn set_member(v:u32,next:u32){atomicStore(&work[cl(v)],next);}
// Bottom-up linked-list merge sort, O(component_size log component_size).
// A component invocation owns its list exclusively.
fn sorted_component(first:u32)->u32{
    var list=first;var width=1u;
    loop{
        var p=list;var head=INVALID;var tail=INVALID;var merges=0u;
        while(p!=INVALID){
            merges++;
            var q=p;var left=0u;
            for(var k=0u;k<width && q!=INVALID;k++){left++;q=next_member(q);}
            var right=width;
            while(left>0u || (right>0u && q!=INVALID)){
                var e=INVALID;
                if(left==0u){e=q;q=next_member(q);right--;}
                else if(right==0u || q==INVALID){e=p;p=next_member(p);left--;}
                else if(p<=q){e=p;p=next_member(p);left--;}
                else{e=q;q=next_member(q);right--;}
                if(tail==INVALID){head=e;}else{set_member(tail,e);}
                tail=e;
            }
            p=q;
        }
        if(tail!=INVALID){set_member(tail,INVALID);}
        list=head;
        if(merges<=1u){return list;}
        width*=2u;
    }
    return list;
}
@compute @workgroup_size(64)
fn assign_components(@builtin(global_invocation_id) id:vec3<u32>){
    let root=id.x;
    if(!component_valid() || root>=src[0]){return;}
    if(cfg.cluster_size==1u){
        dst[ids_offset()+root]=root;
        atomicStore(&work[cc(root)],1u);
        atomicStore(&work[cd(root)],src[ROW+root+1u]-src[ROW+root]);
        return;
    }
    let first=atomicLoad(&work[ch(root)]);
    if(first==INVALID){return;}
    let size=atomicLoad(&work[cc(root)]);
    if(size>=64u){
        // The atomic forest is no longer needed. Reuse its first words as
        // a dense list of large component roots; all roots remain independent.
        let slot=atomicAdd(&work[large_count()],1u);
        atomicStore(&work[cp(slot)],root);
        return;
    }
    let ids=ids_offset();let nb=neighbor_offset();
    var seed=sorted_component(first);
    while(seed!=INVALID){
        if(dst[ids+seed]!=INVALID){seed=next_member(seed);continue;}
        dst[ids+seed]=seed;
        var count=1u;var budget=src[ROW+seed+1u]-src[ROW+seed];
        var head=seed;var tail=seed;
        while(head!=INVALID && count<cfg.cluster_size){
            for(var j=src[ROW+head];j<src[ROW+head+1u];j++){
                if(count>=cfg.cluster_size){break;}
                let v=src[nb+j];
                if(dst[ids+v]==INVALID){
                    dst[ids+v]=seed;
                    atomicStore(&work[cq(tail)],v);tail=v;count++;
                    budget+=src[ROW+v+1u]-src[ROW+v];
                }
            }
            head=atomicLoad(&work[cq(head)]);
        }
        atomicStore(&work[cc(seed)],count);
        atomicStore(&work[cd(seed)],budget);
        seed=next_member(seed);
    }
}
var<workgroup> seed_prefix:array<vec3<u32>,64>;
fn seed_scan(lane:u32,value:vec3<u32>)->vec3<u32>{
    seed_prefix[lane]=value;workgroupBarrier();
    for(var step=1u;step<64u;step*=2u){
        var left=vec3<u32>(0u);
        if(lane>=step){left=seed_prefix[lane-step];}
        let current=seed_prefix[lane];
        workgroupBarrier();seed_prefix[lane]=current+left;workgroupBarrier();
    }
    return seed_prefix[lane];
}
// A large connected component gets an entire workgroup. Greedy seed order
// is still exact, but eligibility, rank, queue linking and assignment of
// each batch of up to 64 sorted neighbors run cooperatively.
var<workgroup> coop_n:u32;
var<workgroup> coop_seed:u32;
var<workgroup> coop_head:u32;
var<workgroup> coop_tail:u32;
var<workgroup> coop_count:u32;
var<workgroup> coop_budget:u32;
var<workgroup> coop_begin:u32;
var<workgroup> coop_end:u32;
var<workgroup> coop_selected:array<u32,64>;

@compute @workgroup_size(64)
fn assign_large_components(@builtin(local_invocation_index) lane:u32,
    @builtin(workgroup_id) g:vec3<u32>,@builtin(num_workgroups) groups:vec3<u32>){
    if(lane==0u){coop_n=select(0u,atomicLoad(&work[large_count()]),component_valid());}
    let n=workgroupUniformLoad(&coop_n);
    let ids=ids_offset();let nb=neighbor_offset();
    for(var job=g.x;job<n;job+=groups.x){
        if(lane==0u){
            let root=atomicLoad(&work[cp(job)]);
            coop_seed=sorted_component(atomicLoad(&work[ch(root)]));
        }
        loop{
            if(lane==0u){
                while(coop_seed!=INVALID && dst[ids+coop_seed]!=INVALID){
                    coop_seed=next_member(coop_seed);
                }
                if(coop_seed!=INVALID){
                    dst[ids+coop_seed]=coop_seed;
                    coop_count=1u;
                    coop_budget=src[ROW+coop_seed+1u]-src[ROW+coop_seed];
                    coop_head=coop_seed;coop_tail=coop_seed;
                }
            }
            let seed=workgroupUniformLoad(&coop_seed);
            storageBarrier();
            if(seed==INVALID){break;}
            loop{
                let head=workgroupUniformLoad(&coop_head);
                let initial_count=workgroupUniformLoad(&coop_count);
                if(head==INVALID || initial_count>=cfg.cluster_size){break;}
                if(lane==0u){coop_begin=src[ROW+head];coop_end=src[ROW+head+1u];}
                let begin=workgroupUniformLoad(&coop_begin);
                let end=workgroupUniformLoad(&coop_end);
                for(var row=begin;row<end;row+=64u){
                    let count=workgroupUniformLoad(&coop_count);
                    if(count>=cfg.cluster_size){break;}
                    let old_tail=workgroupUniformLoad(&coop_tail);
                    var v=INVALID;
                    var eligible=0u;
                    if(row+lane<end){
                        v=src[nb+row+lane];
                        if(dst[ids+v]==INVALID){eligible=1u;}
                    }
                    // All neighbor tests complete before any lane assigns.
                    let rank=seed_scan(lane,vec3<u32>(eligible,0u,0u)).x;
                    let available=seed_prefix[63u].x;
                    let take=min(available,cfg.cluster_size-count);
                    let selected=eligible!=0u && rank<=take;
                    if(selected){coop_selected[rank-1u]=v;}
                    workgroupBarrier();storageBarrier();
                    if(selected){
                        var previous=old_tail;
                        if(rank>1u){previous=coop_selected[rank-2u];}
                        atomicStore(&work[cq(previous)],v);
                        dst[ids+v]=seed;
                    }
                    storageBarrier();workgroupBarrier();
                    if(lane==0u && take>0u){
                        coop_tail=coop_selected[take-1u];
                        coop_count+=take;
                        for(var k=0u;k<take;k++){
                            let member=coop_selected[k];
                            coop_budget+=src[ROW+member+1u]-src[ROW+member];
                        }
                    }
                    workgroupBarrier();
                }
                if(lane==0u){coop_head=atomicLoad(&work[cq(head)]);}
                workgroupBarrier();
            }
            if(lane==0u){
                atomicStore(&work[cc(seed)],coop_count);
                atomicStore(&work[cd(seed)],coop_budget);
                coop_seed=next_member(seed);
            }
            storageBarrier();workgroupBarrier();
        }
    }
}

fn get_block(b:u32)->vec3<u32>{
    let at=block_at(b);
    return vec3<u32>(atomicLoad(&work[at]),atomicLoad(&work[at+1u]),atomicLoad(&work[at+2u]));
}
fn put_block(b:u32,value:vec3<u32>){
    let at=block_at(b);
    atomicStore(&work[at],value.x);atomicStore(&work[at+1u],value.y);atomicStore(&work[at+2u],value.z);
}
@compute @workgroup_size(64)
fn cluster_scan_local(@builtin(global_invocation_id) id:vec3<u32>,@builtin(local_invocation_index) lane:u32,@builtin(workgroup_id) g:vec3<u32>){
    let v=id.x;var value=vec3<u32>(0u);
    if(component_valid() && v<src[0]){
        let count=atomicLoad(&work[cc(v)]);
        value=vec3<u32>(select(0u,1u,count!=0u),count,atomicLoad(&work[cd(v)]));
    }
    let sum=seed_scan(lane,value);
    var offset=vec3<u32>(0u);
    if(lane>0u){offset=seed_prefix[lane-1u];}
    if(v<cfg.vertices){
        atomicStore(&work[cp(v)],offset.x);atomicStore(&work[ch(v)],offset.y);atomicStore(&work[cl(v)],offset.z);
    }
    if(lane==63u){put_block(g.x,sum);}
}
@compute @workgroup_size(64)
fn cluster_scan_totals(@builtin(local_invocation_index) lane:u32){
    let valid=component_valid();
    let blocks=cluster_blocks();let chunk=(blocks+63u)/64u;
    let begin=min(lane*chunk,blocks);let end=min(begin+chunk,blocks);
    var sum=vec3<u32>(0u);
    for(var b=begin;b<end;b++){sum+=get_block(b);}
    let inclusive=seed_scan(lane,sum);
    var offset=vec3<u32>(0u);
    if(lane>0u){offset=seed_prefix[lane-1u];}
    storageBarrier();
    for(var b=begin;b<end;b++){
        let value=get_block(b);put_block(b,offset);offset+=value;
    }
    if(lane==63u){
        if(!valid || inclusive.x==0u || inclusive.y!=src[0] || inclusive.z!=src[1]){
            dst[2]=1u;return;
        }
        dst[0]=inclusive.x;dst[3]=inclusive.y;
        dst[members_offset()+inclusive.x]=inclusive.y;
    }
}
@compute @workgroup_size(64)
fn cluster_scatter(@builtin(global_invocation_id) id:vec3<u32>){
    let seed=id.x;
    if(dst[2]!=0u || seed>=src[0]){return;}
    let count=atomicLoad(&work[cc(seed)]);
    if(count==0u){return;}
    let offset=get_block(seed/64u)+vec3<u32>(
        atomicLoad(&work[cp(seed)]),atomicLoad(&work[ch(seed)]),atomicLoad(&work[cl(seed)]));
    let c=offset.x;
    dst[members_offset()+c]=offset.y;
    dst[mark_offset()+c]=offset.z;
    dst[inv_offset()+c]=bitcast<u32>(1.0/f32(count));
    var v=seed;
    for(var i=0u;i<count;i++){
        dst[queue_offset()+offset.y+i]=v;
        dst[ids_offset()+v]=c;
        v=atomicLoad(&work[cq(v)]);
    }
}

// One invocation owns one cluster's scratch interval. Sorted insertion
// deduplicates neighbor cluster IDs without global atomics or hash collisions.
@compute @workgroup_size(64)
fn quotient_rows(@builtin(global_invocation_id) gid:vec3<u32>){
    let c=gid.x;
    if(dst[2]!=0u || c>=dst[0]){return;}
    let nb=neighbor_offset();let ids=ids_offset();let q=queue_offset();
    let mark=mark_offset();let members=members_offset();
    let first=scratch_offset()+dst[mark+c];
    var used=0u;
    for(var k=dst[members+c];k<dst[members+c+1u];k++){
        let u=dst[q+k];
        for(var j=src[ROW+u];j<src[ROW+u+1u];j++){
            let other=dst[ids+src[nb+j]];
            var lo=0u;var hi=used;
            while(lo<hi){
                let mid=lo+(hi-lo)/2u;
                if(dst[first+mid]<other){lo=mid+1u;}else{hi=mid;}
            }
            if(lo<used){if(dst[first+lo]==other){continue;}}
            var at=used;
            while(at>lo){dst[first+at]=dst[first+at-1u];at--;}
            dst[first+lo]=other;used++;
        }
    }
    dst[ROW+c+1u]=used;
}

// Hierarchical inclusive scan, with the old BFS queue reused for one
// sum per block. Membership traversal is finished before this phase.
// Each pass is separated by a dispatch boundary, so no inter-group
// spinlocks, subgroup-size dependencies or global atomics are needed.
var<workgroup> prefix: array<u32,64>;

fn scan_add(a:u32,b:u32)->u32 {
    if(a>cfg.neighbors || b>cfg.neighbors){return INVALID;}
    if(a>cfg.neighbors-b){return INVALID;}
    return a+b;
}

fn scan_shared(lane:u32,value:u32)->u32 {
    prefix[lane]=value;
    workgroupBarrier();
    for(var step=1u;step<64u;step*=2u){
        var left=0u;
        if(lane>=step){left=prefix[lane-step];}
        let current=prefix[lane];
        workgroupBarrier();
        prefix[lane]=scan_add(current,left);
        workgroupBarrier();
    }
    return prefix[lane];
}

@compute @workgroup_size(64)
fn scan_rows_local(@builtin(global_invocation_id) gid:vec3<u32>,
                   @builtin(local_invocation_index) lane:u32,
                   @builtin(workgroup_id) group:vec3<u32>){
    let c=gid.x;
    let row_live=dst[2]==0u && c<dst[0] && c<cfg.vertices;
    var count=0u;
    if(row_live){
        count=dst[ROW+c+1u];
        if(count==0u){count=INVALID;}
    }
    let sum=scan_shared(lane,count);
    if(row_live){dst[ROW+c+1u]=sum;}
    // The full capacity dispatch also initializes the inactive blocks.
    if(lane==63u){dst[queue_offset()+group.x]=sum;}
}

// Scan block totals cooperatively. Each lane handles a contiguous
// range of blocks, then scans the 64 range totals. This keeps the
// worst-case serial span bounded by ceil(capacity/4096), not capacity.
@compute @workgroup_size(64)
fn scan_block_totals(@builtin(local_invocation_index) lane:u32){
    let valid=dst[2]==0u;
    let blocks=(cfg.vertices+63u)/64u;
    let per_lane=(blocks+63u)/64u;
    let begin=min(lane*per_lane,blocks);
    let end=min(begin+per_lane,blocks);
    let q=queue_offset();
    var sum=0u;
    if(valid){
        for(var b=begin;b<end;b++){sum=scan_add(sum,dst[q+b]);}
    }
    let inclusive=scan_shared(lane,sum);
    var offset=0u;
    if(lane>0u){offset=prefix[lane-1u];}
    let total=prefix[63u];
    // Ensure every lane has read the initial status and all block
    // sums before any lane writes offsets or the new status.
    storageBarrier();
    if(valid && total!=INVALID){
        for(var b=begin;b<end;b++){
            let value=dst[q+b];
            dst[q+b]=offset;
            offset=scan_add(offset,value);
        }
    }
    if(lane==63u && valid){
        if(inclusive==INVALID){dst[2]=2u;}
        else{dst[ROW]=0u;dst[1]=total;}
    }
}

@compute @workgroup_size(64)
fn scan_rows_offsets(@builtin(global_invocation_id) gid:vec3<u32>,
                     @builtin(workgroup_id) group:vec3<u32>){
    let c=gid.x;
    if(dst[2]!=0u || c>=dst[0] || c>=cfg.vertices){return;}
    dst[ROW+c+1u]+=dst[queue_offset()+group.x];
}


@compute @workgroup_size(64)
fn fill_rows(@builtin(global_invocation_id) gid:vec3<u32>){
    let c=gid.x;
    if(dst[2]!=0u || c>=dst[0]){return;}
    let first=scratch_offset()+dst[mark_offset()+c];
    let begin=dst[ROW+c];let end=dst[ROW+c+1u];
    for(var k=begin;k<end;k++){dst[neighbor_offset()+k]=dst[first+k-begin];}
}
