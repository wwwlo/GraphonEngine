#import "ambient_cube.wgsl"
@group(1) @binding(14) var<storage,read> ambient:AcTable;
struct AcLookup { light:vec3f, weight:f32, level:u32, donors:u32 }
fn ac_visible(p:AcProbe, origin:vec3f, receiver:vec3f, normal:vec3f)->bool {
    let delta=receiver-origin;
    if (p.flags.x&(1u<<ac_octant(delta)))==0u {return true;}
    // First-eight blockers can disprove visibility even when the candidate list overflowed.
    // They never prove visibility of the missing tail: the Hybrid path falls back to the full BVH.
    let overflow=p.flags.y>AC_CANDIDATES;
    if overflow && !GE_HYBRID_RAY {return false;}
    for(var i=0u;i<min(p.flags.y,AC_CANDIDATES);i++){
        if ac_blocks(p.ids[i],origin,delta,normal){return false;}
    }
    if overflow {return ac_overflow_visible(origin,delta);}
    return true;
}
fn ac_lookup(world:vec3f,n:vec3f)->AcLookup {
    var result:AcLookup;
    if ambient.header.x==0u {return result;}
    let near=bitcast<f32>(ambient.header.z);
    let far_mix=smoothstep(near,near+2.0,distance(world,frame.camera_pos.xyz));
    if far_mix<=0.0 {return result;}
    var remaining=1.0;var total=0.0;
    var check_receiver=GE_HYBRID_RAY;
    for(var level=0u;level<3u;level++){
        let step=ac_step(level); let q=world/step-0.5;let lo=vec3f(ac_lo(level));
        let margin=min(q-lo,lo+7.0-q);
        let taper=clamp(min(margin.x,min(margin.y,margin.z)),0.0,1.0);
        if taper<=0.0 {continue;}
        // At most once, after Near and actual cascade support, before donor tests.
        if check_receiver {
            check_receiver=false;
            if ac_receiver_in_sphere(world) {return result;}
        }
        let cell=vec3i(floor(q));let f=fract(q);var w_sum=0.0;var e=vec3f(0);var donors=0u;var confidence=0.0;
        for(var i=0u;i<8u;i++){
            let v=ac_corner(i);let c=cell+vec3i(v);let idx=ac_slot(c,level);
            let weights=select(1.0-f,f,v!=vec3u(0));
            let w=weights.x*weights.y*weights.z;
            if w<=0.00001 || any(ambient.probes[idx].tag!=vec4i(c,bitcast<i32>(ambient.header.x))) {continue;}
            let p=ambient.probes[idx];
            let choice=select(0u,(p.flags.x>>8u)&7u,GE_HYBRID_RAY);
            if p.flags.w==0u || p.flags.z!=0u || choice>6u {continue;}
            let origin=ac_position(ac_center(c,step),step,choice);let delta=origin-world;
            // Trust donors on the receiving side. Smooth the tangent transition.
            let oriented=w*clamp(0.5+2.0*dot(delta,n)/step,0.0,1.0);
            if oriented<=0.00001 {continue;}
            if !ac_visible(p,origin,world,n) {continue;}
            confidence+=oriented*(f32(min(p.flags.w,AC_PASSES))/f32(AC_PASSES));
            e+=ac_eval(p,n)*oriented; w_sum+=oriented; donors++;
        }
        if w_sum<=0.03 {continue;}
        let mass=select(1.0,clamp(confidence/w_sum,0.,1.),GE_HYBRID_RAY);
        let share=remaining*taper*smoothstep(0.03,0.23,w_sum)*mass;
        result.light+=share*(e/w_sum);
        if share>0.001 && result.level==0u {result.level=level+1u;}
        result.donors+=donors; total+=share;remaining=max(0.0,1.0-total);
        if remaining<0.00001 {break;}
    }
    if total>0.00001 {
        result.light/=total;result.weight=far_mix*clamp(total,0.0,1.0);
    }
    return result;
}
