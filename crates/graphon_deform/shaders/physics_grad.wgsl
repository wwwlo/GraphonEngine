// ============================================================================
// Physics Incremental Potential Gradients + Zero-Readback VT & EE Broadphase (WGSL)
//
// Exact NeDO energy formulation + WebGPU production extensions:
//   - Inertial + gravity + soft Gaussian multi-vertex finger pinch spring
//   - Kinematic moving bone pins (per-vertex pin_targets GPU buffer)
//   - Analytical SDF colliders: Floor + Moving/Spinning Sphere + Oriented Rigid ABD Box
//     + Legacy CapsuleSet compatibility input (32 entries, not an engine scene limit)
//   - GraphonEngine Stage 16 dynamic scene colliders: primitives + Hull/Mesh SDF
//   - Stable Neo-Hookean + Anisotropic Warp/Weft membrane + dihedral hinge bending
//   - Directional wind + aerodynamic lift & drag per triangle
//   - Zero-readback Spatial-Hash Broadphase for BOTH VT & EE with indirect GPU dispatch
// ============================================================================

struct SimParams {
    num_verts: u32,
    num_faces: u32,
    num_hinges: u32,
    num_edges: u32,
    dt: f32,
    gravity: f32,
    damping: f32,
    mu: f32,
    bulk: f32,
    stretch_slope: f32,
    contact_r: f32,
    contact_k: f32,
    friction: f32,
    friction_eps: f32,
    query_radius: f32,
    curv_thresh: f32,          // >0.5 => spinning sphere (omega_y = sphere_vel.y)
    pull_target: vec4<f32>,    // xyz = cursor 3D pos, w = stiffness (0 = inactive)
    pull_vertex: u32,
    max_vt_pairs: u32,
    rest_excl_r2: f32,         // Squared rest-pose exclusion radius for same-layer neighbors
    hash_table_mask: u32,      // power-of-2 - 1 (e.g. 16383)
    sphere_pos: vec4<f32>,     // xyz = center, w = radius
    sphere_vel: vec4<f32>,     // xyz = vel/omega, w = sdf_stiffness
    // Oriented Rigid ABD Box collider
    box_pos: vec4<f32>,        // xyz = center, w = active (>0.5)
    box_half: vec4<f32>,       // xyz = half extents, w = pinch_radius (e.g. 0.085)
    box_rot0: vec4<f32>,       // xyz = local X axis in world, w = box_vx
    box_rot1: vec4<f32>,       // xyz = local Y axis in world, w = box_vy
    box_rot2: vec4<f32>,       // xyz = local Z axis in world, w = box_vz
    ee_params: vec4<u32>,      // x = max_ee_pairs, y = enable_ee, z = num_capsules, w = use_pin_targets
    wind_vec: vec4<f32>,       // xyz = wind velocity (m/s), w = aero drag coeff (0 = off)
    aniso_params: vec4<f32>,   // x = warp_scale, y = weft_scale, z = aero_lift, w = floor_y
};

struct Capsule {
    p0_r: vec4<f32>,           // xyz = endpoint A, w = radius
    p1_pad: vec4<f32>,         // xyz = endpoint B, w = 0
    vel: vec4<f32>,            // xyz = linear velocity, w = 0
    angular: vec4<f32>,
};

struct CapsuleSet {
    count: u32,
    _p0: u32,
    _p1: u32,
    _p2: u32,
    caps: array<Capsule, 32>,
};

struct CollisionParams {
    count: u32,
    deform_layer: u32,
    owner_lo: u32,
    owner_hi: u32,
};

struct SceneCollider {
    metadata: vec4<u32>,
    entity: vec4<u32>,
    center_radius: vec4<f32>,
    rotation: vec4<f32>,
    shape: vec4<f32>,
    motion_origin: vec4<f32>,
    linear_friction: vec4<f32>,
    angular_stiffness: vec4<f32>,
    material: vec4<f32>,
};

struct SceneTriangle {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
};

// Group 0: Uniforms & static mesh topology
@group(0) @binding(0) var<uniform> sim: SimParams;
@group(0) @binding(1) var<storage, read> faces: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> face_dm_area: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> face_area: array<f32>;
@group(0) @binding(4) var<storage, read> hinges: array<vec4<u32>>;
@group(0) @binding(5) var<storage, read> hinge_weight: array<f32>;
@group(0) @binding(6) var<storage, read> edges: array<vec2<u32>>;
@group(0) @binding(7) var<storage, read> rest_pos: array<vec4<f32>>; // (rx, ry, rz, layer_id)
@group(0) @binding(8) var<storage, read> face_fiber: array<vec4<f32>>; // warp.xy, weft.zw

// Group 1: Dynamic per-vertex state
@group(1) @binding(0) var<storage, read_write> pos_curr: array<vec4<f32>>;
@group(1) @binding(1) var<storage, read_write> vel_curr: array<vec4<f32>>;
@group(1) @binding(2) var<storage, read_write> inertial: array<vec4<f32>>;
@group(1) @binding(3) var<storage, read_write> candidate: array<vec4<f32>>;
@group(1) @binding(4) var<storage, read_write> grad_u32: array<atomic<u32>>;
@group(1) @binding(5) var<storage, read_write> pred_disp: array<vec4<f32>>;

// Group 2: Zero-readback self-contact broadphase (VT + EE)
@group(2) @binding(0) var<storage, read_write> hash_head: array<atomic<u32>>;
@group(2) @binding(1) var<storage, read_write> prim_next: array<u32>;
@group(2) @binding(2) var<storage, read_write> vt_pairs: array<vec2<u32>>;
@group(2) @binding(3) var<storage, read_write> pair_counts: array<atomic<u32>>; // [0]=vt, [1]=ee
@group(2) @binding(4) var<storage, read_write> ee_pairs: array<vec2<u32>>;      // [max_ee_pairs]

// Group 3: legacy inputs + Stage 16 dynamic scene collider stream
@group(3) @binding(0) var<uniform> cap_set: CapsuleSet;
@group(3) @binding(1) var<storage, read> pin_targets: array<vec4<f32>>; // xyz = target, w > 0.5 active
@group(3) @binding(2) var<uniform> collision_params: CollisionParams;
@group(3) @binding(3) var<storage, read> scene_colliders: array<SceneCollider>;
@group(3) @binding(4) var<storage, read> collision_tris: array<SceneTriangle>;

fn atomicAddF32(idx: u32, delta: f32) {
    if (delta == 0.0) { return; }
    var old_bits = atomicLoad(&grad_u32[idx]);
    loop {
        let new_bits = bitcast<u32>(bitcast<f32>(old_bits) + delta);
        let res = atomicCompareExchangeWeak(&grad_u32[idx], old_bits, new_bits);
        if (res.exchanged) { break; }
        old_bits = res.old_value;
    }
}

fn add_grad_vec3(v_idx: u32, g: vec3<f32>) {
    let base = v_idx * 4u;
    atomicAddF32(base + 0u, g.x);
    atomicAddF32(base + 1u, g.y);
    atomicAddF32(base + 2u, g.z);
}

fn eval_contact_and_friction(
    gap: f32,
    normal: vec3<f32>,
    rel_disp: vec3<f32>,
    radius: f32,
    stiffness: f32,
    mu_f: f32,
    eps: f32,
) -> vec3<f32> {
    let pen = max(radius - gap, 0.0);
    if (pen <= 0.0) { return vec3<f32>(0.0); }
    let load = 3.0 * stiffness * pen * pen;
    var g = -load * normal;
    let u_t = rel_disp - dot(rel_disp, normal) * normal;
    let s = length(u_t);
    if (s > 1.0e-8 && mu_f > 0.0) {
        let dpsi = select(1.0, (2.0 * s) / eps - (s * s) / (eps * eps), s < eps);
        g += (mu_f * load * dpsi / s) * u_t;
    }
    return g;
}

