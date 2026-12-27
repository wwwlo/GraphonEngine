// Kilometres, inverse kilometres, linear RGB. Y is local up.
struct Inputs {
    medium:vec4f, view:vec4f, sun:vec4f, light:vec4f, cloud:vec4f, motion:vec4f,
    trace:vec4f, geo:vec4f, emission:vec4f, ribbons:vec4f,
}
@group(0) @binding(0) var<uniform> params:Inputs;
@group(0) @binding(1) var dst:texture_storage_2d<rgba16float,write>;
@group(0) @binding(2) var linear_s:sampler;
@group(0) @binding(3) var optical:texture_2d<f32>;
@group(0) @binding(4) var multi:texture_2d<f32>;
@group(0) @binding(5) var sky_view:texture_2d<f32>;
@group(0) @binding(6) var aerial_l:texture_storage_3d<rgba16float,write>;
@group(0) @binding(7) var aerial_t:texture_storage_3d<rgba16float,write>;
@group(0) @binding(8) var cloud_a:texture_2d<f32>;
@group(0) @binding(9) var cloud_b:texture_2d<f32>;
const R=6360.;
const PI=3.14159265;
const BR=vec3f(0.005802,0.013558,0.0331);
const BO=vec3f(0.00065,0.001881,0.000085);
fn density(h:f32)->vec3f {
    return params.medium.xyz*vec3f(exp(-h/8.),exp(-h/1.2),max(0.,1.-abs(h-25.)/15.));
}
fn extinction(d:vec3f)->vec3f {return BR*d.x+0.00444*d.y+BO*d.z;}
fn horizon(h:f32)->f32 {return -sqrt(h*(2.*R+h))/(R+h);}
fn altitude(h:f32,mu:f32,t:f32)->f32 {
    let v=h*(2.*R+h)+t*(2.*mu*(R+h)+t);
    return max(0.,v/(sqrt(max(0.,R*R+v))+R));
}
fn interval(h:f32,mu:f32)->vec2f {
    let b=(R+h)*mu;
    let k=b*b+(100.-h)*(2.*R+100.+h);
    if k<=0. {return vec2f(0.);}
    let start=max(0.,-b-sqrt(k));
    var end=max(start,-b+sqrt(k));
    if mu<horizon(h) {end=max(start,-b-sqrt(max(0.,b*b-h*(2.*R+h))));}
    return vec2f(start,end);
}
fn table_uv(uv:vec2f,dim:vec2u)->vec2f {
    let size=vec2f(dim);
    return (0.5+clamp(uv,vec2f(0),vec2f(1))*(size-1.))/size;
}
fn sun_t(h:f32,mu:f32)->vec3f {
    let m=horizon(h);
    if mu<m {return vec3f(0);}
    let uv=vec2f(sqrt(max(0.,(mu-m)/(1.-m))),sqrt(h*0.01));
    return textureSampleLevel(optical,linear_s,table_uv(uv,textureDimensions(optical)),0.).rgb;
}
@compute @workgroup_size(8,8)
fn transmittance(@builtin(global_invocation_id) id:vec3u) {
    let uv=vec2f(id.xy)/vec2f(textureDimensions(dst)-1u);
    let h=100.*uv.y*uv.y;
    let mu=mix(horizon(h),1.,uv.x*uv.x);
    let dt=interval(h,mu).y/128.;
    var tau=vec3f(0);
    for(var i=0;i<128;i++){tau+=extinction(density(altitude(h,mu,(f32(i)+0.5)*dt)))*dt;}
    textureStore(dst,id.xy,vec4f(exp(-tau),1.));
}
// Isotropic higher orders via a geometric series over 16 sphere directions.
@compute @workgroup_size(8,8)
fn multiple(@builtin(global_invocation_id) id:vec3u) {
    let uv=vec2f(id.xy)/vec2f(textureDimensions(dst)-1u);
    let h=100.*uv.y*uv.y;
    let mu=2.*uv.x-1.;
    var source=vec3f(0);
    var feedback=vec3f(0);
    for(var j=0;j<16;j++){
        let y=(f32(j)+0.5)/8.-1.;
        let c=mu*y+sqrt(max(0.,(1.-mu*mu)*(1.-y*y)))*cos(f32(j)*2.39996);
        let dt=interval(h,y).y/24.;
        var tr=vec3f(1);
        for(var i=0;i<24;i++){
            let t=(f32(i)+0.5)*dt;
            let a=altitude(h,y,t);
            let d=density(a);
            let e=max(extinction(d),vec3f(1e-8));
            let seg=exp(-e*dt);
            let weight=tr*(1.-seg)*(BR*d.x+0.003996*d.y)/e;
            source+=weight*sun_t(a,((R+h)*mu+t*c)/(R+a))/(4.*PI);
            feedback+=weight;
            tr*=seg;
        }
        if y<horizon(h) {source+=tr*params.medium.w*max(mu,0.)*sun_t(0.,mu)/PI;}
    }
    textureStore(dst,id.xy,vec4f(source/max(vec3f(1.6),16.-feedback),1.));
}
struct Transport { l:vec3f,t:vec3f }
fn integrate(dir:vec3f,limit:f32,steps:i32)->Transport {
    let h=params.view.y;
    let path=interval(h,dir.y);
    let length_km=max(0.,min(limit,path.y)-path.x);
    let c=clamp(dot(dir,params.sun.xyz),-1.,1.);
    let g=params.view.x;
    let pr=3.*(1.+c*c)/(16.*PI);
    let pm=(1.-g*g)/(4.*PI*pow(max(0.001,1.+g*g-2.*g*c),1.5));
    var tr=vec3f(1);
    var l=vec3f(0);
    for(var i=0;i<steps;i++){
        let f=f32(i)/f32(steps);
        let dt=length_km*(2.*f+1./f32(steps))/f32(steps);
        let t=path.x+length_km*f*f+0.5*dt;
        let a=altitude(h,dir.y,t);
        let mu=((R+h)*params.sun.y+t*c)/(R+a);
        let d=density(a);
        let e=max(extinction(d),vec3f(1e-8));
        let seg=exp(-e*dt);
        let uv=vec2f(mu*0.5+0.5,sqrt(a*0.01));
        let ms=textureSampleLevel(multi,linear_s,table_uv(uv,textureDimensions(multi)),0.).rgb;
        let src=(BR*d.x*pr+0.003996*d.y*pm)*sun_t(a,mu)+(BR*d.x+0.003996*d.y)*ms;
        l+=tr*src*(1.-seg)/e;
        tr*=seg;
    }
    return Transport(l*params.light.rgb,tr);
}
fn direction(uv:vec2f)->vec3f {
    let phi=(uv.x-0.5)*2.*PI;
    let theta=uv.y*PI;
    return vec3f(cos(phi)*sin(theta),cos(theta),sin(phi)*sin(theta));
}
@compute @workgroup_size(8,8)
fn sky_lut(@builtin(global_invocation_id) id:vec3u){
    if any(id.xy>=textureDimensions(dst)){return;}
    let uv=vec2f(id.xy)/vec2f(textureDimensions(dst)-1u);
    let d=direction(uv);
    let v=integrate(d,1e6,48);
    var l=v.l;
    if d.y<horizon(params.view.y) {
        l+=v.t*params.light.rgb*params.medium.w*sun_t(0.,params.sun.y)*max(params.sun.y,0.)/PI;
    }
    textureStore(dst,id.xy,vec4f(l,1.));
}
@compute @workgroup_size(8,8)
fn aerial(@builtin(global_invocation_id) id:vec3u){
    let uvw=vec3f(id)/vec3f(textureDimensions(aerial_l)-1u);
    let v=integrate(direction(uvw.xy),100.*uvw.z*uvw.z,24);
    textureStore(aerial_l,id,vec4f(v.l,1.));
    textureStore(aerial_t,id,vec4f(v.t,1.));
}
@compute @workgroup_size(8,8)
fn panorama(@builtin(global_invocation_id) id:vec3u){
    let uv=(vec2f(id.xy)+0.5)/vec2f(textureDimensions(dst));
    let sky=textureSampleLevel(sky_view,linear_s,table_uv(uv,textureDimensions(sky_view)),0.).rgb;
    let sun_light=params.light.rgb*sun_t(0.,params.sun.y);
    let dir = direction(uv);
    let glow = aurora_flat(dir, params.view.y * 1000., params.emission, params.ribbons);
    if params.motion.w>2.5 || params.emission.w == 2. {
        let c=0.5*(textureSampleLevel(cloud_a,linear_s,uv,0.)+textureSampleLevel(cloud_b,linear_s,uv,0.));
        let transmission = select(vec3f(1.), sun_t(params.view.y, dir.y), params.emission.w == 2.);
        textureStore(dst,id.xy,vec4f(c.rgb * transmission + (sky + glow) * c.a,c.a));
    } else {
        let layer = cloud_layer(dir, sky, sun_light);
        textureStore(dst,id.xy,vec4f(layer.rgb + glow * layer.a, layer.a));
    }
}
