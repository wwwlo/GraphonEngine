#import "ambient_cube.wgsl"
#import "ambient_cube_job.wgsl"
@group(1) @binding(14) var<storage, read_write> ambient_out:AcTable;
var<workgroup> integration_pass:u32;
var<workgroup> placement_choice:u32;
var<workgroup> incident:array<vec4f,64>;
var<workgroup> directions:array<vec4f,64>;

// Project the world-space box on the object's local axes. False is proof of
// separation. False positives merely require a bounded segment test at lookup.
fn ac_overlap(id:u32,center:vec3f,half:f32)->bool {
    let ns=u32(proxies[0].x);
    if id<ns {
        let s=proxies[1u+id]; let v=max(abs(center-s.xyz)-vec3f(half),vec3f(0));
        return dot(v,v)<=s.w*s.w;
    }
    let slot=1u+ns+(id-ns)*4u;
    if proxy_terrain_tile(slot)!=0u {return proxy_terrain_bounds_overlap(slot,center,half);}
    let inv=ac_inv(id,ns);
    let extent=(abs(inv[0].xyz)+abs(inv[1].xyz)+abs(inv[2].xyz))*half;
    return all(abs((inv*vec4f(center,1)).xyz)<=vec3f(0.5)+extent);
}
fn ac_classify_at(cell:vec3i,level:u32,epoch:i32,choice:u32)->AcProbe {
    var p:AcProbe;
    p.tag=vec4i(cell,epoch);
    let step=ac_step(level); let center=ac_center(cell,step);
    let origin=ac_position(center,step,choice);
    let near_certified=ac_placement_witness(origin);
    let h=proxies[0]; if h.z==0.0 {return p;}
    let base=1u+u32(h.x)+4u*u32(h.y);
    // Geometry certificate covers every possible interpolation segment in this
    // convex support, not only the six integration directions.
    var stack:array<u32,48>; stack[0]=0u;var sp=1u;
    let extent=vec3f(step+0.0003);
    while sp>0u {
        sp--; let node=stack[sp];let a=proxies[base+node*2u];let b=proxies[base+node*2u+1u];
        let support=all(center+extent>=a.xyz) && all(center-extent<=b.xyz);
        // A probe below a height field is underground even below its tile AABB.
        let column=proxy_has_terrain(h) && all(origin.xz>=a.xz)
            && all(origin.xz<=b.xz) && origin.y<=b.y;
        if !support && !column {continue;}
        if a.w>=0.0 {
            if sp+2u>48u {p.flags.z=3u;return p;}
            stack[sp]=u32(b.w);stack[sp+1u]=proxy_left_child(node,a.w);sp+=2u;continue;
        }
        let ids=vec4u(proxies[base+node*2u+2u]);
        for(var i=0u;i<u32(b.w);i++){
            let id=ids[i]; var tile=0u;
            if id>=u32(h.x) {tile=proxy_terrain_tile(1u+u32(h.x)+4u*(id-u32(h.x)));}
            if tile!=0u && (ac_tile_invalid(tile) || (column && terrain_reuse_blocked(tile,origin))
                || (support && !near_certified && terrain_near(tile,origin,AC_PLACEMENT_CLEARANCE))) {
                p.flags.z=4u; p.ids[0]=id; return p;
            }
            if !support || !ac_overlap(id,center,step+0.0003){continue;}
            // The shading marcher has a 1 cm minimum positive root. Reject donors
            // this close to or inside a proxy, including the inside-sphere case.
            if tile==0u && ac_overlap(id,origin,AC_PLACEMENT_CLEARANCE) {
                p.flags.z=select(2u,1u,id<u32(h.x)); // diagnostic: sphere or OBB
                p.ids[0]=id;return p;
            }
            if p.flags.y<AC_CANDIDATES {p.ids[p.flags.y]=id;}
            p.flags.y=min(p.flags.y+1u,AC_CANDIDATES+1u);
            // The whole interpolation region stays inside the anchor-centred support,
            // but its octants no longer line up with a relocated ray origin.
            if choice!=0u {p.flags.x=255u;continue;}
            for(var k=0u;k<8u;k++){
                if (p.flags.x&(1u<<k))!=0u {continue;}
                let oct=center+(vec3f(ac_corner(k))-0.5)*step;
                if ac_overlap(id,oct,0.5*step+0.0003) {p.flags.x|=1u<<k;}
            }
        }
    }
    p.flags.x|=choice<<8u;
    return p;
}
fn ac_classify(cell:vec3i,level:u32,epoch:i32)->AcProbe {
    let center=ac_classify_at(cell,level,epoch,0u);
    if !GE_HYBRID_RAY || center.flags.z==0u || center.flags.z==3u {return center;}
    // Bounded, deterministic and residency-independent. None free => no donor.
    let step=ac_step(level);let anchor=ac_center(cell,step);
    var blocker=center.ids[0];var kind=center.flags.z;
    for(var choice=1u;choice<=6u;choice++) {
        // The last analytic blocker can cheaply eliminate other candidates inside
        // the same large grass sphere or box. A negative result still needs all geometry.
        if (kind==1u || kind==2u) && ac_overlap(blocker,ac_position(anchor,step,choice),AC_PLACEMENT_CLEARANCE) {continue;}
        let p=ac_classify_at(cell,level,epoch,choice);
        if p.flags.z==0u {return p;}
        blocker=p.ids[0];kind=p.flags.z;
    }
    return center;
}
// Antipodal, equal-solid-angle paired directions; four deterministic rotations.
// Normalisation per face reproduces a constant environment exactly at every pass.
fn ac_direction(lane:u32,batch:u32)->vec3f {
    let pair=lane>>1u;
    let z=(f32(pair)+0.5)/32.0;
    let phi=6.28318530718*fract(f32(pair)*0.61803398875+f32(batch)*0.38196601125);
    let r=sqrt(1.0-z*z);
    var v=vec3f(r*cos(phi),r*sin(phi),z);
    // Tilt the pole as well as rotating the azimuth.
    let a=f32(batch)*1.246;
    v=vec3f(v.x,cos(a)*v.y-sin(a)*v.z,sin(a)*v.y+cos(a)*v.z);
    return select(v,-v,(lane&1u)!=0u);
}
@compute @workgroup_size(64)
fn update_ambient_cube(@builtin(workgroup_id) group:vec3u,@builtin(local_invocation_index) lane:u32) {
    let slot=ac_update_slot(group.x,ambient_out.header.y);
    let lod=slot/AC_STRIDE_LEVEL; let q=slot%AC_STRIDE_LEVEL;
    let xyz=vec3u(q&7u,(q>>3u)&7u,q>>6u);
    let lo=ac_lo(lod);let cell=lo+vec3i((xyz-bitcast<vec3u>(lo))&vec3u(7u));
    let tag=vec4i(cell,bitcast<i32>(ambient_out.header.x));
    if lane==0u {
        if any(ambient_out.probes[slot].tag!=tag) {
            let geometry=ac_classify(cell,lod,tag.w);
            // Metadata exclusively belongs to lane zero. Do not copy the whole
            // struct here: that would race the six independent face writers.
            ambient_out.probes[slot].tag=geometry.tag;
            ambient_out.probes[slot].flags=geometry.flags;
            for(var i=0u;i<AC_CANDIDATES;i++){ambient_out.probes[slot].ids[i]=geometry.ids[i];}
        }
        let flags=ambient_out.probes[slot].flags;
        placement_choice=(flags.x>>8u)&7u;
        integration_pass=select(flags.w,AC_PASSES,flags.z!=0u);
    }
    let batch=workgroupUniformLoad(&integration_pass);
    if batch>=AC_PASSES {return;}
    // Metadata was produced only by lane zero. Pass and position placement through
    // workgroup memory, not a racy cross-invocation read of storage in this dispatch.
    let step=ac_step(lod);var origin=ac_center(cell,step);
    if GE_HYBRID_RAY { origin=ac_position(origin,step,workgroupUniformLoad(&placement_choice)); }
    let rd=ac_direction(lane,batch);
    let sample=ac_incident(origin,rd,frame.ssrtgi_quality.y);
    let finite=all(abs(sample.rgb)<vec3f(1e29));
    incident[lane]=vec4f(select(vec3f(0),max(sample.rgb,vec3f(0)),finite),select(0.,sample.w,finite));
    directions[lane]=vec4f(rd,0);
    workgroupBarrier();
    if lane<6u {
        let axis=lane/2u; let sign=select(1.0,-1.0,(lane&1u)!=0u);
        var sum=vec3f(0); var weights=0.0;var valid=true;
        for(var j=0u;j<64u;j++){
            if GE_HYBRID_RAY && incident[j].w==0. {valid=false;}
            let w=max(0.0,sign*directions[j][axis]);sum+=incident[j].rgb*w;weights+=w;
        }
        // An unknown direction is neither black light nor sky. The source schema
        // is fixed for this epoch: decline the entire donor instead of biasing E/pi.
        if !valid {
            if lane==0u {ambient_out.probes[slot].flags.z=5u;ambient_out.probes[slot].flags.w=0u;}
            return;
        }
        let fresh=sum/max(weights,1e-8);
        // One writer owns this face on every visit. A new generation never
        // reads a stale value (including the initial contents of a reused slot).
        var value=fresh;
        if batch>0u {
            let old=ambient_out.probes[slot].face[lane].rgb;
            value=mix(old,fresh,1.0/f32(batch+1u));
        }
        ambient_out.probes[slot].face[lane]=vec4f(value,0);
    }
    if lane==0u {ambient_out.probes[slot].flags.w=batch+1u;}
}