// Capsule SDF: returns vec4(nx, ny, nz, signed_distance)
fn eval_capsule_sdf(p: vec3<f32>, a: vec3<f32>, b: vec3<f32>, r: f32) -> vec4<f32> {
    let ab = b - a;
    let ab2 = dot(ab, ab);
    let t = select(0.0, clamp(dot(p - a, ab) / ab2, 0.0, 1.0), ab2 > 1.0e-10);
    let q = a + t * ab;
    let rel = p - q;
    let d = max(length(rel), 1.0e-6);
    return vec4<f32>(rel / d, d - r);
}

// Oriented Rigid ABD Box SDF: returns vec4(nx, ny, nz, signed_distance)
fn eval_box_sdf(p: vec3<f32>) -> vec4<f32> {
    let rel = p - sim.box_pos.xyz;
    let lx = dot(rel, sim.box_rot0.xyz);
    let ly = dot(rel, sim.box_rot1.xyz);
    let lz = dot(rel, sim.box_rot2.xyz);
    let lp = vec3<f32>(lx, ly, lz);
    let q = abs(lp) - sim.box_half.xyz;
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
        if (q.x >= q.y && q.x >= q.z) {
            dist = q.x;
            ln = vec3<f32>(sgn.x, 0.0, 0.0);
        } else if (q.y >= q.z) {
            dist = q.y;
            ln = vec3<f32>(0.0, sgn.y, 0.0);
        } else {
            dist = q.z;
            ln = vec3<f32>(0.0, 0.0, sgn.z);
        }
    }
    let wn = normalize(ln.x * sim.box_rot0.xyz + ln.y * sim.box_rot1.xyz + ln.z * sim.box_rot2.xyz);
    return vec4<f32>(wn, dist);
}


fn quat_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

fn quat_inv_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return quat_rotate(vec4<f32>(-q.xyz, q.w), v);
}

fn sign_nonzero(v: f32) -> f32 {
    return select(-1.0, 1.0, v >= 0.0);
}

fn eval_local_box_sdf(p: vec3<f32>, half: vec3<f32>) -> vec4<f32> {
    let q = abs(p) - half;
    let out_v = max(q, vec3<f32>(0.0));
    let out_d = length(out_v);
    let sg = vec3<f32>(sign_nonzero(p.x), sign_nonzero(p.y), sign_nonzero(p.z));
    if (out_d > 1.0e-7) {
        return vec4<f32>(sg * (out_v / out_d), out_d);
    }
    if (q.x >= q.y && q.x >= q.z) {
        return vec4<f32>(sg.x, 0.0, 0.0, q.x);
    }
    if (q.y >= q.z) {
        return vec4<f32>(0.0, sg.y, 0.0, q.y);
    }
    return vec4<f32>(0.0, 0.0, sg.z, q.z);
}

fn eval_cylinder_sdf(p: vec3<f32>, radius: f32, half_height: f32) -> vec4<f32> {
    let rho = length(p.xz);
    var radial = vec2<f32>(1.0, 0.0);
    if (rho > 1.0e-7) {
        radial = p.xz / rho;
    }
    let dx = rho - radius;
    let dy = abs(p.y) - half_height;
    let outside = vec2<f32>(max(dx, 0.0), max(dy, 0.0));
    let out_d = length(outside);
    let dist = min(max(dx, dy), 0.0) + out_d;
    let sy = sign_nonzero(p.y);
    var n = vec3<f32>(radial.x, 0.0, radial.y);
    if (out_d > 1.0e-7) {
        if (outside.x > 0.0 && outside.y > 0.0) {
            n = vec3<f32>(
                radial.x * outside.x / out_d,
                sy * outside.y / out_d,
                radial.y * outside.x / out_d
            );
        } else if (outside.y > 0.0) {
            n = vec3<f32>(0.0, sy, 0.0);
        }
    } else if (dy > dx) {
        n = vec3<f32>(0.0, sy, 0.0);
    }
    return vec4<f32>(n, dist);
}

fn eval_cone_sdf(p: vec3<f32>, radius: f32, half_height: f32) -> vec4<f32> {
    let h = max(half_height, 1.0e-7);
    let rho = length(p.xz);
    var radial = vec2<f32>(1.0, 0.0);
    if (rho > 1.0e-7) {
        radial = p.xz / rho;
    }
    let a = vec2<f32>(radius, -h);
    let b = vec2<f32>(0.0, h);
    let q = vec2<f32>(rho, p.y);
    let ab = b - a;
    let side_t = clamp(dot(q - a, ab) / max(dot(ab, ab), 1.0e-12), 0.0, 1.0);
    let side = a + side_t * ab;
    let side_delta = q - side;
    let side_d2 = dot(side_delta, side_delta);
    let base = vec2<f32>(clamp(rho, 0.0, radius), -h);
    let base_delta = q - base;
    let base_d2 = dot(base_delta, base_delta);
    let allowed_radius = radius * clamp((h - p.y) / (2.0 * h), 0.0, 1.0);
    let inside = p.y >= -h && p.y <= h && rho <= allowed_radius;
    let signed = select(1.0, -1.0, inside);
    if (side_d2 <= base_d2) {
        let n2 = normalize(vec2<f32>(2.0 * h, radius));
        return vec4<f32>(
            radial.x * n2.x,
            n2.y,
            radial.y * n2.x,
            signed * sqrt(max(side_d2, 0.0))
        );
    }
    return vec4<f32>(0.0, -1.0, 0.0, signed * sqrt(max(base_d2, 0.0)));
}

fn closest_point_scene_triangle(
    p: vec3<f32>,
    a: vec3<f32>,
    b: vec3<f32>,
    c: vec3<f32>,
) -> vec3<f32> {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if (d1 <= 0.0 && d2 <= 0.0) { return a; }
    let bp = p - b;
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if (d3 >= 0.0 && d4 <= d3) { return b; }
    let vc = d1 * d4 - d3 * d2;
    if (vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0) {
        let v = d1 / (d1 - d3);
        return a + v * ab;
    }
    let cp = p - c;
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if (d6 >= 0.0 && d5 <= d6) { return c; }
    let vb = d5 * d2 - d1 * d6;
    if (vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0) {
        let w = d2 / (d2 - d6);
        return a + w * ac;
    }
    let va = d3 * d6 - d5 * d4;
    if (va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0) {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b + w * (c - b);
    }
    let inv = 1.0 / max(va + vb + vc, 1.0e-20);
    let v = vb * inv;
    let w = vc * inv;
    return a + v * ab + w * ac;
}

fn scene_collider_enabled(c: SceneCollider) -> bool {
    let layer = collision_params.deform_layer & 0xffu;
    if (layer >= 16u) { return false; }
    if ((c.metadata.y & (1u << layer)) == 0u) { return false; }
    if ((collision_params.deform_layer & 0x80000000u) != 0u
        && c.entity.x == collision_params.owner_lo
        && c.entity.y == collision_params.owner_hi) {
        return false;
    }
    return true;
}

