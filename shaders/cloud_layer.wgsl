// Continuous world-space coverage on two planes. No frame noise.
fn cloud_hash(p: vec2f) -> f32 {
    var q = fract(vec3f(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}
fn cloud_noise(p: vec2f) -> f32 {
    let i = floor(p);
    let u = smoothstep(vec2f(0), vec2f(1), fract(p));
    return mix(mix(cloud_hash(i), cloud_hash(i+vec2f(1,0)), u.x),
               mix(cloud_hash(i+vec2f(0,1)), cloud_hash(i+1.), u.x), u.y);
}
fn cloud_field(p: vec2f) -> f32 {
    var pos = p;
    var weight = 0.52;
    var n = 0.;
    for(var i=0; i<5; i++) {
        n += cloud_noise(pos)*weight;
        pos = mat2x2f(1.7,1.22,-1.22,1.7)*pos + vec2f(11,17);
        weight *= 0.5;
    }
    let threshold = 0.96 - params.cloud.x * 0.98;
    return smoothstep(threshold, threshold+0.22, n);
}
// Alpha stores transmission toward the solar disk.
fn cloud_layer(dir:vec3f, sky:vec3f, sun_light:vec3f)->vec4f {
    if params.motion.w==0. || dir.y<=0. {return vec4f(sky,1.);}
    let h=params.cloud.z-params.view.y*1000.;
    let spacing=params.cloud.w;
    let uv=(params.motion.xy+dir.xz*(h/dir.y))/params.motion.z;
    var density=cloud_field(uv)*smoothstep(0.,100.,h)*local_cloud_thickness(uv*params.motion.z,params.geo.w);
    if params.motion.w>1. {
        let uv2=uv+dir.xz*(spacing/dir.y)/params.motion.z;
        density += 0.6*cloud_field(uv2*1.63+23.)*smoothstep(0.,100.,h+spacing)*local_cloud_thickness(uv2*params.motion.z,params.geo.w);
    }
    let tau=density*params.cloud.y*spacing/600.;
    let tr=mix(1.,exp(-tau/max(0.35,dir.y)),smoothstep(0.,0.15,dir.y));
    let lit=sky*0.52+sun_light*(0.075+0.19*exp(-tau))*smoothstep(-0.1,0.3,params.sun.y);
    return vec4f(mix(lit,sky,tr),tr);
}
