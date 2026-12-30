// Input fragments have [0,1] device depth (Less) and a unique stable primitive token.
// Overrides keep physical storage and the native raster ABI on the same K.
override K: u32 = 4u;
override ID_LANES: u32 = 1u;
struct Config { width:u32, height:u32, draws:u32, capacity:u32 }
@group(0) @binding(0) var<storage,read_write> counts: array<atomic<u32>>;
@group(0) @binding(1) var<storage,read_write> graphon_hybrid_slots: array<atomic<u32>>;
@group(0) @binding(2) var<uniform> cfg: Config;
@group(0) @binding(3) var<storage,read> source_args: array<u32>;
@group(0) @binding(4) var<storage,read_write> output_args: array<u32>;
var<workgroup> tile_max: atomic<u32>;
var<workgroup> tile_overflow: atomic<u32>;

fn before(a:vec2u, b:vec2u) -> bool {
    return a.x > b.x || (a.x == b.x && a.y < b.y);
}
fn order_pixel(pixel:u32, n:u32) {
    var sorted: array<vec2u, 8>; // static private footprint; supported K <= 8
    var changed = false;
    for (var i=0u;i<n;i++) {
        let v = graphon_slot_read(pixel, i, K, ID_LANES);
        var j=i;
        while j > 0u {
            if !before(v,sorted[j-1u]) { break; }
            changed = true;
            sorted[j] = sorted[j-1u];
            j--;
        }
        sorted[j]=v;
    }
    // Rank replay translates logical ranks to this prefix. One-hit pixels and
    // already sorted prefixes need no slot writes or artificial empty records.
    if !changed { return; }
    if ID_LANES == 1u {
        for (var i=0u;i<n;i++) { graphon_slot_write(pixel, i, K, 1u, sorted[i]); }
        return;
    }
    // Rank is a separate pass with one invocation per pixel, so publish
    // COMPLETE ID words, not read-modify-writes. Unused lanes are irrelevant.
    let base = pixel * (K + K / ID_LANES);
    let bits = 32u / ID_LANES;
    for (var first=0u; first<n; first+=ID_LANES) {
        var packed = 0u;
        for (var lane=0u; lane<min(ID_LANES,n-first); lane++) {
            let v=sorted[first+lane];
            atomicStore(&graphon_hybrid_slots[base+first+lane],v.x);
            packed |= v.y << (lane * bits);
        }
        atomicStore(&graphon_hybrid_slots[base+K+first/ID_LANES],packed);
    }
}

@compute @workgroup_size(8,8,1)
fn cs_rank(@builtin(global_invocation_id) id:vec3u,@builtin(local_invocation_index) lane:u32) {
    // Atomics in workgroup storage start at zero per workgroup.
    if id.x < cfg.width && id.y < cfg.height {
        let p=id.y*cfg.width+id.x;
        let n=atomicLoad(&counts[4u+p]);
        if n>0u {
            atomicMax(&tile_max,n);
            if n>K {
                atomicAdd(&tile_overflow,1u);
            } else if n>1u {
                order_pixel(p,n);
            }
        }
    }
    workgroupBarrier();
    if lane==0u {
        let max_n=atomicLoad(&tile_max);
        if max_n>0u { atomicMax(&counts[1],max_n); }
        let over=atomicLoad(&tile_overflow);
        if over>0u {
            atomicStore(&counts[0],1u);
            atomicAdd(&counts[2],over);
        }
    }
}

@compute @workgroup_size(64,1,1)
fn cs_commands(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=max(1u,cfg.draws) { return; }
    let overflow=atomicLoad(&counts[0])!=0u;
    let active_depth=min(atomicLoad(&counts[1]),K);
    // Bank 0 uses the old, center-sorted draw schedule. Banks 1..K
    // are fragment ranks, aligned so the closest fragment is always last.
    for (var bank=0u;bank<=K;bank++){
        let enabled=select(!overflow && bank+active_depth>K,overflow,bank==0u);
        if id.x==0u {
            let at=4u*bank;
            output_args[at]=3u;
            output_args[at+1u]=select(0u,1u,enabled);
            output_args[at+2u]=0u;
            output_args[at+3u]=0u;
        }
        if id.x<cfg.draws {
            let src=5u*id.x;
            let dst=4u*(K+1u)+5u*(bank*cfg.capacity+id.x);
            output_args[dst]=source_args[src];
            output_args[dst+1u]=select(0u,source_args[src+1u],enabled);
            output_args[dst+2u]=source_args[src+2u];
            output_args[dst+3u]=source_args[src+3u];
            output_args[dst+4u]=source_args[src+4u];
        }
    }
}