fn eval_hull_scene_sdf(c: SceneCollider, p: vec3<f32>) -> vec4<f32> {
    var best_d = -1.0e30;
    var best_n = vec3<f32>(0.0, 1.0, 0.0);
    let tri_len = arrayLength(&collision_tris);
    let end = min(c.metadata.z + c.metadata.w, tri_len);
    for (var index = c.metadata.z; index < end; index++) {
        let tri = collision_tris[index];
        let raw_n = cross(tri.b.xyz - tri.a.xyz, tri.c.xyz - tri.a.xyz);
        let n_len = length(raw_n);
        if (n_len <= 1.0e-8) { continue; }
        let n = raw_n / n_len;
        let d = dot(p - tri.a.xyz, n);
        if (d > best_d) {
            best_d = d;
            best_n = n;
        }
    }
    if (best_d <= -9.0e29) {
        return vec4<f32>(0.0, 1.0, 0.0, 1.0e30);
    }
    return vec4<f32>(best_n, best_d);
}

fn eval_mesh_scene_sdf(c: SceneCollider, p: vec3<f32>) -> vec4<f32> {
    var best_d2 = 1.0e30;
    var best_delta = vec3<f32>(0.0);
    var best_face_n = vec3<f32>(0.0, 1.0, 0.0);
    let tri_len = arrayLength(&collision_tris);
    let end = min(c.metadata.z + c.metadata.w, tri_len);
    for (var index = c.metadata.z; index < end; index++) {
        let tri = collision_tris[index];
        let raw_n = cross(tri.b.xyz - tri.a.xyz, tri.c.xyz - tri.a.xyz);
        let n_len = length(raw_n);
        if (n_len <= 1.0e-8) { continue; }
        let closest = closest_point_scene_triangle(p, tri.a.xyz, tri.b.xyz, tri.c.xyz);
        let delta = p - closest;
        let d2 = dot(delta, delta);
        if (d2 < best_d2) {
            best_d2 = d2;
            best_delta = delta;
            best_face_n = raw_n / n_len;
        }
    }
    if (best_d2 >= 9.0e29) {
        return vec4<f32>(0.0, 1.0, 0.0, 1.0e30);
    }
    let d = sqrt(max(best_d2, 0.0));
    let side = select(-1.0, 1.0, dot(best_delta, best_face_n) >= 0.0);
    var n = best_face_n;
    if (d > 1.0e-7) {
        n = side * best_delta / d;
    }
    return vec4<f32>(n, side * d);
}

fn eval_scene_sdf(c: SceneCollider, p_world: vec3<f32>) -> vec4<f32> {
    if (!scene_collider_enabled(c)) {
        return vec4<f32>(0.0, 1.0, 0.0, 1.0e30);
    }
    let bound = c.material.y;
    if (bound > 0.0
        && distance(p_world, c.center_radius.xyz) > bound + max(c.material.x, 0.0)) {
        return vec4<f32>(0.0, 1.0, 0.0, 1.0e30);
    }

    let local = quat_inv_rotate(c.rotation, p_world - c.center_radius.xyz);
    var result = vec4<f32>(0.0, 1.0, 0.0, 1.0e30);
    switch c.metadata.x {
        case 1u: {
            let d = max(length(local), 1.0e-7);
            result = vec4<f32>(local / d, d - c.center_radius.w);
        }
        case 2u: {
            let hh = c.shape.y;
            result = eval_capsule_sdf(
                local,
                vec3<f32>(0.0, -hh, 0.0),
                vec3<f32>(0.0, hh, 0.0),
                c.shape.x
            );
        }
        case 3u: {
            result = eval_local_box_sdf(local, c.shape.xyz);
        }
        case 4u: {
            let n = normalize(c.shape.xyz);
            result = vec4<f32>(n, dot(local, n));
        }
        case 5u: {
            result = eval_cylinder_sdf(local, c.shape.x, c.shape.y);
        }
        case 6u: {
            result = eval_cone_sdf(local, c.shape.x, c.shape.y);
        }
        case 7u: {
            result = eval_hull_scene_sdf(c, local);
        }
        case 8u: {
            result = eval_mesh_scene_sdf(c, local);
        }
        default: {}
    }

    let local_n_len = length(result.xyz);
    if (local_n_len <= 1.0e-8 || result.w >= 9.0e29) {
        return vec4<f32>(0.0, 1.0, 0.0, result.w);
    }
    let world_n = normalize(quat_rotate(c.rotation, result.xyz / local_n_len));
    return vec4<f32>(world_n, result.w);
}

fn project_scene_colliders(p: vec3<f32>) -> vec3<f32> {
    var projected = p;
    let count = min(collision_params.count, arrayLength(&scene_colliders));
    for (var ci: u32 = 0u; ci < count; ci++) {
        let c = scene_colliders[ci];
        let sdf = eval_scene_sdf(c, projected);
        let thickness = max(c.material.x, 0.0);
        if (sdf.w < thickness) {
            projected += (thickness - sdf.w) * sdf.xyz;
        }
    }
    return projected;
}

// ============================================================================
// 1. prepare_step — Ballistic gravity predictor + kinematic bone pins
// ============================================================================
@compute @workgroup_size(64)
fn prepare_step(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= sim.num_verts) { return; }
    let p = pos_curr[i];
    let v = vel_curr[i];
    let pinned = v.w > 0.5;
    let damp = exp(-sim.damping * sim.dt);
    let y = p.xyz + (sim.dt * damp) * v.xyz;

    if (pinned) {
        var pin_tgt = p.xyz;
        if (sim.ee_params.w > 0u) {
            let pt = pin_targets[i];
            if (pt.w > 0.5) {
                pin_tgt = pt.xyz;
            }
        }
        inertial[i] = vec4<f32>(pin_tgt, p.w);
        candidate[i] = vec4<f32>(p.xyz, v.w);
        pred_disp[i] = vec4<f32>(pin_tgt - p.xyz, 1.0);
        return;
    }

    inertial[i] = vec4<f32>(y, p.w);
    var pred = y;
    pred.y -= sim.gravity * sim.dt * sim.dt;
    pred.y = max(pred.y, sim.aniso_params.w);
    if (sim.sphere_pos.w > 0.0) {
        let rel = pred - sim.sphere_pos.xyz;
        let dist = max(length(rel), 1.0e-6);
        if (dist < sim.sphere_pos.w) {
            pred = sim.sphere_pos.xyz + rel * (sim.sphere_pos.w / dist);
        }
    }
    if (sim.box_pos.w > 0.5) {
        let bs = eval_box_sdf(pred);
        if (bs.w < 0.0) {
            pred -= bs.w * bs.xyz;
        }
    }
    let ncap = min(sim.ee_params.z, 32u);
    for (var ci: u32 = 0u; ci < ncap; ci++) {
        let cap = cap_set.caps[ci];
        if (cap.p0_r.w > 0.0) {
            let cs = eval_capsule_sdf(pred, cap.p0_r.xyz, cap.p1_pad.xyz, cap.p0_r.w);
            if (cs.w < 0.0) {
                pred -= cs.w * cs.xyz;
            }
        }
    }
    pred = project_scene_colliders(pred);
    candidate[i] = vec4<f32>(p.xyz, v.w);
    pred_disp[i] = vec4<f32>(pred - p.xyz, 0.0);
}

// Decode the angular axis stored in the spare two-half-float capsule ABI slot.
// p1_pad.w stores omega magnitude. Legacy capsules have both slots zero.
fn capsule_angular_velocity(cap:Capsule)->vec3<f32> {
    if cap.p1_pad.w<=0.0 {return vec3<f32>(0.0);}
    let uv=unpack2x16float(bitcast<u32>(cap.vel.w));
    let z=1.0-abs(uv.x)-abs(uv.y);
    let folded=(vec2<f32>(1.0)-abs(uv.yx))*sign(uv);
    let xy=select(uv,folded,z<0.0);
    let direction=vec3<f32>(xy,z);
    if dot(direction,direction)<1e-10 {return vec3<f32>(0.0);}
    return normalize(direction)*cap.p1_pad.w;
}

