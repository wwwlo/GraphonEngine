// Derived from tinyNeDO, Apache-2.0; see vendor/tinynedo/LICENSE and NOTICE.
// ============================================================================
// Tiny-NeDO v3 — GPU Rigid-Deformable Coupling (WGSL)
// ============================================================================
// Deformable cloth/tet vertices accumulate Newton's 3rd-law reaction forces
// (+F) and contact lever-arm torques (r x F) atomically into `rigid_acc`, and
// `rigid_integrate` advances linear velocity, angular velocity, position, and
// unit quaternion purely on GPU. GraphonEngine's GPU-only mode has no readback;
// Hybrid mode asynchronously reads only the compact reaction accumulator.
// ============================================================================

const FORCE_SCALE: f32 = 1024.0;
struct RigidBody {
    pos_invm: vec4<f32>,    // xyz = center, w = inv_mass (0 = kinematic)
    vel_rad: vec4<f32>,     // xyz = linear velocity; w = radius of sphere/capsule/cylinder/cone
    quat: vec4<f32>,        // xyzw = unit orientation quaternion
    omega_invi: vec4<f32>,  // xyz = angular vel, w = inv_inertia
    half_kind: vec4<f32>,   // xyz = OBB half extents, y = axial half-height for rounded shapes
                            // w = kind (0=off, 1=sphere, 2=box, 3=capsule, 4=cylinder, 5=cone)
};

struct RigidParams {
    num_verts: u32,
    num_bodies: u32,
    dt: f32,
    gravity: f32,
    contact_r: f32,
    sdf_k: f32,
    friction: f32,
    floor_y: f32,
    restitution: f32,
    lin_damp: f32,
    ang_damp: f32,
    impulse_gain: f32,
};

@group(0) @binding(0) var<uniform> rp: RigidParams;
@group(0) @binding(1) var<storage, read_write> bodies: array<RigidBody>;
@group(0) @binding(2) var<storage, read_write> rigid_acc: array<atomic<i32>>; // 8 i32/body: fx,fy,fz, tx,ty,tz, pad,pad
@group(0) @binding(3) var<storage, read> pos_curr: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> candidate: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read> vel_curr: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> grad_u32: array<atomic<u32>>;

// GraphonEngine adaptation: bounded atomic accumulation and safe sphere center.
fn bounded_add(index: u32, delta: i32) {
    var old = atomicLoad(&rigid_acc[index]);
    loop {
        let next = clamp(old + delta, -1000000000, 1000000000);
        let result = atomicCompareExchangeWeak(&rigid_acc[index], old, next);
        if (result.exchanged) { break; }
        old = result.old_value;
    }
}


fn atomicAddF32_r(idx: u32, delta: f32) {
    if (delta == 0.0) { return; }
    var old_bits = atomicLoad(&grad_u32[idx]);
    loop {
        let new_bits = bitcast<u32>(bitcast<f32>(old_bits) + delta);
        let res = atomicCompareExchangeWeak(&grad_u32[idx], old_bits, new_bits);
        if (res.exchanged) { break; }
        old_bits = res.old_value;
    }
}

