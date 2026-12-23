// Input fragments have [0,1] device depth (Less) and a unique stable primitive token.
// Overrides keep physical storage and the native raster ABI on the same K.
override K: u32 = 4u;
struct Config { width:u32, height:u32, draws:u32, capacity:u32 }
@group(0) @binding(0) var<storage,read_write> counts: array<atomic<u32>>;
@group(0) @binding(1) var<storage,read_write> slots: array<vec2u>;
@group(0) @binding(2) var<uniform> cfg: Config;
@group(0) @binding(3) var<storage,read> source_args: array<u32>;
@group(0) @binding(4) var<storage,read_write> output_args: array<u32>;
var<workgroup> tile_max: atomic<u32>;
var<workgroup> tile_overflow: atomic<u32>;

fn before(a:vec2u, b:vec2u) -> bool {
    return a.x > b.x || (a.x == b.x && a.y < b.y);
}
fn order_pixel(base:u32, n:u32) {
    var sorted: array<vec2u, 8>; // static private footprint; supported K <= 8
    for (var i=0u;i<n;i++) {
        let v = slots[base+i];
        var j=i;
        while j > 0u {
            if !before(v,sorted[j-1u]) { break; }
            sorted[j] = sorted[j-1u];
            j--;
        }
        sorted[j]=v;
    }
    let empty=K-n;
    for (var i=0u;i<empty;i++) { slots[base+i]=vec2u(0xffffffffu); }
    for (var i=0u;i<n;i++) { slots[base+empty+i]=sorted[i]; }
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
            } else {
                order_pixel(p*K,n);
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