// ============================================================================
// 2. vertex_grad_sdf — Inertia + gravity + Floor/Sphere/Box/Capsules + Pinch
// ============================================================================
@compute @workgroup_size(64)
fn vertex_grad_sdf(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= sim.num_verts) { return; }

    let x = candidate[i].xyz;
    let x_prev = pos_curr[i].xyz;
    let mass = pos_curr[i].w;
    let y = inertial[i].xyz;
    let pinned_f = vel_curr[i].w;

    let inv_dt2 = 1.0 / (sim.dt * sim.dt);
    var g = (mass * inv_dt2) * (x - y);
    g.y += sim.gravity * mass;

    // The soft attachment is an actual quadratic spring in the solver,
    // not the unrelated render skin/cloth blend in (0, 1).
    if (sim.ee_params.w > 0u && pinned_f < 0.5) {
        let pin_target = pin_targets[i];
        if (pin_target.w > 1.0) {
            let stiffness = clamp(pin_target.w - 1.0, 0.0, 1.0);
            g += (mass * inv_dt2 * stiffness) * (x - pin_target.xyz);
        }
    }

    let eps = max(sim.friction_eps * sim.dt, 1.0e-6);

    // Floor SDF (y = floor_y)
    g += eval_contact_and_friction(
        x.y - sim.aniso_params.w, vec3<f32>(0.0, 1.0, 0.0), x - x_prev,
        sim.contact_r, sim.sphere_vel.w, sim.friction, eps
    );

    // Sphere SDF collider
    if (sim.sphere_pos.w > 0.0) {
        let rel = x - sim.sphere_pos.xyz;
        let dist = max(length(rel), 1.0e-6);
        let n = rel / dist;
        let surf_v = select(
            sim.sphere_vel.xyz,
            cross(vec3<f32>(0.0, sim.sphere_vel.y, 0.0), rel),
            sim.curv_thresh > 0.5
        );
        let rel_u = (x - x_prev) - sim.dt * surf_v;
        g += eval_contact_and_friction(
            dist - sim.sphere_pos.w, n, rel_u,
            sim.contact_r, sim.sphere_vel.w, sim.friction, eps
        );
    }

    // Oriented Rigid ABD Box SDF collider
    if (sim.box_pos.w > 0.5) {
        let bs = eval_box_sdf(x);
        let bvel = vec3<f32>(sim.box_rot0.w, sim.box_rot1.w, sim.box_rot2.w);
        let rel_u = (x - x_prev) - sim.dt * bvel;
        g += eval_contact_and_friction(
            bs.w, bs.xyz, rel_u,
            sim.contact_r, sim.sphere_vel.w, sim.friction, eps
        );
    }

    // Legacy CapsuleSet compatibility ABI (32 entries; scene colliders use the dynamic stream)
    let ncap = min(sim.ee_params.z, 32u);
    for (var ci: u32 = 0u; ci < ncap; ci++) {
        let cap = cap_set.caps[ci];
        if (cap.p0_r.w > 0.0) {
            let cs = eval_capsule_sdf(x, cap.p0_r.xyz, cap.p1_pad.xyz, cap.p0_r.w);
            if (cs.w < sim.contact_r) {
                let center = 0.5 * (cap.p0_r.xyz + cap.p1_pad.xyz);
                let surface_velocity = cap.vel.xyz + cross(cap.angular.xyz, x - center);
                let rel_u = (x - x_prev) - sim.dt * surface_velocity;
                g += eval_contact_and_friction(
                    cs.w, cs.xyz, rel_u,
                    sim.contact_r, sim.sphere_vel.w, sim.friction, eps
                );
            }
        }
    }

    // Stage 16 scene colliders. Surface velocity includes rigid angular motion.
    let scene_count = min(collision_params.count, arrayLength(&scene_colliders));
    for (var sci: u32 = 0u; sci < scene_count; sci++) {
        let collider = scene_colliders[sci];
        let scene_sdf = eval_scene_sdf(collider, x);
        let thickness = max(collider.material.x, 0.0);
        if (scene_sdf.w < thickness) {
            let surface_velocity = collider.linear_friction.xyz
                + cross(collider.angular_stiffness.xyz, x - collider.motion_origin.xyz);
            let rel_u = (x - x_prev) - sim.dt * surface_velocity;
            let stiffness = select(
                sim.contact_k,
                collider.angular_stiffness.w,
                collider.angular_stiffness.w > 0.0
            );
            let friction = 0.5 * (sim.friction + max(collider.linear_friction.w, 0.0));
            g += eval_contact_and_friction(
                scene_sdf.w,
                scene_sdf.xyz,
                rel_u,
                thickness,
                stiffness,
                friction,
                eps
            );
        }
    }

    // Soft Gaussian multi-vertex finger pinch
    if (sim.pull_target.w > 0.0 && sim.pull_vertex < sim.num_verts) {
        let rp = rest_pos[sim.pull_vertex];
        let rv = rest_pos[i];
        if (abs(rv.w - rp.w) < 0.5) {
            let pinch_r = max(sim.box_half.w, 0.06);
            let r_off = rv.xyz - rp.xyz;
            let d2 = dot(r_off, r_off);
            if (d2 < pinch_r * pinch_r) {
                let sigma = pinch_r * 0.48;
                let w = exp(-d2 / (2.0 * sigma * sigma));
                let target_i = sim.pull_target.xyz + r_off * 0.65;
                g += (sim.pull_target.w * w) * (x - target_i);
            }
        }
    }

    let base = i * 4u;
    atomicStore(&grad_u32[base + 0u], bitcast<u32>(g.x));
    atomicStore(&grad_u32[base + 1u], bitcast<u32>(g.y));
    atomicStore(&grad_u32[base + 2u], bitcast<u32>(g.z));
    atomicStore(&grad_u32[base + 3u], bitcast<u32>(pinned_f));
}

// ============================================================================
// 3. cloth_elastic_grad — Anisotropic Neo-Hookean + Wind/Aero + Hinge Bending
// ============================================================================
fn normal_deriv(n: vec3<f32>, len: f32, g: vec3<f32>) -> vec3<f32> {
    return (g - n * dot(n, g)) / len;
}

