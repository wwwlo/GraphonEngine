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

// Exact first-unassigned-seed, bounded BFS membership policy of the CPU
// oracle. The queue is also the contiguous per-cluster membership list.
// This inherently order-dependent phase remains serial. The expensive row
// validation and quotient adjacency work are separate parallel passes.
@compute @workgroup_size(1)
fn assign_clusters(){
    dst[0]=0u;dst[1]=0u;dst[2]=1u;dst[3]=0u;
    if(!valid_header()){return;}
    let n=src[0];
    let nb=neighbor_offset();let ids=ids_offset();let inv=inv_offset();
    let q=queue_offset();let mark=mark_offset();let members=members_offset();
    for(var i=0u;i<n;i++){
        if(dst[mark+i]!=0u){return;}
        dst[ids+i]=INVALID;
    }
    var clusters=0u;var tail=0u;var budget=0u;
    for(var seed=0u;seed<n;seed++){
        if(dst[ids+seed]!=INVALID){continue;}
        let begin=tail;
        dst[members+clusters]=begin;
        dst[q+tail]=seed;tail++;
        dst[ids+seed]=clusters;
        var head=begin;
        while(head<tail && tail-begin<cfg.cluster_size){
            let u=dst[q+head];head++;
            for(var j=src[ROW+u];j<src[ROW+u+1u];j++){
                if(tail-begin>=cfg.cluster_size){break;}
                let v=src[nb+j];
                if(dst[ids+v]==INVALID){
                    dst[ids+v]=clusters;dst[q+tail]=v;tail++;
                }
            }
        }
        dst[inv+clusters]=bitcast<u32>(1.0/f32(tail-begin));
        // Reserve disjoint scratch intervals using the exact sum of member
        // degrees. Their total is nnz, so no dense CxC allocation is needed.
        dst[mark+clusters]=budget;
        for(var k=begin;k<tail;k++){
            let u=dst[q+k];
            budget+=src[ROW+u+1u]-src[ROW+u];
        }
        clusters++;
    }
    if(tail!=n || budget!=src[1]){return;}
    dst[members+clusters]=tail;
    dst[0]=clusters;dst[3]=n;dst[2]=0u;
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
