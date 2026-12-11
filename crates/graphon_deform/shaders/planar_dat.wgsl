// ============================================================================
// Zero-Readback Planar-DAT (VT + EE) + Sphere/Box/Capsule SDF + Kinematic Pins
//
// Lock-free IEEE-754 atomicMin on non-negative t in [0, 1] truncates every
// candidate displacement against BOTH Vertex-Triangle (VT) and Edge-Edge (EE)
// separating planes before applying and feeding ACTUAL displacement into NeDO.
// Every entry point strictly uses <= 8 storage buffers/stage.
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

struct DatParams {
    num_verts: u32,
    num_faces: u32,
    dt: f32,
    gamma: f32,
    safe_radius: f32,
    sphere_r: f32,
    floor_y: f32,
    num_capsules: u32,
    sphere_pos: vec4<f32>,
    box_pos: vec4<f32>,    // xyz = center, w = active (>0.5)
    box_half: vec4<f32>,   // xyz = half extents, w = 0
    box_rot0: vec4<f32>,   // xyz = local X axis
    box_rot1: vec4<f32>,   // xyz = local Y axis
    box_rot2: vec4<f32>,   // xyz = local Z axis
};

struct Capsule {
    p0_r: vec4<f32>,
    p1_pad: vec4<f32>,
    vel: vec4<f32>,
    angular: vec4<f32>,
};

struct CapsuleSet {
    count: u32,
    _p0: u32,
    _p1: u32,
    _p2: u32,
    caps: array<Capsule, 32>,
};

@group(0) @binding(0) var<uniform> dat: DatParams;
@group(0) @binding(1) var<storage, read> faces: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read> vt_pairs: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> pair_counts: array<u32>; // [0]=vt, [1]=ee
@group(0) @binding(4) var<storage, read> edges: array<vec2<u32>>;
@group(0) @binding(5) var<storage, read> ee_pairs: array<vec2<u32>>;
@group(0) @binding(6) var<uniform> cap_set: CapsuleSet;
@group(0) @binding(7) var<storage, read> rest_pos: array<vec4<f32>>;
@group(0) @binding(8) var<uniform> sim: SimParams;
// Only FinishStep binds this atomic view of the contact telemetry buffer.
@group(0) @binding(9) var<storage, read_write> contact_telemetry: array<atomic<u32>>;

@group(1) @binding(0) var<storage, read_write> pos_curr: array<vec4<f32>>;
@group(1) @binding(1) var<storage, read_write> vel_curr: array<vec4<f32>>;
@group(1) @binding(2) var<storage, read_write> candidate: array<vec4<f32>>;
@group(1) @binding(3) var<storage, read> update_in: array<vec4<f32>>;
@group(1) @binding(4) var<storage, read> raw_grad: array<vec4<f32>>;
@group(1) @binding(5) var<storage, read_write> last_grad: array<vec4<f32>>;
@group(1) @binding(6) var<storage, read_write> last_update: array<vec4<f32>>;
@group(1) @binding(7) var<storage, read_write> log_scale: array<vec4<f32>>;
@group(1) @binding(8) var<storage, read_write> frac_u32: array<atomic<u32>>;

const SEP_EPS: f32 = 1.0e-6;

fn plane_truncation_t(v: vec3<f32>, dv: vec3<f32>, n: vec3<f32>, d: vec3<f32>, gamma: f32, eps: f32) -> f32 {
    let s0 = dot(n, v - d) - eps;
    let s1 = s0 + dot(n, dv);
    if (s0 < 0.0) {
        return select(0.0, 1.0, s1 >= s0);
    }
    if (s1 >= 0.0) { return 1.0; }
    return clamp((s0 / max(s0 - s1, 1.0e-20)) * gamma, 0.0, 1.0);
}

fn clip_vertex(v_idx: u32, p: vec3<f32>, dp: vec3<f32>, n: vec3<f32>, plane: vec3<f32>) {
    let t = plane_truncation_t(p, dp, n, plane, dat.gamma, SEP_EPS);
    if (t < 1.0) {
        atomicMin(&frac_u32[v_idx], bitcast<u32>(t));
    }
}