@compute @workgroup_size(64)
fn cloth_elastic_grad(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;

    if (idx < sim.num_faces) {
        let area = face_area[idx];
        if (area > 0.0) {
            let f = faces[idx];
            let x0 = candidate[f.x].xyz;
            let a = candidate[f.y].xyz - x0;
            let b = candidate[f.z].xyz - x0;
            let dm = face_dm_area[idx];

            let f0 = a * dm.x + b * dm.y;
            let f1 = a * dm.z + b * dm.w;
            let cr = cross(f0, f1);
            let det = dot(cr, cr);
            let ratio = sqrt(max(det, 1.0e-20));

            // Isotropic base + rest-zero anisotropic warp (u) / weft (v) fiber stiffness
            let warp_s = select(1.0, sim.aniso_params.x, sim.aniso_params.x > 0.0);
            let weft_s = select(1.0, sim.aniso_params.y, sim.aniso_params.y > 0.0);
            let base_s = min(warp_s, weft_s);
            let mu_eff = sim.mu * base_s;
            let bulk_eff = sim.bulk * base_s;
            let deriv = select(
                (bulk_eff * (ratio - 1.0) - mu_eff) / (2.0 * ratio),
                sim.stretch_slope * base_s,
                det < 1.0e-20
            );
            var p0 = area * (mu_eff * f0 + (2.0 * deriv) * cross(f1, cr));
            var p1 = area * (mu_eff * f1 + (2.0 * deriv) * cross(cr, f0));

            // Directional correction relative to the isotropic base.
            // Positive values stiffen a fiber family; negative values soften it.
            let ku = sim.mu * (warp_s - base_s);
            let kv = sim.mu * (weft_s - base_s);
            let fiber = face_fiber[idx];
            if (abs(ku) > 1.0e-8) {
                let direction = fiber.xy;
                let deformed = f0 * direction.x + f1 * direction.y;
                let length_fiber = max(length(deformed), 1.0e-6);
                let scale = area * ku * (1.0 - 1.0 / length_fiber);
                p0 += scale * deformed * direction.x;
                p1 += scale * deformed * direction.y;
            }
            if (abs(kv) > 1.0e-8) {
                let direction = fiber.zw;
                let deformed = f0 * direction.x + f1 * direction.y;
                let length_fiber = max(length(deformed), 1.0e-6);
                let scale = area * kv * (1.0 - 1.0 / length_fiber);
                p0 += scale * deformed * direction.x;
                p1 += scale * deformed * direction.y;
            }

            let g1 = p0 * dm.x + p1 * dm.z;
            let g2 = p0 * dm.y + p1 * dm.w;

            // Directional wind + aerodynamic drag & lift (gradient = -force)
            var g_aero = vec3<f32>(0.0);
            if (sim.wind_vec.w > 0.0) {
                let n_raw = cross(a, b);
                let n_len = length(n_raw);
                if (n_len > 1.0e-7) {
                    let n_hat = n_raw / n_len;
                    let cur_area = 0.5 * n_len;
                    let v_face = (vel_curr[f.x].xyz + vel_curr[f.y].xyz + vel_curr[f.z].xyz) * (1.0 / 3.0);
                    var v_rel = sim.wind_vec.xyz - v_face;
                    let v_mag = length(v_rel);
                    if (v_mag > 25.0) { v_rel *= (25.0 / v_mag); }
                    let vn = dot(v_rel, n_hat);
                    let v_tan = v_rel - vn * n_hat;
                    let f_drag = (sim.wind_vec.w * cur_area * abs(vn) * vn) * n_hat;
                    let f_lift = (sim.aniso_params.z * cur_area * min(v_mag, 25.0)) * v_tan;
                    g_aero = -(1.0 / 3.0) * (f_drag + f_lift);
                }
            }

            add_grad_vec3(f.x, -g1 - g2 + g_aero);
            add_grad_vec3(f.y, g1 + g_aero);
            add_grad_vec3(f.z, g2 + g_aero);
        }
    }

    if (idx < sim.num_hinges) {
        let hw = hinge_weight[idx];
        if (hw > 0.0) {
            let h = hinges[idx];
            let x0 = candidate[h.x].xyz;
            let x1 = candidate[h.y].xyz;
            let x2 = candidate[h.z].xyz;
            let x3 = candidate[h.w].xyz;
            let a = x2 - x0;
            let b = x3 - x0;
            let c = x3 - x1;
            let d = x2 - x1;
            let first = cross(a, b);
            let second = cross(c, d);
            let edge = x3 - x2;
            let al = length(first);
            let bl = length(second);
            let el = length(edge);
            if (al >= 1.0e-6 && bl >= 1.0e-6 && el >= 1.0e-6) {
                let n1 = first / al;
                let n2 = second / bl;
                let t = edge / el;
                let cr = cross(n1, n2);
                let ca = dot(n1, n2);
                let sa = dot(t, cr);
                let angle = atan2(sa, ca);
                let sc = hw * angle / max(ca * ca + sa * sa, 1.0e-12);
                let dc = -sa * sc;
                let ds = ca * sc;
                let g1 = normal_deriv(n1, al, dc * n2 + ds * cross(n2, t));
                let g2 = normal_deriv(n2, bl, dc * n1 + ds * cross(t, n1));
                let ge = normal_deriv(t, el, ds * cr);
                let ga = cross(b, g1);
                let gb = cross(g1, a);
                let gc = cross(d, g2);
                let gd = cross(g2, c);
                add_grad_vec3(h.x, -ga - gb);
                add_grad_vec3(h.y, -gc - gd);
                add_grad_vec3(h.z, ga + gd - ge);
                add_grad_vec3(h.w, gb + gc + ge);
            }
        }
    }
}

// ============================================================================
// 4. Zero-Readback Spatial Hash Broadphase (VT + EE, Reuses hash_head!)
// ============================================================================
// Reserve a contiguous bounded range in one CAS instead of one CAS per pair.
fn reserve_contact_range(kind: u32, capacity: u32, requested: u32) -> vec2<u32> {
    var count = atomicLoad(&pair_counts[kind]);
    loop {
        if (count >= capacity) {
            atomicOr(&pair_counts[2], 1u << kind);
            atomicOr(&pair_counts[3], 1u << kind);
            return vec2<u32>(0u);
        }
        let granted = min(requested, capacity - count);
        let result = atomicCompareExchangeWeak(&pair_counts[kind], count, count + granted);
        if (result.exchanged) {
            if (granted < requested) {
                atomicOr(&pair_counts[2], 1u << kind);
                atomicOr(&pair_counts[3], 1u << kind);
            }
            return vec2<u32>(count, granted);
        }
        count = result.old_value;
    }
    return vec2<u32>(0u);
}

struct ContactBatch {
    ids: array<u32, 8>,
    count: u32,
}

fn flush_vt_batch(owner: u32, capacity: u32, batch: ptr<function, ContactBatch>) {
    if ((*batch).count == 0u) { return; }
    let range = reserve_contact_range(0u, capacity, (*batch).count);
    for (var k = 0u; k < range.y; k++) {
        vt_pairs[range.x + k] = vec2<u32>(owner, (*batch).ids[k]);
    }
    (*batch).count = 0u;
}

fn append_vt(owner: u32, other: u32, capacity: u32, batch: ptr<function, ContactBatch>) {
    (*batch).ids[(*batch).count] = other;
    (*batch).count++;
    if ((*batch).count == 8u) { flush_vt_batch(owner, capacity, batch); }
}

fn flush_ee_batch(owner: u32, capacity: u32, batch: ptr<function, ContactBatch>) {
    if ((*batch).count == 0u) { return; }
    let range = reserve_contact_range(1u, capacity, (*batch).count);
    for (var k = 0u; k < range.y; k++) {
        ee_pairs[range.x + k] = vec2<u32>(owner, (*batch).ids[k]);
    }
    (*batch).count = 0u;
}

fn append_ee(owner: u32, other: u32, capacity: u32, batch: ptr<function, ContactBatch>) {
    (*batch).ids[(*batch).count] = other;
    (*batch).count++;
    if ((*batch).count == 8u) { flush_ee_batch(owner, capacity, batch); }
}
fn cell_hash(c: vec3<i32>, mask: u32) -> u32 {
    let h = (bitcast<u32>(c.x) * 73856093u) ^ (bitcast<u32>(c.y) * 19349663u) ^ (bitcast<u32>(c.z) * 83492791u);
    return h & mask;
}

@compute @workgroup_size(64)
fn hash_clear(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i == 0u) {
        atomicStore(&pair_counts[0], 0u);
        atomicStore(&pair_counts[1], 0u);
        atomicStore(&pair_counts[2], 0u);
        // Reserved slot is outside the hash mask and never a bucket.
        atomicStore(&hash_head[sim.hash_table_mask + 1u], 0u);
    }
    if (i <= sim.hash_table_mask) {
        atomicStore(&hash_head[i], 0xffffffffu);
    }
}

