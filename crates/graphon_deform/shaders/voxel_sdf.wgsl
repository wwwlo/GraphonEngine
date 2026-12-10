// Based on tinyNeDO, Copyright 2026 wrong-nebula, Apache-2.0.
// Upstream d191873e9884e951caafde9fc64914d63d9a00c0; adapted for GraphonEngine.
// ============================================================================
// Tiny-NeDO v3 — 64^3 3D Texture Voxel SDF Collider (`rgba16float`) (WGSL)
// ============================================================================
// Single hardware trilinear `textureSampleLevel(sdf_tex, sdf_samp, uvw, 0.0)`
// yields BOTH analytical unit normal (rgb) AND signed distance (a) in O(1)
// for arbitrary complex static meshes (torus knots, statues, chairs, terrain).
// Uses only 3-4 storage buffers (<= 8 guaranteed WebGPU limit).
// ============================================================================

struct VoxelSdfParams {
    bmin: vec4<f32>,      // xyz = world AABB min, w = active (>0.5)
    inv_size: vec4<f32>,  // xyz = 1 / (bmax - bmin), w = dt
    contact: vec4<f32>,   // radius, stiffness, friction, uniform scale
    world_origin: vec4<f32>, // xyz translation
    rotation: vec4<f32>, // local-to-world unit quaternion xyzw
    linear_vel: vec4<f32>,
    angular_vel: vec4<f32>,
    counts: vec4<u32>, // x vertex count
};

@group(0) @binding(0) var<uniform> vsdf: VoxelSdfParams;
@group(0) @binding(1) var sdf_tex: texture_3d<f32>;
@group(0) @binding(2) var sdf_samp: sampler;
@group(0) @binding(3) var<storage, read> pos_curr: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> candidate: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read> vel_curr: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> grad_u32: array<atomic<u32>>;

fn rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}
fn local_position(p: vec3<f32>) -> vec3<f32> {
    return rotate(vec4<f32>(-vsdf.rotation.xyz, vsdf.rotation.w), p - vsdf.world_origin.xyz) / vsdf.contact.w;
}
fn atomicAddF32_v(idx: u32, delta: f32) {
    if (delta == 0.0) { return; }
    var old_bits = atomicLoad(&grad_u32[idx]);
    loop {
        let new_bits = bitcast<u32>(bitcast<f32>(old_bits) + delta);
        let res = atomicCompareExchangeWeak(&grad_u32[idx], old_bits, new_bits);
        if (res.exchanged) { break; }
        old_bits = res.old_value;
    }
}

@compute @workgroup_size(64)
fn voxel_sdf_grad(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    let nverts = vsdf.counts.x;
    if (vsdf.bmin.w < 0.5 || i >= nverts) { return; }

    let x = candidate[i].xyz;
    let uvw = (local_position(x) - vsdf.bmin.xyz) * vsdf.inv_size.xyz;
    if (any(uvw < vec3<f32>(0.0)) || any(uvw > vec3<f32>(1.0))) { return; }

    let s4 = textureSampleLevel(sdf_tex, sdf_samp, uvw, 0.0);
    let dist = s4.w * vsdf.contact.w;
    let pen = max(vsdf.contact.x - dist, 0.0);
    if (pen <= 0.0) { return; }

    let n_len = length(s4.xyz);
    if (n_len < 1.0e-5) { return; }
    let n = rotate(vsdf.rotation, s4.xyz / n_len);

    let load = 3.0 * vsdf.contact.y * pen * pen;
    var g = -load * n;
    let surface_vel = vsdf.linear_vel.xyz + cross(vsdf.angular_vel.xyz, x - vsdf.world_origin.xyz);
    let rel_u = x - pos_curr[i].xyz - vsdf.inv_size.w * surface_vel;
    let u_t = rel_u - dot(rel_u, n) * n;
    let s = length(u_t);
    let eps = max(0.01 * vsdf.inv_size.w, 1.0e-6);
    if (s > 1.0e-8 && vsdf.contact.z > 0.0) {
        let dpsi = select(1.0, (2.0 * s) / eps - (s * s) / (eps * eps), s < eps);
        g += (vsdf.contact.z * load * dpsi / s) * u_t;
    }

    let base = i * 4u;
    atomicAddF32_v(base + 0u, g.x);
    atomicAddF32_v(base + 1u, g.y);
    atomicAddF32_v(base + 2u, g.z);
}

