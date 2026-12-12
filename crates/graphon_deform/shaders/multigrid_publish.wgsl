
struct Config { capacity: u32, limit: u32, flags: u32, fp16: u32 }
@group(0) @binding(0) var<uniform> cfg: Config;
@group(0) @binding(1) var<storage, read> fine: array<u32>;
@group(0) @binding(2) var<storage, read> coarse: array<u32>;
@group(0) @binding(3) var<storage, read> supers: array<u32>;
@group(0) @binding(4) var<storage, read_write> nedo: array<u32>;
@group(0) @binding(5) var<storage, read_write> super_params: array<u32>;
@group(0) @binding(6) var<storage, read_write> args: array<u32>;
fn ceil_div(n: u32, d: u32) -> u32 {
    return n / d + select(0u, 1u, n % d != 0u);
}
fn put(slot: u32, x: u32) {
    args[slot*3u] = x;
    args[slot*3u+1u] = 1u;
    args[slot*3u+2u] = 1u;
}
@compute @workgroup_size(1)
fn publish(@builtin(global_invocation_id) id:vec3<u32>) {
    if(id.x!=0u){return;}
    var n = fine[0]; var c = coarse[0]; var s = supers[0];
    if (fine[2] != 0u || coarse[2] != 0u || supers[2] != 0u ||
        n == 0u || c == 0u || s == 0u || n > cfg.capacity ||
        c > n || s > c || coarse[3] != n || supers[3] != c) {
        n = 0u; c = 0u; s = 0u;
    }
    let v64 = ceil_div(n,64u);
    let c64 = ceil_div(c,64u);
    let s64 = ceil_div(s,64u);
    let clear = ceil_div(s,2u);
    let hops = (cfg.flags & 1u) != 0u;
    let update = (cfg.flags & 2u) != 0u;
    let encode = (cfg.flags & 4u) != 0u;
    nedo[0] = n; nedo[1] = v64; nedo[2] = c; nedo[3] = 0u;
    super_params[0] = c; super_params[1] = s; super_params[2] = cfg.fp16; super_params[3] = 0u;
    put(0u,v64);
    put(1u,select(v64,min(ceil_div(n,8u),cfg.limit),encode));
    put(2u,v64);
    put(3u,select(c64,min(ceil_div(c,8u),cfg.limit),hops));
    put(4u,clear);
    put(5u,c64);
    put(6u,select(s64,min(ceil_div(s,8u),cfg.limit),hops));
    put(7u,select(s64,min(ceil_div(s,8u),cfg.limit),hops));
    put(8u,c64);
    put(9u,select(c64,min(ceil_div(c,8u),cfg.limit),hops));
    put(10u,v64);
    put(11u,select(v64,min(ceil_div(n,8u),cfg.limit),update));
    put(12u,v64);
}

// Publish the committed packed CSR directly into native streams. A successful
// transaction drives these passes through its indirect scatter arguments.
// All unused capacity is also copied to retain the standalone publication ABI.
@group(0) @binding(7) var<storage, read_write> rows_out: array<u32>;
@group(0) @binding(8) var<storage, read_write> neighbors_out: array<u32>;
@group(0) @binding(9) var<storage, read_write> ids_out: array<u32>;
@group(0) @binding(10) var<storage, read_write> inverse_out: array<u32>;

fn copy_csr(i:u32, stride:u32) {
    var row=i;
    while(row<arrayLength(&rows_out)){
        rows_out[row]=fine[4u+row];
        row+=stride;
    }
    var edge=i;
    while(edge<arrayLength(&neighbors_out)){
        neighbors_out[edge]=fine[5u+cfg.capacity+edge];
        edge+=stride;
    }
}
@compute @workgroup_size(64)
fn copy_fine(@builtin(global_invocation_id) id:vec3<u32>,
             @builtin(num_workgroups) groups:vec3<u32>){
    copy_csr(id.x,groups.x*64u);
}
@compute @workgroup_size(64)
fn copy_level(@builtin(global_invocation_id) id:vec3<u32>,
              @builtin(num_workgroups) groups:vec3<u32>){
    let stride=groups.x*64u;
    copy_csr(id.x,stride);
    let offset=5u+cfg.capacity+arrayLength(&neighbors_out);
    var i=id.x;
    while(i<cfg.capacity){
        ids_out[i]=fine[offset+i];
        inverse_out[i]=fine[offset+cfg.capacity+i];
        i+=stride;
    }
}