fn tri_closest_pt(a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, p: vec3<f32>) -> vec3<f32> {
    let ab = b - a; let ac = c - a; let ap = p - a;
    let d1 = dot(ab, ap); let d2 = dot(ac, ap);
    if (d1 <= 0.0 && d2 <= 0.0) { return a; }
    let bp = p - b;
    let d3 = dot(ab, bp); let d4 = dot(ac, bp);
    if (d3 >= 0.0 && d4 <= d3) { return b; }
    let vc = d1 * d4 - d3 * d2;
    if (vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0) { return a + (d1 / (d1 - d3)) * ab; }
    let cp = p - c;
    let d5 = dot(ab, cp); let d6 = dot(ac, cp);
    if (d6 >= 0.0 && d5 <= d6) { return c; }
    let vb = d5 * d2 - d1 * d6;
    if (vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0) { return a + (d2 / (d2 - d6)) * ac; }
    let va = d3 * d6 - d5 * d4;
    if (va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0) {
        return b + ((d4 - d3) / ((d4 - d3) + (d5 - d6))) * (c - b);
    }
    let denom = 1.0 / max(va + vb + vc, 1.0e-12);
    return a + (vb * denom) * ab + (vc * denom) * ac;
}

fn seg_seg_st(p1: vec3<f32>, q1: vec3<f32>, p2: vec3<f32>, q2: vec3<f32>) -> vec2<f32> {
    let d1 = q1 - p1; let d2 = q2 - p2; let r = p1 - p2;
    let a = dot(d1, d1); let e = dot(d2, d2); let f = dot(d2, r);
    var s = 0.0; var t = 0.0;
    if (a <= 1.0e-12 && e <= 1.0e-12) { return vec2<f32>(0.0, 0.0); }
    if (a <= 1.0e-12) { t = clamp(f / e, 0.0, 1.0); }
    else {
        let c = dot(d1, r);
        if (e <= 1.0e-12) { s = clamp(-c / a, 0.0, 1.0); }
        else {
            let b = dot(d1, d2);
            let denom = a * e - b * b;
            if (denom > 1.0e-12) { s = clamp((b * f - c * e) / denom, 0.0, 1.0); }
            t = (b * s + f) / e;
            if (t < 0.0) { t = 0.0; s = clamp(-c / a, 0.0, 1.0); }
            else if (t > 1.0) { t = 1.0; s = clamp((b - c) / a, 0.0, 1.0); }
        }
    }
    return vec2<f32>(s, t);
}

fn project_sdf(p_in: vec3<f32>) -> vec3<f32> {
    var prop = p_in;
    prop.y = max(prop.y, dat.floor_y);
    if (dat.sphere_r > 0.0) {
        let rel = prop - dat.sphere_pos.xyz;
        let d = max(length(rel), 1.0e-6);
        if (d < dat.sphere_r) {
            prop = dat.sphere_pos.xyz + rel * (dat.sphere_r / d);
        }
    }
    if (dat.box_pos.w > 0.5) {
        let rel = prop - dat.box_pos.xyz;
        let lp = vec3<f32>(dot(rel, dat.box_rot0.xyz), dot(rel, dat.box_rot1.xyz), dot(rel, dat.box_rot2.xyz));
        let q = abs(lp) - dat.box_half.xyz;
        if (q.x < 0.0 && q.y < 0.0 && q.z < 0.0) {
            let sgn = vec3<f32>(
                select(-1.0, 1.0, lp.x >= 0.0),
                select(-1.0, 1.0, lp.y >= 0.0),
                select(-1.0, 1.0, lp.z >= 0.0)
            );
            var push_l = vec3<f32>(0.0);
            if (q.x >= q.y && q.x >= q.z) { push_l.x = -q.x * sgn.x; }
            else if (q.y >= q.z) { push_l.y = -q.y * sgn.y; }
            else { push_l.z = -q.z * sgn.z; }
            prop += push_l.x * dat.box_rot0.xyz + push_l.y * dat.box_rot1.xyz + push_l.z * dat.box_rot2.xyz;
        }
    }
    let ncap = min(dat.num_capsules, 32u);
    for (var ci: u32 = 0u; ci < ncap; ci++) {
        let cap = cap_set.caps[ci];
        let r = cap.p0_r.w;
        if (r > 0.0) {
            let ab = cap.p1_pad.xyz - cap.p0_r.xyz;
            let ab2 = dot(ab, ab);
            let t = select(0.0, clamp(dot(prop - cap.p0_r.xyz, ab) / ab2, 0.0, 1.0), ab2 > 1.0e-10);
            let q = cap.p0_r.xyz + t * ab;
            let rel = prop - q;
            let d = max(length(rel), 1.0e-6);
            if (d < r) {
                prop = q + rel * (r / d);
            }
        }
    }
    return prop;
}

