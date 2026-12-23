// Ordered after raster classification. The indirect consumer binds no writable
// alias of its INDIRECT buffer. count==0 writes the legal command (0,1,1).
@group(0) @binding(0) var<storage,read> jobs:array<u32>;
@group(0) @binding(1) var<storage,read_write> command:array<u32,3>;
@compute @workgroup_size(1)
fn cs_gi_miss_args(){
    command[0]=(jobs[0]+63u)/64u;
    command[1]=1u;
    command[2]=1u;
}