fn quat_rot(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

fn quat_inv_rot(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let qc = vec4<f32>(-q.xyz, q.w);
    return quat_rot(qc, v);
}

// Exact capped-cone SDF in radial/axial space: base at -h, tip at +h.
fn rigid_cone_sdf(p: vec3<f32>, h: f32, radius: f32) -> f32 {
    let q = vec2<f32>(length(p.xz), p.y);
    let tip = vec2<f32>(0.0, h);
    let side = vec2<f32>(-radius, 2.0 * h);
    let cap = vec2<f32>(q.x - min(q.x, select(radius, 0.0, q.y > 0.0)), abs(q.y) - h);
    let wall = q - tip + side * clamp(dot(tip - q, side) / dot(side, side), 0.0, 1.0);
    let sign = select(1.0, -1.0, wall.x < 0.0 && cap.y < 0.0);
    return sign * sqrt(min(dot(cap, cap), dot(wall, wall)));
}

fn eval_rigid_sdf(b: RigidBody, p: vec3<f32>) -> vec4<f32> {
    let rel = p - b.pos_invm.xyz;
    let kind = b.half_kind.w;
    if (kind < 1.5) {
        // Sphere
        let d = length(rel);
        return vec4<f32>(select(vec3<f32>(0.0, 1.0, 0.0), rel / max(d, 1.0e-6), d > 1.0e-6), d - b.vel_rad.w);
    }
    let lp = quat_inv_rot(b.quat, rel);
    if (kind >= 2.5 && kind < 3.5) {
        // Axis-aligned capsule in local space, rotated by the rigid quaternion.
        let axis_point = vec3<f32>(0.0, clamp(lp.y, -b.half_kind.y, b.half_kind.y), 0.0);
        let sep = lp - axis_point;
        let dist = length(sep);
        let normal = select(vec3<f32>(0.0, 1.0, 0.0), sep / max(dist, 1.0e-6), dist > 1.0e-6);
        return vec4<f32>(normalize(quat_rot(b.quat, normal)), dist - b.vel_rad.w);
    }
    if (kind >= 3.5 && kind < 4.5) {
        // Exact SDF for an oriented finite cylinder.
        let radial = length(lp.xz);
        let q = vec2<f32>(radial - b.vel_rad.w, abs(lp.y) - b.half_kind.y);
        let outside = max(q, vec2<f32>(0.0));
        let dist = length(outside) + min(max(q.x, q.y), 0.0);
        let side_normal = vec3<f32>(lp.x / max(radial, 1.0e-6), 0.0, lp.z / max(radial, 1.0e-6));
        let cap_normal = vec3<f32>(0.0, select(-1.0, 1.0, lp.y >= 0.0), 0.0);
        var normal = select(cap_normal, side_normal, q.x > q.y);
        if (q.x > 0.0 && q.y > 0.0) {
            normal = (q.x * side_normal + q.y * cap_normal) / max(length(outside), 1.0e-6);
        }
        if (dot(normal, normal) < 1.0e-10) { normal = cap_normal; }
        return vec4<f32>(normalize(quat_rot(b.quat, normal)), dist);
    }
    if (kind >= 4.5) {
        // Cone's signed-distance derivative is sampled locally; no mesh proxy
        // or GPU-to-CPU geometry transfer is required.
        let h = b.half_kind.y;
        let r = b.vel_rad.w;
        let dist = rigid_cone_sdf(lp, h, r);
        let e = 1.0e-4 * max(1.0, max(h, r));
        let dx = vec3<f32>(e, 0.0, 0.0);
        let dy = vec3<f32>(0.0, e, 0.0);
        let dz = vec3<f32>(0.0, 0.0, e);
        var normal = vec3<f32>(
            rigid_cone_sdf(lp + dx, h, r) - rigid_cone_sdf(lp - dx, h, r),
            rigid_cone_sdf(lp + dy, h, r) - rigid_cone_sdf(lp - dy, h, r),
            rigid_cone_sdf(lp + dz, h, r) - rigid_cone_sdf(lp - dz, h, r)
        );
        if (dot(normal, normal) < 1.0e-10) { normal = vec3<f32>(0.0, 1.0, 0.0); }
        return vec4<f32>(normalize(quat_rot(b.quat, normalize(normal))), dist);
    }
    // Oriented box from unit quaternion
    let q = abs(lp) - b.half_kind.xyz;
    let sgn = vec3<f32>(
        select(-1.0, 1.0, lp.x >= 0.0),
        select(-1.0, 1.0, lp.y >= 0.0),
        select(-1.0, 1.0, lp.z >= 0.0)
    );
    let out_v = max(q, vec3<f32>(0.0));
    let out_d = length(out_v);
    var dist: f32;
    var ln: vec3<f32>;
    if (out_d > 1.0e-7) {
        dist = out_d;
        ln = sgn * (out_v / out_d);
    } else {
        if (q.x >= q.y && q.x >= q.z) { dist = q.x; ln = vec3<f32>(sgn.x, 0.0, 0.0); }
        else if (q.y >= q.z) { dist = q.y; ln = vec3<f32>(0.0, sgn.y, 0.0); }
        else { dist = q.z; ln = vec3<f32>(0.0, 0.0, sgn.z); }
    }
    return vec4<f32>(normalize(quat_rot(b.quat, ln)), dist);
}

@compute @workgroup_size(16)
fn rigid_clear_forces(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < rp.num_bodies * 8u) {
        atomicStore(&rigid_acc[i], 0);
    }
}

// Evaluate contact on deformable vertices AND accumulate 3rd-law force & torque on rigid bodies!
@compute @workgroup_size(64)
fn rigid_contact_couple(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= rp.num_verts || rp.num_bodies == 0u) { return; }
    let x = candidate[i].xyz;
    let xp = pos_curr[i].xyz;
    let eps = max(0.01 * rp.dt, 1.0e-6);

    for (var bi: u32 = 0u; bi < rp.num_bodies; bi++) {
        let b = bodies[bi];
        if (b.half_kind.w < 0.5) { continue; }
        let sdf = eval_rigid_sdf(b, x);
        // Deep penetrations are projected separately; cap gradient energy here.
        let pen = clamp(rp.contact_r - sdf.w, 0.0, 1.0);
        if (pen <= 0.0) { continue; }

        let n = sdf.xyz;
        let r_arm = x - b.pos_invm.xyz;
        let surf_v = b.vel_rad.xyz + cross(b.omega_invi.xyz, r_arm);
        let rel_u = (x - xp) - rp.dt * surf_v;

        let load = 3.0 * rp.sdf_k * pen * pen;
        var g_col = -load * n;
        let u_t = rel_u - dot(rel_u, n) * n;
        let s = length(u_t);
        if (s > 1.0e-8 && rp.friction > 0.0) {
            let dpsi = select(1.0, (2.0 * s) / eps - (s * s) / (eps * eps), s < eps);
            g_col += (rp.friction * load * dpsi / s) * u_t;
        }

        // Apply gradient to deformable vertex
        let base = i * 4u;
        atomicAddF32_r(base + 0u, g_col.x);
        atomicAddF32_r(base + 1u, g_col.y);
        atomicAddF32_r(base + 2u, g_col.z);

        // Newton's 3rd Law: force on deformable = -g_col => force on rigid body = +g_col!
        if (b.pos_invm.w > 0.0) {
            let f_rb = clamp(g_col * rp.impulse_gain, vec3<f32>(-400.0), vec3<f32>(400.0));
            let tau_rb = clamp(cross(r_arm, f_rb), vec3<f32>(-200.0), vec3<f32>(200.0));
            let ab = bi * 8u;
            bounded_add(ab + 0u, i32(round(f_rb.x * FORCE_SCALE)));
            bounded_add(ab + 1u, i32(round(f_rb.y * FORCE_SCALE)));
            bounded_add(ab + 2u, i32(round(f_rb.z * FORCE_SCALE)));
            bounded_add(ab + 3u, i32(round(tau_rb.x * FORCE_SCALE)));
            bounded_add(ab + 4u, i32(round(tau_rb.y * FORCE_SCALE)));
            bounded_add(ab + 5u, i32(round(tau_rb.z * FORCE_SCALE)));
        }
    }
}