// 1. Initialize per-vertex DAT fraction = 1.0
@compute @workgroup_size(64)
fn dat_init(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < dat.num_verts) {
        atomicStore(&frac_u32[i], bitcast<u32>(f32(1.0)));
    }
}


// On a bounded contact-stream overflow, enumerate all eligible pairs directly
// inside the existing indirect dispatch (stride = allocated pair capacity).
// The same rest-neighbor and AABB filters are used by physics_grad.wgsl.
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

// 2a. Planar-DAT VT separator truncation (Indirect dispatch offset 0)
fn apply_vt_truncation(pair: vec2<u32>) {
    let v = pair.x;
    let f = faces[pair.y];
    let pv = candidate[v].xyz;
    let p0 = candidate[f.x].xyz;
    let p1 = candidate[f.y].xyz;
    let p2 = candidate[f.z].xyz;
    let dv = update_in[v].xyz;
    let d0 = update_in[f.x].xyz;
    let d1 = update_in[f.y].xyz;
    let d2 = update_in[f.z].xyz;

    let closest = tri_closest_pt(p0, p1, p2, pv);
    let axis = pv - closest;
    let len = length(axis);
    if (len <= 1.0e-8) { return; }
    let n = axis / len;

    let neg_max = max(0.0, max(dot(n, p1 - p0), dot(n, p2 - p0)));
    let pos_min = dot(n, pv - p0);
    let gap = pos_min - neg_max;
    if (gap <= 0.0) { return; }

    var neg_support = p0;
    if (dot(n, p1 - p0) >= neg_max - 1.0e-7) { neg_support = p1; }
    if (dot(n, p2 - p0) >= neg_max - 1.0e-7) { neg_support = p2; }

    let v_app = max(-dot(n, dv), 0.0);
    let t_app = max(0.0, max(dot(n, d0), max(dot(n, d1), dot(n, d2))));
    let total = v_app + t_app;
    var ratio = 0.5;
    if (gap >= 2.0 * SEP_EPS && total > 0.0) {
        ratio = t_app / total;
        let lo = max(0.05, SEP_EPS / gap);
        ratio = clamp(ratio, lo, 1.0 - lo);
    }
    let plane = neg_support + (ratio * gap) * n;

    clip_vertex(v,   pv, dv,  n, plane);
    clip_vertex(f.x, p0, d0, -n, plane);
    clip_vertex(f.y, p1, d1, -n, plane);
    clip_vertex(f.z, p2, d2, -n, plane);
}

@compute @workgroup_size(64)
fn dat_vt_truncate(@builtin(global_invocation_id) gid: vec3<u32>) {
    let pair_idx = gid.x;
    let pair_count = pair_counts[0];
    if (pair_idx >= pair_count) { return; }
    if ((pair_counts[2] & 1u) != 0u) {
        for (var v = pair_idx; v < sim.num_verts; v += pair_count) {
            for (var f = 0u; f < sim.num_faces; f++) {
                if (overflow_vt_candidate(v, f)) {
                    apply_vt_truncation(vec2<u32>(v, f));
                }
            }
        }
        return;
    }
    apply_vt_truncation(vt_pairs[pair_idx]);
}

// 2b. Planar-DAT EE separator truncation (Indirect dispatch offset 16)
fn apply_ee_truncation(pair: vec2<u32>) {
    let ea = edges[pair.x];
    let eb = edges[pair.y];
    let p1 = candidate[ea.x].xyz; let q1 = candidate[ea.y].xyz;
    let p2 = candidate[eb.x].xyz; let q2 = candidate[eb.y].xyz;
    let dp1 = update_in[ea.x].xyz; let dq1 = update_in[ea.y].xyz;
    let dp2 = update_in[eb.x].xyz; let dq2 = update_in[eb.y].xyz;

    let st = seg_seg_st(p1, q1, p2, q2);
    let c1 = mix(p1, q1, st.x);
    let c2 = mix(p2, q2, st.y);
    let axis = c1 - c2;
    let len = length(axis);
    if (len <= 1.0e-8) { return; }
    let n = axis / len;

    let pos_min = min(dot(n, p1 - p2), dot(n, q1 - p2));
    let neg_max = max(0.0, dot(n, q2 - p2));
    let gap = pos_min - neg_max;
    if (gap <= 0.0) { return; }

    let neg_support = select(p2, q2, dot(n, q2 - p2) >= neg_max - 1.0e-7);
    let a_app = max(0.0, max(-dot(n, dp1), -dot(n, dq1)));
    let b_app = max(0.0, max(dot(n, dp2), dot(n, dq2)));
    let total = a_app + b_app;
    var ratio = 0.5;
    if (gap >= 2.0 * SEP_EPS && total > 0.0) {
        ratio = b_app / total;
        let lo = max(0.05, SEP_EPS / gap);
        ratio = clamp(ratio, lo, 1.0 - lo);
    }
    let plane = neg_support + (ratio * gap) * n;

    clip_vertex(ea.x, p1, dp1,  n, plane);
    clip_vertex(ea.y, q1, dq1,  n, plane);
    clip_vertex(eb.x, p2, dp2, -n, plane);
    clip_vertex(eb.y, q2, dq2, -n, plane);
}

