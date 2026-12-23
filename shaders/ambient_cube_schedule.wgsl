// The list only contains physically dirty cells of the active absolute lattice.
// One 32-lane workgroup preserves deterministic order without CPU readback or atomics.
#import "ambient_cube.wgsl"
@group(1) @binding(14) var<storage,read> scheduled_table:AcTable;
@group(1) @binding(15) var<storage,read_write> scheduled_slots:array<u32,32>;
@group(1) @binding(16) var<storage,read_write> indirect:array<u32,3>;
var<workgroup> present:array<u32,32>;
var<workgroup> count:u32;
@compute @workgroup_size(32)
fn compact_ambient_cube(@builtin(local_invocation_index) lane:u32) {
    if lane==0u {count=0u;}
    for(var block=0u;block<48u;block++){
        let base=workgroupUniformLoad(&count);
        if base>=32u {break;}
        let seq=((scheduled_table.header.y+block)%48u)*32u+lane;
        let level=seq%3u;
        let q=((seq/3u)*313u)&511u;
        let slot=level*512u+q;
        let xyz=vec3u(q&7u,(q>>3u)&7u,q>>6u);
        let lo=ac_lo(level);
        let cell=lo+vec3i((xyz-bitcast<vec3u>(lo))&vec3u(7u));
        let wanted=vec4i(cell,bitcast<i32>(scheduled_table.header.x));
        let flags=scheduled_table.probes[slot].flags;
        let dirty=any(scheduled_table.probes[slot].tag!=wanted) || (flags.z==0u && flags.w<AC_PASSES);
        present[lane]=u32(dirty);
        workgroupBarrier();
        var index=base;
        for(var i=0u;i<lane;i++){index+=present[i];}
        if dirty && index<32u {scheduled_slots[index]=slot;}
        if lane==31u {count=min(index+present[31],32u);}
        workgroupBarrier();
    }
    if lane==0u {indirect[0]=count;indirect[1]=1u;indirect[2]=1u;}
}
