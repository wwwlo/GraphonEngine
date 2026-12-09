// Stage 16 — Jolt primitive collisions in the deformable GPU solver.
// Each fixed tick is divided into queue-ordered substeps; the host uploads
// interpolated Jolt poses before this dispatch. Jolt bodies are never modified.
struct Params {
    collider_count:u32,
    vertex_count:u32,
    _pad0:u32,
    _pad1:u32,
    substep_dt:f32,
    thickness:f32,
    _pad2:f32,
    _pad3:f32,
}
struct Collider {
    center:vec4<f32>,
    orientation:vec4<f32>, // xyzw
    dimensions:vec4<f32>, // radius/half and friction in .w
    linear_velocity:vec4<f32>,
    angular_velocity:vec4<f32>,
    info:vec4<u32>, // shape type in x
}
@group(0) @binding(0) var<uniform> params:Params;
@group(0) @binding(1) var<storage,read> colliders:array<Collider>;
@group(0) @binding(2) var<storage,read_write> candidate:array<vec4<f32>>;
@group(0) @binding(3) var<storage,read> velocity:array<vec4<f32>>;
@group(0) @binding(4) var<storage,read_write> last_update:array<vec4<f32>>;

fn quat_rotate(q:vec4<f32>,v:vec3<f32>)->vec3<f32>{
    let t=2.0*cross(q.xyz,v);
    return v+q.w*t+cross(q.xyz,t);
}
fn to_local(c:Collider,p:vec3<f32>)->vec3<f32>{
    let q=c.orientation;
    return quat_rotate(vec4<f32>(-q.xyz,q.w),p-c.center.xyz);
}
fn sd_box(p:vec3<f32>,half:vec3<f32>)->f32{
    let d=abs(p)-half;
    return length(max(d,vec3<f32>(0.0)))+min(max(d.x,max(d.y,d.z)),0.0);
}
fn sd_capped_cone(p:vec3<f32>,radius:f32,height:f32)->f32 {
    // Apex at +height, base at -height (matching graphon_jolt::Shape::Cone).
    let q=vec2<f32>(length(p.xz),p.y);
    let b=vec2<f32>(radius,-height);
    let tip=vec2<f32>(0.0,height);
    let edge=tip-b;
    let t=clamp(dot(q-b,edge)/max(dot(edge,edge),1e-12),0.0,1.0);
    let side=length(q-(b+edge*t));
    let bottom=length(q-vec2<f32>(clamp(q.x,0.0,radius),-height));
    let inside=(q.y>=-height && q.y<=height &&
        q.x <= radius*(height-q.y)/max(2.0*height,1e-8));
    return select(min(side,bottom),-min(side,bottom),inside);
}
fn signed_distance(c:Collider,p:vec3<f32>)->f32 {
    let v=to_local(c,p);
    let d=c.dimensions.xyz;
    switch c.info.x {
        case 0u: { return length(v)-d.x; } // sphere
        case 1u,5u: { return sd_box(v,d); } // OBB or conservative hull/mesh box
        case 2u: { // capsule along Y
            let a=vec3<f32>(0.0,clamp(v.y,-d.y,d.y),0.0);
            return length(v-a)-d.x;
        }
        case 3u: { // capped cylinder
            let h=vec2<f32>(length(v.xz)-d.x,abs(v.y)-d.y);
            return min(max(h.x,h.y),0.0)+length(max(h,vec2<f32>(0.0)));
        }
        case 4u: { return sd_capped_cone(v,d.x,d.y); }
        default: {return 1e9;}
    }
}
@compute @workgroup_size(64)
fn collide_primitives(@builtin(global_invocation_id) id:vec3<u32>){
    let vertex=id.x;
    if vertex>=params.vertex_count || velocity[vertex].w>0.5 {return;}
    let old=candidate[vertex].xyz;
    var p=old;
    var local_vel=velocity[vertex].xyz;
    for(var i=0u;i<params.collider_count;i++){
        let c=colliders[i];
        let d=signed_distance(c,p);
        if d>=params.thickness {continue;}
        // Finite differences handle all primitive types including capped cone
        // and interior OBB faces, with no shape-specific normal discontinuities.
        let h=0.0005;
        let x=vec3<f32>(h,0.0,0.0);
        let y=vec3<f32>(0.0,h,0.0);
        let z=vec3<f32>(0.0,0.0,h);
        let gradient=vec3<f32>(
            signed_distance(c,p+x)-signed_distance(c,p-x),
            signed_distance(c,p+y)-signed_distance(c,p-y),
            signed_distance(c,p+z)-signed_distance(c,p-z));
        let n=normalize(select(vec3<f32>(0.0,1.0,0.0),
            gradient,dot(gradient,gradient)>1e-16));
        p+=n*(params.thickness-d);
        let surface_velocity=c.linear_velocity.xyz+
            cross(c.angular_velocity.xyz,p-c.center.xyz);
        let relative=local_vel-surface_velocity;
        let normal_speed=dot(relative,n);
        let tangent=relative-n*normal_speed;
        let friction=clamp(c.dimensions.w,0.0,1.0);
        local_vel=surface_velocity+tangent*(1.0-friction)+
            n*max(0.0,normal_speed);
    }
    p+=(local_vel-velocity[vertex].xyz)*params.substep_dt;
    candidate[vertex]=vec4<f32>(p,candidate[vertex].w);
    let prev=last_update[vertex];
    last_update[vertex]=vec4<f32>(prev.xyz+p-old,prev.w);
}