@compute @workgroup_size(64)
fn dat_ee_truncate(@builtin(global_invocation_id) gid: vec3<u32>) {
    let pair_idx = gid.x;
    let pair_count = pair_counts[1];
    if (pair_idx >= pair_count) { return; }
    if ((pair_counts[2] & 2u) != 0u) {
        for (var e0 = pair_idx; e0 < sim.num_edges; e0 += pair_count) {
            for (var e1 = e0 + 1u; e1 < sim.num_edges; e1++) {
                if (overflow_ee_candidate(e0, e1)) {
                    apply_ee_truncation(vec2<u32>(e0, e1));
                }
            }
        }
        return;
    }
    apply_ee_truncation(ee_pairs[pair_idx]);
}

// 2c. Apply Planar-DAT truncated ballistic prediction (or kinematic bone pin move)
@compute @workgroup_size(64)
fn dat_apply_pred(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= dat.num_verts) { return; }
    // Pair overflow is resolved by lossless direct enumeration above.
    let cur = pos_curr[i].xyz;
    let pinned = vel_curr[i].w > 0.5;
    var prop = cur;
    if (pinned) {
        // Kinematic bone pins follow update_in directly (0 for static pins)
        prop = cur + update_in[i].xyz;
    } else {
        let t = bitcast<f32>(atomicLoad(&frac_u32[i]));
        var disp = update_in[i].xyz * t;
        let dlen = length(disp);
        if (dlen > dat.safe_radius && dat.safe_radius > 0.0) {
            disp = disp * (dat.safe_radius / dlen);
        }
        prop = project_sdf(cur + disp);
    }
    candidate[i] = vec4<f32>(prop, vel_curr[i].w);
}

// 3. Apply truncated update + SDF hard clamp + feed ACTUAL displacement into NeDO history
@compute @workgroup_size(64)
fn dat_apply_and_accept(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= dat.num_verts) { return; }
    // Pair overflow is resolved by lossless direct enumeration above.

    let cur = candidate[i].xyz;
    let pinned = vel_curr[i].w > 0.5;
    var prop = cur;
    if (!pinned) {
        let t = bitcast<f32>(atomicLoad(&frac_u32[i]));
        var disp = update_in[i].xyz * t;
        let offset = cur - pos_curr[i].xyz;
        let next_off = offset + disp;
        let next_len = length(next_off);
        if (next_len > dat.safe_radius && dat.safe_radius > 0.0) {
            disp = next_off * (dat.safe_radius / next_len) - offset;
        }
        prop = project_sdf(cur + disp);
    }

    candidate[i] = vec4<f32>(prop, vel_curr[i].w);
    last_grad[i] = raw_grad[i];
    last_update[i] = vec4<f32>(prop - cur, 0.0);
}

// 3b. Copy next log_scale -> current log_scale (1 storage buffer)
@compute @workgroup_size(1)
fn dat_commit_scale() {
    log_scale[0] = log_scale[1];
}

// 4. Finish substep: commit velocity (including kinematic bone velocity) & position
@compute @workgroup_size(64)
fn finish_step(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= dat.num_verts) { return; }
    let prev = pos_curr[i];
    let next = candidate[i];
    let displacement = next.xyz - prev.xyz;
    let v_new = displacement / dat.dt;
    // Max net displacement across all vertices and substeps in the probe
    // epoch. Positive finite f32 values preserve ordering as unsigned bits.
    let bits = bitcast<u32>(length(displacement));
    if (bits > atomicLoad(&contact_telemetry[4])) {
        atomicMax(&contact_telemetry[4], bits);
    }
    pos_curr[i] = vec4<f32>(next.xyz, prev.w);
    vel_curr[i] = vec4<f32>(v_new, vel_curr[i].w);
}