@compute @workgroup_size(64)
fn hash_clear_ee(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i == 0u) {
        atomicStore(&pair_counts[1], 0u);
        atomicStore(&hash_head[sim.hash_table_mask + 1u], 0u);
    }
    if (i <= sim.hash_table_mask) {
        atomicStore(&hash_head[i], 0xffffffffu);
    }
}

fn face_extent(f: vec4<u32>, center: vec3<f32>) -> f32 {
    let v = max(abs(candidate[f.x].xyz-center), max(abs(candidate[f.y].xyz-center), abs(candidate[f.z].xyz-center)));
    return max(v.x,max(v.y,v.z));
}
fn edge_extent(e: vec2<u32>) -> f32 {
    let v = 0.5 * abs(candidate[e.x].xyz-candidate[e.y].xyz);
    return max(v.x,max(v.y,v.z));
}
@compute @workgroup_size(64)
fn hash_insert_faces(@builtin(global_invocation_id) gid: vec3<u32>) {
    let f_id = gid.x;
    if (f_id >= sim.num_faces) { return; }
    let f = faces[f_id];
    if (f.w != 0u) { return; }
    let center = (candidate[f.x].xyz + candidate[f.y].xyz + candidate[f.z].xyz) * (1.0 / 3.0);
    let cell_size = max(sim.query_radius * 2.5, 0.06);
    let c = vec3<i32>(floor(center / cell_size));
    let bucket = cell_hash(c, sim.hash_table_mask);
    let prev = atomicExchange(&hash_head[bucket], f_id);
    prim_next[f_id] = prev;
    // Positive f32 bit patterns preserve ordering under atomicMax.
    atomicMax(&hash_head[sim.hash_table_mask + 1u], bitcast<u32>(face_extent(f, center)));
}

fn test_vt_geometry(v_id: u32, f_id: u32, f: vec4<u32>, p: vec3<f32>, rv: vec4<f32>, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, r2: f32, capacity: u32, batch: ptr<function, ContactBatch>) {
    // Reject distant AABBs before reading any rest-space attributes.
    let lo = min(a, min(b, c));
    let hi = max(a, max(b, c));
    let gap = max(max(lo - p, p - hi), vec3<f32>(0.0));
    if (!(dot(gap, gap) <= r2)) { return; }
    let ra = rest_pos[f.x];
    if (abs(rv.w - ra.w) < 0.5) {
        let rc = (ra.xyz + rest_pos[f.y].xyz + rest_pos[f.z].xyz) * (1.0 / 3.0);
        let rd = rv.xyz - rc;
        if (dot(rd, rd) < sim.rest_excl_r2) { return; }
    }
    append_vt(v_id, f_id, capacity, batch);

}

fn vt_eligible(v_id: u32, f: vec4<u32>) -> bool {
    return f.w == 0u && v_id != f.x && v_id != f.y && v_id != f.z;
}

fn test_vt_pair(v_id: u32, f_id: u32, p: vec3<f32>, rv: vec4<f32>, r2: f32, capacity: u32, batch: ptr<function, ContactBatch>) {
    let f = faces[f_id];
    if (!vt_eligible(v_id, f)) { return; }
    test_vt_geometry(v_id, f_id, f, p, rv, candidate[f.x].xyz, candidate[f.y].xyz, candidate[f.z].xyz, r2, capacity, batch);
}

// Tight conservative per-axis cell range. Padding covers rounding of the
// scaled centroid and reach; large coordinates fall back to the exact scan.
fn query_cell_padding(center: vec3<f32>, reach: f32, cell_size: f32) -> vec3<f32> {
    return max(vec3<f32>(1.0), abs(center / cell_size) + vec3<f32>(reach / cell_size)) * 0.000002;
}
@compute @workgroup_size(64)
fn hash_query_vt(@builtin(global_invocation_id) gid: vec3<u32>) {
    let v_id = gid.x;
    if (v_id >= sim.num_verts) { return; }
    let p = candidate[v_id].xyz;
    let rv = rest_pos[v_id];
    let cell_size = max(sim.query_radius * 2.5, 0.06);
    let r2 = sim.query_radius * sim.query_radius;
    let capacity = min(sim.max_vt_pairs, arrayLength(&vt_pairs));
    var batch: ContactBatch;
    let reach = bitcast<f32>(atomicLoad(&hash_head[sim.hash_table_mask + 1u])) + sim.query_radius;
    let padding = query_cell_padding(p, reach, cell_size);
    let scaled = p / cell_size;
    // Limit integer conversions and cell-volume arithmetic before traversal.
    if (reach > 3.0 * cell_size || any(abs(scaled) > vec3<f32>(1000000.0))) {
        for (var f_id = 0u; f_id < sim.num_faces; f_id++) {
            test_vt_pair(v_id, f_id, p, rv, r2, capacity, &batch);
        }
        flush_vt_batch(v_id, capacity, &batch);
        return;
    }
    let cell_lo = vec3<i32>(floor(scaled - vec3<f32>(reach / cell_size) - padding));
    let cell_hi = vec3<i32>(floor(scaled + vec3<f32>(reach / cell_size) + padding));
    let width = vec3<u32>(cell_hi - cell_lo + vec3<i32>(1));
    if (width.x * width.y * width.z >= sim.num_faces) {
        for (var f_id = 0u; f_id < sim.num_faces; f_id++) {
            test_vt_pair(v_id, f_id, p, rv, r2, capacity, &batch);
        }
        flush_vt_batch(v_id, capacity, &batch);
        return;
    }
    for (var z = cell_lo.z; z <= cell_hi.z; z++) {
        for (var y = cell_lo.y; y <= cell_hi.y; y++) {
            for (var x = cell_lo.x; x <= cell_hi.x; x++) {
                let query_cell = vec3<i32>(x, y, z);
                let bucket = cell_hash(query_cell, sim.hash_table_mask);
                var f_id = atomicLoad(&hash_head[bucket]);
                var hops = 0u;
                while (f_id != 0xffffffffu && hops < sim.num_faces) {
                    hops++;
                    let f = faces[f_id];
                    if (vt_eligible(v_id, f)) {
                        let a = candidate[f.x].xyz;
                        let b = candidate[f.y].xyz;
                        let c = candidate[f.z].xyz;
                        let center = (a + b + c) * (1.0 / 3.0);
                        if (all(vec3<i32>(floor(center / cell_size)) == query_cell)) {
                            test_vt_geometry(v_id, f_id, f, p, rv, a, b, c, r2, capacity, &batch);
                        }
                    }
                    f_id = prim_next[f_id];
                }
            }
        }
    }
    flush_vt_batch(v_id, capacity, &batch);
}
@compute @workgroup_size(64)
fn hash_insert_edges(@builtin(global_invocation_id) gid: vec3<u32>) {
    let e_id = gid.x;
    if (sim.ee_params.y == 0u || e_id >= sim.num_edges) { return; }
    let e = edges[e_id];
    if (e.x == 0xffffffffu || e.y == 0xffffffffu) { return; }
    let mid = 0.5 * (candidate[e.x].xyz + candidate[e.y].xyz);
    let cell_size = max(sim.query_radius * 2.5, 0.06);
    let c = vec3<i32>(floor(mid / cell_size));
    let bucket = cell_hash(c, sim.hash_table_mask);
    let prev = atomicExchange(&hash_head[bucket], e_id);
    prim_next[e_id] = prev;
    atomicMax(&hash_head[sim.hash_table_mask + 1u], bitcast<u32>(edge_extent(e)));
}

fn ee_eligible(ea: vec2<u32>, eb: vec2<u32>) -> bool {
    return eb.x != 0xffffffffu && eb.y != 0xffffffffu &&
           ea.x != eb.x && ea.x != eb.y && ea.y != eb.x && ea.y != eb.y;
}

