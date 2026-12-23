// Caller provides clip_params: ClipParams (uniform), clip_tags: array<vec4u>,
// clip_expected: array<u32>, clip_l0/clip_l1/clip_l2: texture_3d<f32>.
// Only TERRAIN is represented: never skip testing other scene geometry/proxies.
// distance = signed, band-clamped interpolation for visualization; not itself a safe step.
// clearance = conservative unsigned lower bound; a zero step is NOT proof of a hit.
// signed_valid only at an exact certified lattice sample. Else use actual triangles for
// occupancy/contact/normals: agreeably signed corners do not rule out subvoxel holes.
struct ClipParams { windows:array<vec4i,3>, control:vec4u };
struct ClipSample {distance:f32,clearance:f32,level:i32,valid:u32,signed_valid:u32,coarse_weight:f32,reason:u32};
fn clip_miss(code:u32)->ClipSample{return ClipSample(0.,0.,-1,0u,0u,0.,code);}
fn clip_texel(l:u32,q:vec3i)->f32{
    switch l{case 0u:{return textureLoad(clip_l0,q,0).x;}case 1u:{return textureLoad(clip_l1,q,0).x;}default:{return textureLoad(clip_l2,q,0).x;}}
}
// Sparse page descriptors share the read-only epoch binding. No descriptor is
// used until both the absolute world coordinate and expected lifetime match.
// 1..1024 = narrow brick; 0 = unavailable; high bit = closed empty region.
// All empty certificates are unsigned and refer only to terrain triangles.
fn clip_descriptor(i:u32)->u32 {
    if clip_params.control.w==0u {return 1u;}
    return clip_expected[12288u+i];
}
fn clip_physical(v:vec3i,desc:u32)->vec3i {
    if clip_params.control.w==0u {return v&vec3i(127);}
    let n=desc-1u;
    return vec3i(vec3u(n&7u,(n>>3u)&7u,n>>6u)*8u)+(v&vec3i(7));
}
struct ClipEmptyBox {lo:vec3f,hi:vec3f};
fn clip_empty_box(l:u32,page:vec3i,desc:u32)->ClipEmptyBox {
    let w=f32(2u<<l);
    let parent=desc==0x80000001u;
    let base=select(page,page&vec3i(-2),parent);
    let lo=vec3f(base)*w;
    let band=vec3f(bitcast<f32>(clip_params.control.y));
    return ClipEmptyBox(lo-band,lo+vec3f(select(w,2.*w,parent))+band);
}
fn clip_empty_point(p:vec3f,b:ClipEmptyBox)->f32 {
    let wall=min(p-b.lo,b.hi-p);
    return max(0.,min(wall.x,min(wall.y,wall.z)));
}
// Direction is normalized. Distance until the ray leaves the closed empty box.
// No near-zero component threshold: even a tiny axis component may exit a face.
fn clip_empty_exit(p:vec3f,d:vec3f,b:ClipEmptyBox)->f32 {
    if any(p<b.lo)||any(p>b.hi){return 0.;}
    var t=1e30;
    for(var a=0u;a<3u;a++){
        if d[a]>0.{t=min(t,(b.hi[a]-p[a])/d[a]);}
        else if d[a]<0.{t=min(t,(b.lo[a]-p[a])/d[a]);}
    }
    return max(0.,t);
}
fn clip_level(p:vec3f,l:u32)->ClipSample{
    if l>=3u||clip_params.control.x==0u || !all(abs(p)<=vec3f(1000000.)){return clip_miss(1u);}
    let step=f32(1u<<l)*0.25;let g=p/step-0.5;
    let base=vec3i(floor(g));let f=fract(g);
    let lo=clip_params.windows[l].xyz*8;let hi=lo+128;
    if any(base<lo)||any(base+1>=hi){return clip_miss(1u);}
    var d=0.;var lower=0.;var center=0.;var missing=false;var has_unsigned=false;
    let eps=bitcast<f32>(clip_params.control.z)+(1.+max(abs(p.x),max(abs(p.y),abs(p.z))))*2e-6;
    for(var i=0u;i<8u;i++){
        let delta=vec3i(i32(i&1u),i32((i>>1u)&1u),i32(i>>2u));
        let v=base+delta;let page=v>>vec3u(3u);let r=vec3u(page)&vec3u(15);
        let id=l*4096u+r.x+16u*(r.y+16u*r.z);let tag=clip_tags[id];
        if any(tag.xyz!=bitcast<vec3u>(page)) || tag.w==0u || tag.w!=clip_expected[id]{missing=true;continue;}
        let desc=clip_descriptor(id);
        if desc==0u{return clip_miss(7u);}
        if (desc&0x80000000u)!=0u {
            // A corner can live just across a brick seam. Only claim clearance at
            // the actual query point inside the witness, never at its lattice neighbour.
            lower=max(lower,clip_empty_point(p,clip_empty_box(l,page,desc))-eps);
            has_unsigned=true;continue;
        }
        let s=clip_texel(l,clip_physical(v,desc));
        if !(abs(s)<=bitcast<f32>(clip_params.control.y)){
            if s==65472.{return clip_miss(4u);}if s==65440.{return clip_miss(5u);}return clip_miss(3u);
        }
        let w=select(1.-f,f,delta==vec3i(1));d+=s*w.x*w.y*w.z;
        let pos=(vec3f(v)+0.5)*step;
        // The point-to-triangle distance is 1-Lipschitz even at holes and around edges.
        lower=max(lower,abs(s)-distance(p,pos)-eps);
        if i==0u{center=s;}
    }
    if missing{return clip_miss(2u);}
    if has_unsigned{return ClipSample(0.,max(lower,0.),i32(l),1u,0u,0.,8u);}
    let signed_ok=all(f==vec3f(0.)) && abs(center)>eps;
    return ClipSample(d,max(lower,0.),i32(l),1u,u32(signed_ok),0.,0u);
}
fn clip_sample(p:vec3f)->ClipSample{
    var reason=1u;
    for(var l=0u;l<3u;l++){
        var a=clip_level(p,l);
        if a.reason>=3u{return a;} // known ambiguous/overflow: a coarser guess is not authority
        if a.valid==0u{reason=max(reason,a.reason);continue;}
        if l<2u {
            let g=p/(f32(1u<<l)*0.25)-vec3f(clip_params.windows[l].xyz*8);
            let edge=min(g,128.-g);let band=1.-smoothstep(1.,9.,min(edge.x,min(edge.y,edge.z)));
            if band>0.{
                let b=clip_level(p,l+1u);
                if b.valid!=0u && a.distance*b.distance>=0.{
                    a.distance=mix(a.distance,b.distance,band);a.clearance=min(a.clearance,b.clearance);
                    a.coarse_weight=band; a.signed_valid=0u;
                }
            }
        }
        return a;
    }
    return clip_miss(reason);
}
