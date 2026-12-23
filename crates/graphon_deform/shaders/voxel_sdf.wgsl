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

@group(0) @binding(7) var<storage, read> sparse_pages: array<u32>;
fn sample_sdf(uvw:vec3<f32>)->vec4<f32> {
    if(vsdf.counts.y==0u){return textureSampleLevel(sdf_tex,sdf_samp,uvw,0.0);}
    let n=vsdf.counts.z;
    let bricks=n/8u;
    let voxel=clamp(uvw*f32(n)-vec3<f32>(0.5),vec3<f32>(0.0),vec3<f32>(f32(n)-1.0));
    let cell=vec3<u32>(voxel)/8u;
    let virtual_page=cell.x+bricks*(cell.y+bricks*cell.z);
    let page=sparse_pages[virtual_page];
    if(page==0xffffffffu){return vec4<f32>(0.0,0.0,0.0,65504.0);}
    let atlas_bricks=vsdf.counts.y;
    let physical=vec3<u32>(
        page%atlas_bricks,
        (page/atlas_bricks)%atlas_bricks,
        page/(atlas_bricks*atlas_bricks)
    );
    let local=voxel-vec3<f32>(cell*8u);
    let texel=vec3<f32>(physical*10u)+vec3<f32>(1.5)+local;
    return textureSampleLevel(sdf_tex,sdf_samp,texel/f32(atlas_bricks*10u),0.0);
}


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

    let s4 = sample_sdf(uvw);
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

// Clip the world-space sweep to the local field in parametric segment units.
// AABB entry is a sampling bound, never a contact surface. This avoids
// phantom collisions on the padding when both endpoints are outside the field.
fn sweep_interval(start:vec3f,end:vec3f)->vec2f {
    var interval=vec2f(0.0,1.0);
    let direction=end-start;
    for(var axis=0u;axis<3u;axis++){
        if direction[axis]==0.0 {
            if start[axis]<0.0 || start[axis]>1.0 {return vec2f(1.0,0.0);}
        }else{
            let a=(0.0-start[axis])/direction[axis];
            let b=(1.0-start[axis])/direction[axis];
            interval.x=max(interval.x,min(a,b));interval.y=min(interval.y,max(a,b));
        }
    }
    return interval;
}
fn sweep_distance(p:vec3f)->f32{
    let uvw=clamp((local_position(p)-vsdf.bmin.xyz)*vsdf.inv_size.xyz,vec3f(0),vec3f(1));
    return sample_sdf(uvw).w*vsdf.contact.w;
}

fn sweep_normal(p:vec3<f32>) -> vec3<f32> {
    let uvw=clamp((local_position(p)-vsdf.bmin.xyz)*vsdf.inv_size.xyz,
        vec3<f32>(0.001),vec3<f32>(0.999));
    let n=sample_sdf(uvw).xyz;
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
    let i = gid.x;
    let nverts = vsdf.counts.x;
    if (vsdf.bmin.w < 0.5 || i >= nverts || vel_curr[i].w > 0.5) { return; }

    let p = candidate[i].xyz;
    let previous = pos_curr[i].xyz;
    let dt = vsdf.inv_size.w;
    // Sweep in the collider's translating/rotating frame. Angular motion is
    // linearized at the previous contact point over this single substep.
    let surface_velocity = vsdf.linear_vel.xyz
        + cross(vsdf.angular_vel.xyz, previous - vsdf.world_origin.xyz);
    let relative_end = p - dt * surface_velocity;
    let local_start = local_position(previous);
    let local_end = local_position(relative_end);
    let uv_start=(local_start-vsdf.bmin.xyz)*vsdf.inv_size.xyz;
    let uv_end=(local_end-vsdf.bmin.xyz)*vsdf.inv_size.xyz;
    let interval=sweep_interval(uv_start,uv_end);
    let started_outside=any(uv_start<vec3f(0)) || any(uv_start>vec3f(1));
    let delta = relative_end - previous;
    let travel = length(delta);
    // Initial interpenetration is handled by the endpoint projector below.
    // Sphere tracing only starts from a separated point; otherwise an
    // already resting cloth vertex would become stuck at its old position.
    if (travel > 1.0e-5 && interval.y>=interval.x
        && (started_outside || sweep_distance(previous)>vsdf.contact.x+1.0e-4)) {
        var marched = interval.x*travel;
        let exit_distance=interval.y*travel;
        let sparse = vsdf.counts.y > 0u;
        let max_steps = select(48u, 192u, sparse);
        let brick_world = vec3<f32>(8.0 / f32(max(vsdf.counts.z, 8u)))
            / vsdf.inv_size.xyz * vsdf.contact.w;
        let missing_brick_step = max(0.25 * min(brick_world.x, min(brick_world.y, brick_world.z)), 1.0e-4);
        for (var step = 0u; step < max_steps; step++) {
            let probe = previous + delta * (marched / travel);
            let probe_uvw=clamp(mix(uv_start,uv_end,marched/travel),vec3f(0),vec3f(1));
            let sdf_distance=sample_sdf(probe_uvw).w*vsdf.contact.w;
            // An unallocated sparse brick returns +65504, not a geometric
            // distance. Never use that sentinel as a sphere-tracing step:
            // doing so skips a whole colliding brick along a fast sweep.
            if (sparse && sdf_distance >= 65500.0 * vsdf.contact.w) {
                marched += missing_brick_step;
                if (marched > exit_distance) { break; }
                continue;
            }
            let clearance = sdf_distance - vsdf.contact.x;
            if (clearance <= 1.0e-4) {
                let normal = sweep_normal(probe);
                candidate[i] = vec4<f32>(
                    probe - min(clearance, 0.0) * normal + dt * surface_velocity,
                    candidate[i].w
                );
                return;
            }
            marched += max(0.75 * clearance, 1.0e-4);
            if (marched > exit_distance) { break; }
        }
    }

    let uvw = (local_position(p) - vsdf.bmin.xyz) * vsdf.inv_size.xyz;
    if (any(uvw < vec3<f32>(0.0)) || any(uvw > vec3<f32>(1.0))) { return; }

    let s4 = sample_sdf(uvw);
    if (s4.w * vsdf.contact.w < vsdf.contact.x) {
        let n_len = length(s4.xyz);
        if (n_len > 1.0e-5) {
            candidate[i] = vec4<f32>(
                p + (vsdf.contact.x - s4.w * vsdf.contact.w)
                    * rotate(vsdf.rotation, s4.xyz / n_len),
                candidate[i].w
            );
        }
    }
}