fn test_ee_geometry(e0: u32, e1: u32, eb: vec2<u32>, lo0: vec3<f32>, hi0: vec3<f32>, ra0: vec4<f32>, rmid0: vec3<f32>, p1: vec3<f32>, q1: vec3<f32>, r2: f32, capacity: u32, batch: ptr<function, ContactBatch>) {
    let lo1 = min(p1, q1);
    let hi1 = max(p1, q1);
    let gap = max(max(lo0 - hi1, lo1 - hi0), vec3<f32>(0.0));
    if (!(dot(gap, gap) <= r2)) { return; }
    let rb0 = rest_pos[eb.x];
    if (abs(ra0.w - rb0.w) < 0.5) {
        let rmid1 = 0.5 * (rb0.xyz + rest_pos[eb.y].xyz);
        let rd = rmid0 - rmid1;
        if (dot(rd, rd) < sim.rest_excl_r2) { return; }
    }
    append_ee(e0, e1, capacity, batch);

}

fn test_ee_pair(e0: u32, e1: u32, ea: vec2<u32>, lo0: vec3<f32>, hi0: vec3<f32>, ra0: vec4<f32>, rmid0: vec3<f32>, r2: f32, capacity: u32, batch: ptr<function, ContactBatch>) {
    let eb = edges[e1];
    if (!ee_eligible(ea, eb)) { return; }
    test_ee_geometry(e0, e1, eb, lo0, hi0, ra0, rmid0, candidate[eb.x].xyz, candidate[eb.y].xyz, r2, capacity, batch);
}

@compute @workgroup_size(64)
fn hash_query_ee(@builtin(global_invocation_id) gid: vec3<u32>) {
    let e0 = gid.x;
    if (sim.ee_params.y == 0u || e0 >= sim.num_edges) { return; }
    let ea = edges[e0];
    if (ea.x == 0xffffffffu || ea.y == 0xffffffffu) { return; }
    let p0 = candidate[ea.x].xyz;
    let q0 = candidate[ea.y].xyz;
    let lo0 = min(p0, q0);
    let hi0 = max(p0, q0);
    let mid0 = 0.5 * (p0 + q0);
    let ra0 = rest_pos[ea.x];
    let rmid0 = 0.5 * (ra0.xyz + rest_pos[ea.y].xyz);
    let cell_size = max(sim.query_radius * 2.5, 0.06);
    let r2 = sim.query_radius * sim.query_radius;
    let capacity = min(sim.ee_params.x, arrayLength(&ee_pairs));
    var batch: ContactBatch;

    // Per-axis half-extents instead of a cube around the longest edge axis.
    let half_extent = 0.5 * abs(p0 - q0);
    let reach = half_extent + vec3<f32>(bitcast<f32>(atomicLoad(&hash_head[sim.hash_table_mask + 1u])) + sim.query_radius);
    let max_reach = max(reach.x, max(reach.y, reach.z));
    let scaled = mid0 / cell_size;
    let padding = query_cell_padding(mid0, max_reach, cell_size);
    if (max_reach > 3.0 * cell_size || any(abs(scaled) > vec3<f32>(1000000.0))) {
        for (var e1 = e0 + 1u; e1 < sim.num_edges; e1++) {
            test_ee_pair(e0, e1, ea, lo0, hi0, ra0, rmid0, r2, capacity, &batch);
        }
        flush_ee_batch(e0, capacity, &batch);
        return;
    }
    let cell_lo = vec3<i32>(floor(scaled - reach / cell_size - padding));
    let cell_hi = vec3<i32>(floor(scaled + reach / cell_size + padding));
    let width = vec3<u32>(cell_hi - cell_lo + vec3<i32>(1));
    if (width.x * width.y * width.z >= sim.num_edges - e0) {
        for (var e1 = e0 + 1u; e1 < sim.num_edges; e1++) {
            test_ee_pair(e0, e1, ea, lo0, hi0, ra0, rmid0, r2, capacity, &batch);
        }
        flush_ee_batch(e0, capacity, &batch);
        return;
    }
    for (var z = cell_lo.z; z <= cell_hi.z; z++) {
        for (var y = cell_lo.y; y <= cell_hi.y; y++) {
            for (var x = cell_lo.x; x <= cell_hi.x; x++) {
                let query_cell = vec3<i32>(x, y, z);
                let bucket = cell_hash(query_cell, sim.hash_table_mask);
                var e1 = atomicLoad(&hash_head[bucket]);
                var hops = 0u;
                while (e1 != 0xffffffffu && hops < sim.num_edges) {
                    hops++;
                    if (e0 < e1) {
                        let eb = edges[e1];
                        if (ee_eligible(ea, eb)) {
                            let p1 = candidate[eb.x].xyz;
                            let q1 = candidate[eb.y].xyz;
                            let center = 0.5 * (p1 + q1);
                            if (all(vec3<i32>(floor(center / cell_size)) == query_cell)) {
                                test_ee_geometry(e0, e1, eb, lo0, hi0, ra0, rmid0, p1, q1, r2, capacity, &batch);
                            }
                        }
                    }
                    e1 = prim_next[e1];
                }
            }
        }
    }
    flush_ee_batch(e0, capacity, &batch);
}
 // Overflow fallback predicates mirror the bounded spatial-hash query.
 // They deliberately enumerate the whole mesh only when the GPU pair stream
 // overflows, avoiding any lost pair in the current physics step.
fn overflow_vt_candidate(v_id: u32, f_id: u32) -> bool {
    let f = faces[f_id];
    if (f.w != 0u || v_id == f.x || v_id == f.y || v_id == f.z) { return false; }
    let rv = rest_pos[v_id];
    let ra = rest_pos[f.x];
    if (abs(rv.w - ra.w) < 0.5) {
        let center = (ra.xyz + rest_pos[f.y].xyz + rest_pos[f.z].xyz) * (1.0 / 3.0);
        let diff = rv.xyz - center;
        if (dot(diff, diff) < sim.rest_excl_r2) { return false; }
    }
    let p = candidate[v_id].xyz;
    let a = candidate[f.x].xyz;
    let b = candidate[f.y].xyz;
    let c = candidate[f.z].xyz;
    let lo = min(a, min(b, c));
    let hi = max(a, max(b, c));
    let gap = max(max(lo - p, p - hi), vec3<f32>(0.0));
    return dot(gap, gap) <= sim.query_radius * sim.query_radius;
}

fn overflow_ee_candidate(e0: u32, e1: u32) -> bool {
    let ea = edges[e0];
    let eb = edges[e1];
    if (ea.x == 0xffffffffu || ea.y == 0xffffffffu ||
        eb.x == 0xffffffffu || eb.y == 0xffffffffu) { return false; }
    if (ea.x == eb.x || ea.x == eb.y || ea.y == eb.x || ea.y == eb.y) { return false; }
    let ra = rest_pos[ea.x];
    let rb = rest_pos[eb.x];
    if (abs(ra.w - rb.w) < 0.5) {
        let m0 = 0.5 * (ra.xyz + rest_pos[ea.y].xyz);
        let m1 = 0.5 * (rb.xyz + rest_pos[eb.y].xyz);
        let diff = m0 - m1;
        if (dot(diff, diff) < sim.rest_excl_r2) { return false; }
    }
    let p0 = candidate[ea.x].xyz;
    let q0 = candidate[ea.y].xyz;
    let p1 = candidate[eb.x].xyz;
    let q1 = candidate[eb.y].xyz;
    let lo0 = min(p0, q0);
    let hi0 = max(p0, q0);
    let lo1 = min(p1, q1);
    let hi1 = max(p1, q1);
    let gap = max(max(lo0 - hi1, lo1 - hi0), vec3<f32>(0.0));
    return dot(gap, gap) <= sim.query_radius * sim.query_radius;
}

