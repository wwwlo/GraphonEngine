// Point witness, never trilinear filtering: the baker certifies each lattice magnitude
// against the union of ALL terrain triangle cores within the band (including neighbour
// tiles); a valid witness cannot skip a nearer triangle in an unsampled cell. We do
// not infer a surface, sign or material from this scalar. At exact brick faces refine.
@group(2) @binding(0) var<uniform> clip_params:ClipParams;
@group(2) @binding(1) var<storage,read> clip_tags:array<vec4u>;
@group(2) @binding(2) var<storage,read> clip_expected:array<u32>;
@group(2) @binding(3) var clip_l0:texture_3d<f32>;
@group(2) @binding(4) var clip_l1:texture_3d<f32>;
@group(2) @binding(5) var clip_l2:texture_3d<f32>;
fn hybrid_diameter()->f32{return 2.*bitcast<f32>(clip_params.control.y);}
fn hybrid_cache_matches()->bool {
    return clip_params.control.x!=0u && all(hybrid_control.source_key==
        vec2u(bitcast<u32>(clip_params.windows[0].w),bitcast<u32>(clip_params.windows[1].w)));
}
fn hybrid_cache_query(p:vec3f,dir:vec3f,ray:bool,midpoint:bool,origin_error:f32)->ClipSample {
    if !all(abs(p)<=vec3f(1000000.)) { return clip_miss(1u); }
    let eps=bitcast<f32>(clip_params.control.z)+(1.+max(abs(p.x),max(abs(p.y),abs(p.z))))*2e-6;
    var reason=1u;
    for(var l=0u;l<3u;l++){
        let step=f32(1u<<l)*0.25;
        let grid=p/step;
        // Cell centres are (i+0.5)*step. Exact ties choose the lower cell, also on negative axes.
        let v=vec3i(ceil(grid))-1;
        let page=v>>vec3u(3u);let lo=clip_params.windows[l].xyz;
        if any(page<lo)||any(page>=lo+16){continue;}
        let r=vec3u(page)&vec3u(15);let i=l*4096u+r.x+16u*(r.y+16u*r.z);
        let tag=clip_tags[i];
        if any(tag.xyz!=bitcast<vec3u>(page)) || tag.w==0u || tag.w!=clip_expected[i] {reason=2u;continue;}
        let desc=clip_descriptor(i);
        if desc==0u {return clip_miss(7u);}
        if (desc&0x80000000u)!=0u {
            let b=clip_empty_box(l,page,desc);
            var extent=clip_empty_point(p,b);
            if ray {
                // Near-parallel rays amplify a position error after division. Erode
                // the box in WORLD space first, including ray reconstruction and
                // direction normalization error over the <35m longest box chord.
                let guard=vec3f(origin_error+eps+0.00002);
                let safe=ClipEmptyBox(b.lo+guard,b.hi-guard);
                extent=clip_empty_exit(p,dir,safe);
                if midpoint {extent=min(extent,clip_empty_exit(p,-dir,safe));}
            }
            // Only a terrain exclusion interval, never surface, occupancy or radiance.
            return ClipSample(0.,max(0.,extent-eps),i32(l),1u,0u,0.,select(8u,9u,desc==0x80000001u));
        }
        if any(grid==floor(grid/8.)*8.) {return clip_miss(6u);}
        let s=clip_texel(l,clip_physical(v,desc));
        if !(abs(s)<=bitcast<f32>(clip_params.control.y)) {return clip_miss(3u);}
        let center=(vec3f(v)+0.5)*step;
        return ClipSample(0.,max(0.,abs(s)-distance(p,center)-eps),i32(l),1u,0u,0.,0u);
    }
    return clip_miss(reason);
}

fn hybrid_query(p:vec3f)->ClipSample {
    return hybrid_cache_query(p,vec3f(0.),false,false,0.);
}
fn hybrid_ray_query(p:vec3f,unit_dir:vec3f,midpoint:bool,origin_error:f32)->ClipSample {
    return hybrid_cache_query(p,unit_dir,true,midpoint,origin_error);
}
