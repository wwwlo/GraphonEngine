// Appended only to the published SSRTGI Hybrid program. Geometry, sky, lighting,
// cosine sampling and the conservative visibility contract are the same as inline.
struct GiMissJobs {
    count: atomic<u32>,
    width: u32,
    height: u32,
    spp: u32,
    ids: array<u32>,
}
@group(3) @binding(0) var<storage, read_write> gi_misses: GiMissJobs;
// Two vec4 per receiver (ray origin + shortcut flag, blended cube) then one vec4
// per sample. A queued sample's uncompressed world direction is overwritten by
// its final, validated irradiance. No race or floating-point atomic reduction.
@group(3) @binding(1) var<storage, read_write> gi_wave: array<vec4f>;
fn gi_wave_pixel(in:VsOut)->u32 {
    return u32(in.pos.y)*gi_misses.width+u32(in.pos.x);
}
fn gi_wave_samples()->u32 {return 2u*gi_misses.width*gi_misses.height;}
fn gi_wave_valid(raw:vec3f,known:bool)->vec4f {
    let light=knee(raw);
    if !known || !all(abs(light)<vec3f(1e30)) {return vec4f(0);}
    return vec4f(light,1.);
}

@fragment
fn fs_gi_miss_classify(in:VsOut)->@location(0) vec4f {
    let pixel=gi_wave_pixel(in);
    let receiver=2u*pixel;
    gi_wave[receiver]=vec4f(0);
    gi_wave[receiver+1u]=vec4f(0);
    let depth=surface_depth(in.uv);
    if depth>=1. || frame.post.z<0.5 {return vec4f(0);}
    let n=g1_normal_world(textureSampleLevel(g_normal_rough,linear_sampler,in.uv,0.));
    let p=view_pos(in.uv,depth);
    var cube:AcLookup;
    if GE_HYBRID_AMBIENT && frame.ssrtgi_filter.w>=2. {
        cube=ssrtgi_receiver_cube(in,depth,n);
        cube.light=knee(cube.light);
    }
    if cube.weight>=1. {
        gi_wave[receiver+1u]=vec4f(cube.light,1.);
        return vec4f(0);
    }
    let origin=(frame.inv_view*vec4f(p,1.)).xyz+n*.01;
    gi_wave[receiver]=vec4f(origin,1.);
    gi_wave[receiver+1u]=vec4f(cube.light,cube.weight);
    let u=hemisphere_random(vec2u(in.pos.xy));
    let q=rgb_trace_quality();
    let first=pixel*gi_misses.spp;
    let offset=gi_wave_samples()+first;
    var mask=0u;
    for(var i=0u;i<gi_misses.spp;i++){
        var seed=u;
        if i!=0u {seed=fract(u+f32(i)*vec2f(0.754877666,0.569840296));}
        let dir=hemisphere_direction(n,seed);
        let view_dir=normalize((frame.view*vec4f(dir,0.)).xyz);
        let screen=march_screen(p,view_dir,q);
        if screen.uv.x>=0. {
            gi_wave[offset+i]=gi_wave_valid(ssrtgi_screen_light(screen.uv),true);
        } else if q.fallback_distance<=0.01 {
            gi_wave[offset+i]=gi_wave_valid(selected_sky_radiance(dir,0.),true);
        } else {
            gi_wave[offset+i]=vec4f(dir,-1.);
            mask|=1u<<i;
        }
    }
    // One atomic reservation per receiver, not per ray. Our reservation is
    // worst-case pixels*spp: no job can overflow and no survivor is discarded.
    if mask!=0u {
        var dst=atomicAdd(&gi_misses.count,countOneBits(mask));
        while mask!=0u {
            let i=firstTrailingBit(mask);
            gi_misses.ids[dst]=first+i;
            dst++;
            mask&=mask-1u;
        }
    }
    return vec4f(0);
}

@compute @workgroup_size(64)
fn cs_gi_misses(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=atomicLoad(&gi_misses.count) {return;}
    let sample=gi_misses.ids[id.x];
    let index=gi_wave_samples()+sample;
    let dir=gi_wave[index].xyz;
    let origin=gi_wave[2u*(sample/gi_misses.spp)].xyz;
    let view_dir=normalize((frame.view*vec4f(dir,0.)).xyz);
    let rd=normalize((frame.inv_view*vec4f(view_dir,0.)).xyz);
    let result=ssrtgi_world_miss(TraceHit(vec2f(-1),0.,HIT_SKY),origin,rd,dir,rgb_trace_quality().fallback_distance);
    gi_wave[index]=gi_wave_valid(result.radiance,result.hit.source!=HIT_UNKNOWN);
}

@fragment
fn fs_gi_miss_resolve(in:VsOut)->@location(0) vec4f {
    let pixel=gi_wave_pixel(in);
    let cube=gi_wave[2u*pixel+1u];
    if gi_wave[2u*pixel].w==0. {return cube;}
    let first=gi_wave_samples()+pixel*gi_misses.spp;
    var sum=vec3f(0.);
    var count=0.;
    for(var i=0u;i<gi_misses.spp;i++){
        let s=gi_wave[first+i];
        if s.w>0. {sum+=s.rgb;count+=1.;}
    }
    if count==0. {return vec4f(0);}
    var light=sum/count;
    if cube.w>0. {light=mix(light,cube.rgb,cube.w);}
    return vec4f(light,1.);
}