// Closest point on triangle (Ericson)
fn tri_closest_bary(a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, p: vec3<f32>) -> vec3<f32> {
    let ab = b - a; let ac = c - a; let ap = p - a;
    let d1 = dot(ab, ap); let d2 = dot(ac, ap);
    if (d1 <= 0.0 && d2 <= 0.0) { return vec3<f32>(1.0, 0.0, 0.0); }
    let bp = p - b;
    let d3 = dot(ab, bp); let d4 = dot(ac, bp);
    if (d3 >= 0.0 && d4 <= d3) { return vec3<f32>(0.0, 1.0, 0.0); }
    let vc = d1 * d4 - d3 * d2;
    if (vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0) {
        let v = d1 / (d1 - d3);
        return vec3<f32>(1.0 - v, v, 0.0);
    }
    let cp = p - c;
    let d5 = dot(ab, cp); let d6 = dot(ac, cp);
    if (d6 >= 0.0 && d5 <= d6) { return vec3<f32>(0.0, 0.0, 1.0); }
    let vb = d5 * d2 - d1 * d6;
    if (vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0) {
        let w = d2 / (d2 - d6);
        return vec3<f32>(1.0 - w, 0.0, w);
    }
    let va = d3 * d6 - d5 * d4;
    if (va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0) {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return vec3<f32>(0.0, 1.0 - w, w);
    }
    let denom = 1.0 / max(va + vb + vc, 1.0e-12);
    let v = vb * denom;
    let w = vc * denom;
    return vec3<f32>(1.0 - v - w, v, w);
}

// Closest parameters (s, t) in [0,1]^2 between segments (p1,q1) and (p2,q2) (Ericson 5.1.9)
fn seg_seg_closest(p1: vec3<f32>, q1: vec3<f32>, p2: vec3<f32>, q2: vec3<f32>) -> vec2<f32> {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let a = dot(d1, d1);
    let e = dot(d2, d2);
    let f = dot(d2, r);
    var s = 0.0;
    var t = 0.0;
    if (a <= 1.0e-12 && e <= 1.0e-12) {
        return vec2<f32>(0.0, 0.0);
    }
    if (a <= 1.0e-12) {
        t = clamp(f / e, 0.0, 1.0);
    } else {
        let c = dot(d1, r);
        if (e <= 1.0e-12) {
            s = clamp(-c / a, 0.0, 1.0);
        } else {
            let b = dot(d1, d2);
            let denom = a * e - b * b;
            if (denom > 1.0e-12) {
                s = clamp((b * f - c * e) / denom, 0.0, 1.0);
            }
            t = (b * s + f) / e;
            if (t < 0.0) {
                t = 0.0;
                s = clamp(-c / a, 0.0, 1.0);
            } else if (t > 1.0) {
                t = 1.0;
                s = clamp((b - c) / a, 0.0, 1.0);
            }
        }
    }
    return vec2<f32>(s, t);
}

// ============================================================================
// 5. cloth_vt_contact_grad & cloth_ee_contact_grad (Indirect Dispatches!)
// ============================================================================
// Process bounded candidates normally. When that stream overflows, each
// available invocation owns a strided range of vertices/edges and enumerates
// every eligible pair, so the current substep never discards contacts.
fn apply_vt_contact(pair: vec2<u32>) {
    let v_id = pair.x;
    let f = faces[pair.y];
    let p = candidate[v_id].xyz;
    let a = candidate[f.x].xyz;
    let b = candidate[f.y].xyz;
    let c = candidate[f.z].xyz;

    let bary = tri_closest_bary(a, b, c, p);
    let closest = bary.x * a + bary.y * b + bary.z * c;
    let sep = p - closest;
    let dist = length(sep);
    if (dist >= sim.contact_r || dist <= 1.0e-8) { return; }

    let normal = sep / dist;
    let rel_u = (p - pos_curr[v_id].xyz)
              - bary.x * (a - pos_curr[f.x].xyz)
              - bary.y * (b - pos_curr[f.y].xyz)
              - bary.z * (c - pos_curr[f.z].xyz);
    let eps = max(sim.friction_eps * sim.dt, 1.0e-6);
    let force = eval_contact_and_friction(
        dist, normal, rel_u, sim.contact_r, sim.contact_k, sim.friction, eps
    );

    add_grad_vec3(v_id, force);
    add_grad_vec3(f.x, -bary.x * force);
    add_grad_vec3(f.y, -bary.y * force);
    add_grad_vec3(f.z, -bary.z * force);
}

@compute @workgroup_size(64)
fn cloth_vt_contact_grad(@builtin(global_invocation_id) gid: vec3<u32>) {
    let pair_idx = gid.x;
    let vt_n = atomicLoad(&pair_counts[0]);
    if (pair_idx >= vt_n) { return; }
    if ((atomicLoad(&pair_counts[2]) & 1u) != 0u) {
        for (var v = pair_idx; v < sim.num_verts; v += vt_n) {
            for (var f = 0u; f < sim.num_faces; f++) {
                if (overflow_vt_candidate(v, f)) {
                    apply_vt_contact(vec2<u32>(v, f));
                }
            }
        }
        return;
    }
    apply_vt_contact(vt_pairs[pair_idx]);
}

fn apply_ee_contact(pair: vec2<u32>) {
    let ea = edges[pair.x];
    let eb = edges[pair.y];
    let p1 = candidate[ea.x].xyz; let q1 = candidate[ea.y].xyz;
    let p2 = candidate[eb.x].xyz; let q2 = candidate[eb.y].xyz;

    let st = seg_seg_closest(p1, q1, p2, q2);
    let s = st.x; let t = st.y;
    let c1 = mix(p1, q1, s);
    let c2 = mix(p2, q2, t);
    let sep = c1 - c2;
    let dist = length(sep);
    if (dist >= sim.contact_r || dist <= 1.0e-8) { return; }

    let normal = sep / dist;
    let rel_u = (1.0 - s) * (p1 - pos_curr[ea.x].xyz) + s * (q1 - pos_curr[ea.y].xyz)
              - (1.0 - t) * (p2 - pos_curr[eb.x].xyz) - t * (q2 - pos_curr[eb.y].xyz);
    let eps = max(sim.friction_eps * sim.dt, 1.0e-6);
    let force = eval_contact_and_friction(
        dist, normal, rel_u, sim.contact_r, sim.contact_k * 0.5, sim.friction, eps
    );

    add_grad_vec3(ea.x, (1.0 - s) * force);
    add_grad_vec3(ea.y, s * force);
    add_grad_vec3(eb.x, -(1.0 - t) * force);
    add_grad_vec3(eb.y, -t * force);
}

@compute @workgroup_size(64)
fn cloth_ee_contact_grad(@builtin(global_invocation_id) gid: vec3<u32>) {
    let pair_idx = gid.x;
    let ee_n = atomicLoad(&pair_counts[1]);
    if (pair_idx >= ee_n) { return; }
    if ((atomicLoad(&pair_counts[2]) & 2u) != 0u) {
        for (var e0 = pair_idx; e0 < sim.num_edges; e0 += ee_n) {
            for (var e1 = e0 + 1u; e1 < sim.num_edges; e1++) {
                if (overflow_ee_candidate(e0, e1)) {
                    apply_ee_contact(vec2<u32>(e0, e1));
                }
            }
        }
        return;
    }
    apply_ee_contact(ee_pairs[pair_idx]);
}