// Conservative advancement on the actual world-space segment from previous
// position to the candidate. Rigid-body linear/angular surface motion is
// included in the relative sweep. The distance outside the texture AABB is
// a conservative lower bound (the collision mesh lies inside those bounds).
fn sweep_distance(p: vec3<f32>) -> f32 {
    let local = local_position(p);
    let uvw = (local - vsdf.bmin.xyz) * vsdf.inv_size.xyz;
    let exterior = max(max(-uvw, uvw-vec3<f32>(1.0)), vec3<f32>(0.0));
    if any(exterior > vec3<f32>(0.0)) {
        let size = vec3<f32>(1.0)/vsdf.inv_size.xyz;
        return length(exterior*size)*vsdf.contact.w;
    }
    return textureSampleLevel(sdf_tex,sdf_samp,uvw,0.0).w*vsdf.contact.w;
}

fn sweep_normal(p:vec3<f32>) -> vec3<f32> {
    let uvw=clamp((local_position(p)-vsdf.bmin.xyz)*vsdf.inv_size.xyz,
        vec3<f32>(0.001),vec3<f32>(0.999));
    let n=textureSampleLevel(sdf_tex,sdf_samp,uvw,0.0).xyz;
    if dot(n,n)>1e-10 {return normalize(rotate(vsdf.rotation,n));}
    let h=0.25*vsdf.contact.w*min(
        1.0/vsdf.inv_size.x,min(1.0/vsdf.inv_size.y,1.0/vsdf.inv_size.z));
    let e=max(h,1e-4);
    let g=vec3<f32>(
        sweep_distance(p+vec3<f32>(e,0.0,0.0))-sweep_distance(p-vec3<f32>(e,0.0,0.0)),
        sweep_distance(p+vec3<f32>(0.0,e,0.0))-sweep_distance(p-vec3<f32>(0.0,e,0.0)),
        sweep_distance(p+vec3<f32>(0.0,0.0,e))-sweep_distance(p-vec3<f32>(0.0,0.0,e)));
    return normalize(select(vec3<f32>(0.0,1.0,0.0),g,dot(g,g)>1e-16));
}

@compute @workgroup_size(64)
fn voxel_sdf_project(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i=gid.x;
    if vsdf.bmin.w<0.5 || i>=vsdf.counts.x || vel_curr[i].w>0.5 {return;}
    let dest=candidate[i].xyz;
    // Convert previous cloth position into current collider-local time.
    // Includes angular velocity at the previous vertex world position.
    let prev=pos_curr[i].xyz;
    let surface_velocity=vsdf.linear_vel.xyz+
        cross(vsdf.angular_vel.xyz,prev-vsdf.world_origin.xyz);
    let start=prev+vsdf.inv_size.w*surface_velocity;
    let motion=dest-start;
    let length_motion=length(motion);
    let thickness=max(0.0,vsdf.contact.x);
    if length_motion<1e-7 {
        let dist=sweep_distance(dest);
        if dist<thickness {
            candidate[i]=vec4<f32>(dest+sweep_normal(dest)*(thickness-dist),candidate[i].w);
        }
        return;
    }
    let direction=motion/length_motion;
    let voxel=min(1.0/vsdf.inv_size.x,
        min(1.0/vsdf.inv_size.y,1.0/vsdf.inv_size.z))*vsdf.contact.w;
    let epsilon=max(0.05*voxel,1e-4);
    var traveled=0.0;
    var contact=false;
    // Sphere tracing keeps large empty-space sweeps cheap. 96 iterations is a
    // bounded CCD budget rather than a fixed substep sampling count.
    for(var step=0u;step<96u;step++) {
        let sample=start+direction*traveled;
        let clearance=sweep_distance(sample)-thickness;
        if clearance<=epsilon {
            contact=true;
            break;
        }
        // 0.7 safety factor compensates for trilinear / f16 interpolation.
        traveled+=max(clearance*0.7,epsilon*0.25);
        if traveled>=length_motion {break;}
    }
    if contact {
        let hit=start+direction*traveled;
        let n=sweep_normal(hit);
        let distance=sweep_distance(hit);
        let surface=hit+n*max(0.0,thickness-distance);
        // Keep tangential remainder while discarding the inward motion.
        let remainder=dest-hit;
        let slide=remainder-n*min(dot(remainder,n),0.0);
        let proposed=surface+slide;
        let correction=max(thickness-sweep_distance(proposed),0.0);
        candidate[i]=vec4<f32>(proposed+n*correction,candidate[i].w);
    } else {
        // Preserve the original penetration clamp if the adaptive sweep
        // exhausted its iteration budget or started inside a collider.
        let distance=sweep_distance(dest);
        if distance<thickness {
            candidate[i]=vec4<f32>(dest+sweep_normal(dest)*(thickness-distance),candidate[i].w);
        }
    }
}
