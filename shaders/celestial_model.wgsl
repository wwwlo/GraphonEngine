// Direction-only, scene-linear distant radiance. Column vectors for celestial
// north/rotation are supplied by the simulation; camera translation is never used.
struct CelestialOptics { data: array<vec4f,16>, }

fn star_hash(p: vec3i) -> u32 {
    // All operations are integer and reproducible across frames and views.
    var n=bitcast<u32>(p.x)*1664525u+bitcast<u32>(p.y)*1013904223u+bitcast<u32>(p.z)*2246822519u+0xa83c91d5u;
    n=(n^(n>>16u))*2246822519u;
    return n^(n>>13u);
}

fn star_field(dir:vec3f, footprint:f32) -> vec3f {
    // A jittered, stationary 3-D lattice intersected by the unit sphere: no
    // longitude seam or pole singularity. Independent of framebuffer position.
    let p=dir*92.+vec3f(19.3,7.1,13.7);
    let h=star_hash(vec3i(floor(p)));
    let jitter=vec3f(vec3u(h,h>>8u,h>>16u)&vec3u(255))/255.;
    let q=fract(p)-(0.30+0.40*jitter);
    let sigma=mix(0.055,0.088,f32(h>>24u)/255.);
    let s2=sigma*sigma;
    let f=footprint*92.;
    let variance=s2+min(f*f/12.,0.035);
    let depth=dot(q,dir);
    let tangent=max(0.,dot(q,q)-depth*depth);
    let peak=0.6+1.5*jitter.z;
    let tint=mix(vec3f(0.73,0.83,1.),vec3f(1.,0.90,0.76),jitter.z);
    let spot=peak*(s2/variance)*exp(-0.5*(tangent/variance+depth*depth/s2));
    // Unresolved footprints converge to the mean of the sparse Gaussian field
    // instead of producing randomly blinking point samples in coarse captures.
    return mix(tint*spot,vec3f(0.0071,0.0072,0.0072),smoothstep(0.40,1.3,f));
}

@group(0) @binding(96) var<uniform> night_optics: CelestialOptics;

fn celestial_space(dir:vec3f,footprint:f32,moon_weight:f32)->vec3f {
    if night_optics.data[7].x==0. || dir.y<night_optics.data[7].z {return vec3f(0.);}
    let r=night_optics.data[0].w;
    var coverage=0.;
    var moon=0.;
    if r>0. {
        let axial=dot(dir,night_optics.data[0].xyz);
        if axial>0.999-r*r {
            let plane=vec2f(dot(dir,night_optics.data[1].xyz),dot(dir,night_optics.data[2].xyz))/max(axial,1e-4);
            let f=max(footprint*0.5,1e-6);
            let effective=max(r,f);
            coverage=(1.-smoothstep(max(0.,effective-f),effective+f,length(plane)))*min(1.,r*r/(f*f));
            let xy=plane/max(r,1e-8);
            let normal=normalize(vec3f(xy,sqrt(max(0.,1.-dot(xy,xy)))));
            let lighting=max(0.,dot(normal,night_optics.data[3].xyz));
            moon=coverage*lighting*night_optics.data[1].w*moon_weight;
        }
    }
    var stars=vec3f(0.);
    if night_optics.data[4].w>0. && coverage<1. {
        let d=vec3f(dot(dir,night_optics.data[4].xyz),dot(dir,night_optics.data[5].xyz),dot(dir,night_optics.data[6].xyz));
        stars=star_field(d,footprint)*night_optics.data[4].w*(1.-coverage);
    }
    var result=vec3f(moon)+stars;
    if night_optics.data[7].w>0. {
        // Eight physical RGB transmittances, sampled more densely at the horizon.
        let x=7.*sqrt(clamp((dir.y-night_optics.data[7].z)/(1.-night_optics.data[7].z),0.,1.));
        let j=min(u32(x),6u);
        result*=mix(night_optics.data[8u+j].rgb,night_optics.data[9u+j].rgb,x-f32(j));
    }
    return result;
}