@compute @workgroup_size(64)
fn rigid_project_sdf(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= rp.num_verts || rp.num_bodies == 0u) { return; }
    if (vel_curr[i].w > 0.5) { return; }
    var p = candidate[i].xyz;
    for (var bi: u32 = 0u; bi < rp.num_bodies; bi++) {
        let b = bodies[bi];
        if (b.half_kind.w < 0.5) { continue; }
        let sdf = eval_rigid_sdf(b, p);
        if (sdf.w < 0.0) {
            p -= sdf.w * sdf.xyz;
        }
    }
    candidate[i] = vec4<f32>(p, candidate[i].w);
}

@compute @workgroup_size(16)
fn rigid_integrate(@builtin(global_invocation_id) gid: vec3<u32>) {
    let bi = gid.x;
    if (bi >= rp.num_bodies) { return; }
    var b = bodies[bi];
    if (b.half_kind.w < 0.5 || b.pos_invm.w <= 0.0) { return; }

    let ab = bi * 8u;
    let inv_s = 1.0 / FORCE_SCALE;
    let f_ext = vec3<f32>(
        f32(atomicLoad(&rigid_acc[ab + 0u])) * inv_s,
        f32(atomicLoad(&rigid_acc[ab + 1u])) * inv_s,
        f32(atomicLoad(&rigid_acc[ab + 2u])) * inv_s
    );
    let tau_ext = vec3<f32>(
        f32(atomicLoad(&rigid_acc[ab + 3u])) * inv_s,
        f32(atomicLoad(&rigid_acc[ab + 4u])) * inv_s,
        f32(atomicLoad(&rigid_acc[ab + 5u])) * inv_s
    );

    // Symplectic Euler linear + angular velocity integration
    let damp_l = exp(-rp.lin_damp * rp.dt);
    let damp_a = exp(-rp.ang_damp * rp.dt);
    var v = b.vel_rad.xyz * damp_l + rp.dt * (f_ext * b.pos_invm.w + vec3<f32>(0.0, -rp.gravity, 0.0));
    var w = b.omega_invi.xyz * damp_a + rp.dt * (tau_ext * b.omega_invi.w);
    v = clamp(v, vec3<f32>(-8.0), vec3<f32>(8.0));
    w = clamp(w, vec3<f32>(-10.0), vec3<f32>(10.0));

    var pos = b.pos_invm.xyz + rp.dt * v;

    // Floor contact for rigid body
    var min_y = b.vel_rad.w;
    if (b.half_kind.w >= 1.5 && b.half_kind.w < 2.5) {
        min_y = length(b.half_kind.xyz) * 0.65;
    } else if (b.half_kind.w >= 2.5) {
        // Conservative floor support for rotated axial primitives.
        min_y = b.half_kind.y + b.vel_rad.w;
    }
    if (pos.y < rp.floor_y + min_y) {
        pos.y = rp.floor_y + min_y;
        if (v.y < 0.0) { v.y = -v.y * rp.restitution; }
        v.x *= 0.92; v.z *= 0.92;
        w *= 0.94;
    }

    // Quaternion integration: q' = normalize(q + 0.5 * dt * (w, 0) * q)
    let q = b.quat;
    let dq = 0.5 * rp.dt * vec4<f32>(
         w.x * q.w + w.y * q.z - w.z * q.y,
        -w.x * q.z + w.y * q.w + w.z * q.x,
         w.x * q.y - w.y * q.x + w.z * q.w,
        -w.x * q.x - w.y * q.y - w.z * q.z
    );
    b.quat = normalize(q + dq);
    b.pos_invm = vec4<f32>(pos, b.pos_invm.w);
    b.vel_rad = vec4<f32>(v, b.vel_rad.w);
    b.omega_invi = vec4<f32>(w, b.omega_invi.w);
    bodies[bi] = b;
}
