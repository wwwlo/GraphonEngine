// ============================================================================
// Tiny-NeDO v3 Cosserat / Discrete Elastic Rods, ported from rod_grad.wgsl.
//
// Upstream: wrong-nebula/tinyNeDO d191873e9884e951caafde9fc64914d63d9a00c0
// Apache-2.0. GraphonEngine extensions:
//   * rest-curvature preservation for arbitrary authored centerlines
//   * per-segment material directors (rotational DOF)
//   * torsional spring gradients and angular damping
//   * kinematic root director targets
// ============================================================================

struct RodParams {
    num_segs: u32,
    num_bends: u32,
    dt: f32,
    angular_damping: f32,
    wind_drag: vec4<f32>, // xyz = wind velocity, w = strand drag coefficient
};

@group(0) @binding(0) var<uniform> rdp: RodParams;
@group(0) @binding(1) var<storage, read> rod_segs: array<vec2<u32>>;
@group(0) @binding(2) var<storage, read> rod_seg_meta: array<vec4<f32>>; // rest_len, k_stretch, inv_torsion_inertia, root_pin
@group(0) @binding(3) var<storage, read> rod_bends: array<vec4<u32>>;
@group(0) @binding(4) var<storage, read> rod_bend_meta: array<vec4<f32>>; // k_bend, l0, l1, 0
@group(0) @binding(5) var<storage, read> candidate: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read> vel_curr: array<vec4<f32>>;
@group(0) @binding(7) var<storage, read_write> grad_u32: array<atomic<u32>>;
@group(0) @binding(8) var<storage, read> rod_bend_rest: array<vec4<f32>>; // rest curvature xyz

fn atomicAddF32_rd(idx: u32, delta: f32) {
    if (delta == 0.0) { return; }
    var old_bits = atomicLoad(&grad_u32[idx]);
    loop {
        let new_bits = bitcast<u32>(bitcast<f32>(old_bits) + delta);
        let result = atomicCompareExchangeWeak(&grad_u32[idx], old_bits, new_bits);
        if (result.exchanged) { break; }
        old_bits = result.old_value;
    }
}

fn add_grad_rd(vertex: u32, gradient: vec3<f32>) {
    let base = vertex * 4u;
    atomicAddF32_rd(base + 0u, gradient.x);
    atomicAddF32_rd(base + 1u, gradient.y);
    atomicAddF32_rd(base + 2u, gradient.z);
}

@compute @workgroup_size(64)
fn rod_stretch_bend_grad(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;

    // Upstream axial stretch + anisotropic cylindrical cross-wind drag.
    if (idx < rdp.num_segs) {
        let seg = rod_segs[idx];
        let metadata = rod_seg_meta[idx];
        let x0 = candidate[seg.x].xyz;
        let x1 = candidate[seg.y].xyz;
        let edge = x1 - x0;
        let len = length(edge);
        if (len > 1.0e-7) {
            let dir = edge / len;
            let stretch = metadata.y * (len - metadata.x) * dir;
            var aero = vec3<f32>(0.0);
            if (rdp.wind_drag.w > 0.0) {
                let midpoint_velocity =
                    0.5 * (vel_curr[seg.x].xyz + vel_curr[seg.y].xyz);
                var relative_velocity = rdp.wind_drag.xyz - midpoint_velocity;
                let relative_speed = length(relative_velocity);
                if (relative_speed > 20.0) {
                    relative_velocity *= 20.0 / relative_speed;
                }
                let perpendicular =
                    relative_velocity - dot(relative_velocity, dir) * dir;
                let wind_force = (rdp.wind_drag.w * metadata.x)
                    * (perpendicular * length(perpendicular)
                        + 0.25 * relative_velocity);
                aero = -0.5 * wind_force;
            }
            add_grad_rd(seg.x, -stretch + aero);
            add_grad_rd(seg.y, stretch + aero);
        }
    }

    // Upstream discrete curvature energy extended by authored rest curvature:
    // E = 1/2 kb || ((x2-x1)/l1 - (x1-x0)/l0) - kappa_rest ||^2.
    if (idx < rdp.num_bends) {
        let bend = rod_bends[idx];
        let metadata = rod_bend_meta[idx];
        let x0 = candidate[bend.x].xyz;
        let x1 = candidate[bend.y].xyz;
        let x2 = candidate[bend.z].xyz;
        let inv0 = 1.0 / max(metadata.y, 1.0e-5);
        let inv1 = 1.0 / max(metadata.z, 1.0e-5);
        let t0 = (x1 - x0) * inv0;
        let t1 = (x2 - x1) * inv1;
        let curvature_error = (t1 - t0) - rod_bend_rest[idx].xyz;
        let g0 = (metadata.x * inv0) * curvature_error;
        let g2 = (metadata.x * inv1) * curvature_error;
        add_grad_rd(bend.x, g0);
        add_grad_rd(bend.y, -g0 - g2);
        add_grad_rd(bend.z, g2);
    }
}

// --------------------------------------------------------------------------
// Rotational Cosserat state.
// --------------------------------------------------------------------------

@group(1) @binding(0) var<uniform> rdp_twist: RodParams;
@group(1) @binding(1) var<storage, read> rod_segs_twist: array<vec2<u32>>;
@group(1) @binding(2) var<storage, read> rod_twist_links: array<vec2<u32>>;
@group(1) @binding(3) var<storage, read> rod_twist_meta: array<vec4<f32>>; // rest_twist, k_twist
@group(1) @binding(4) var<storage, read> candidate_twist: array<vec4<f32>>;
@group(1) @binding(5) var<storage, read> rod_director_twist: array<vec4<f32>>; // xyz director, w angular velocity
@group(1) @binding(6) var<storage, read_write> rod_torque_u32: array<atomic<u32>>;

fn atomicAddTorque(index: u32, delta: f32) {
    if (delta == 0.0) { return; }
    var old_bits = atomicLoad(&rod_torque_u32[index]);
    loop {
        let new_bits = bitcast<u32>(bitcast<f32>(old_bits) + delta);
        let result = atomicCompareExchangeWeak(&rod_torque_u32[index], old_bits, new_bits);
        if (result.exchanged) { break; }
        old_bits = result.old_value;
    }
}

fn safe_perpendicular(director: vec3<f32>, tangent: vec3<f32>) -> vec3<f32> {
    var projected = director - dot(director, tangent) * tangent;
    var len = length(projected);
    if (len <= 1.0e-6) {
        let reference = select(
            vec3<f32>(1.0, 0.0, 0.0),
            vec3<f32>(0.0, 1.0, 0.0),
            abs(tangent.y) < 0.8
        );
        projected = cross(tangent, reference);
        len = max(length(projected), 1.0e-6);
    }
    return projected / len;
}

fn transport_director(
    director: vec3<f32>,
    tangent0: vec3<f32>,
    tangent1: vec3<f32>,
) -> vec3<f32> {
    let v = cross(tangent0, tangent1);
    let s2 = dot(v, v);
    let c = clamp(dot(tangent0, tangent1), -1.0, 1.0);
    var rotated = director;
    if (s2 > 1.0e-10) {
        rotated = director
            + cross(v, director)
            + cross(v, cross(v, director)) * ((1.0 - c) / s2);
    }
    return safe_perpendicular(rotated, tangent1);
}

fn wrap_pi(angle: f32) -> f32 {
    let two_pi = 6.283185307179586;
    return angle - two_pi * floor((angle + 3.141592653589793) / two_pi);
}

@compute @workgroup_size(64)
fn rod_twist_grad(@builtin(global_invocation_id) gid: vec3<u32>) {
    let bend_index = gid.x;
    if (bend_index >= rdp_twist.num_bends) { return; }

    let link = rod_twist_links[bend_index];
    let seg0 = rod_segs_twist[link.x];
    let seg1 = rod_segs_twist[link.y];
    let e0 = candidate_twist[seg0.y].xyz - candidate_twist[seg0.x].xyz;
    let e1 = candidate_twist[seg1.y].xyz - candidate_twist[seg1.x].xyz;
    let l0 = length(e0);
    let l1 = length(e1);
    if (l0 <= 1.0e-7 || l1 <= 1.0e-7) { return; }
    let t0 = e0 / l0;
    let t1 = e1 / l1;

    let d0 = safe_perpendicular(rod_director_twist[link.x].xyz, t0);
    let d1 = safe_perpendicular(rod_director_twist[link.y].xyz, t1);
    let transported = transport_director(d0, t0, t1);
    let angle = atan2(dot(cross(transported, d1), t1), dot(transported, d1));
    let metadata = rod_twist_meta[bend_index];
    let error = wrap_pi(angle - metadata.x);
    let torque_gradient = metadata.y * error;
    atomicAddTorque(link.x, -torque_gradient);
    atomicAddTorque(link.y, torque_gradient);
}

@group(2) @binding(0) var<uniform> rdp_orient: RodParams;
@group(2) @binding(1) var<storage, read> rod_segs_orient: array<vec2<u32>>;
@group(2) @binding(2) var<storage, read> rod_seg_meta_orient: array<vec4<f32>>;
@group(2) @binding(3) var<storage, read> candidate_orient: array<vec4<f32>>;
@group(2) @binding(4) var<storage, read> rod_rest_director: array<vec4<f32>>;
@group(2) @binding(5) var<storage, read> rod_root_director: array<vec4<f32>>;
@group(2) @binding(6) var<storage, read_write> rod_director: array<vec4<f32>>;
@group(2) @binding(7) var<storage, read_write> rod_torque_orient: array<atomic<u32>>;
@group(2) @binding(8) var<storage, read> pos_curr_orient: array<vec4<f32>>;

fn rotate_axis(v: vec3<f32>, axis: vec3<f32>, angle: f32) -> vec3<f32> {
    let c = cos(angle);
    let s = sin(angle);
    return v * c + cross(axis, v) * s + axis * dot(axis, v) * (1.0 - c);
}

@compute @workgroup_size(64)
fn rod_orientation_integrate(@builtin(global_invocation_id) gid: vec3<u32>) {
    let segment_index = gid.x;
    if (segment_index >= rdp_orient.num_segs) { return; }

    let seg = rod_segs_orient[segment_index];
    let edge = candidate_orient[seg.y].xyz - candidate_orient[seg.x].xyz;
    let length_edge = length(edge);
    if (length_edge <= 1.0e-7) {
        atomicStore(&rod_torque_orient[segment_index], 0u);
        return;
    }
    let tangent = edge / length_edge;
    let metadata = rod_seg_meta_orient[segment_index];

    if (metadata.w > 0.5) {
        let desired_target = safe_perpendicular(rod_root_director[segment_index].xyz, tangent);
        rod_director[segment_index] = vec4<f32>(desired_target, 0.0);
        atomicStore(&rod_torque_orient[segment_index], 0u);
        return;
    }

    // Rotation-minimizing transport: carry the material frame from the
    // previous accepted centerline tangent to the new candidate tangent before
    // applying torsional angular velocity. Pure bending therefore does not
    // manufacture twist.
    let old_edge =
        pos_curr_orient[seg.y].xyz - pos_curr_orient[seg.x].xyz;
    let old_length = length(old_edge);
    var director: vec3<f32>;
    if (old_length > 1.0e-7) {
        let old_tangent = old_edge / old_length;
        let old_director =
            safe_perpendicular(rod_director[segment_index].xyz, old_tangent);
        director = transport_director(old_director, old_tangent, tangent);
    } else {
        director =
            safe_perpendicular(rod_rest_director[segment_index].xyz, tangent);
    }
    let torque_gradient = bitcast<f32>(atomicLoad(&rod_torque_orient[segment_index]));
    let damping = exp(-rdp_orient.angular_damping * rdp_orient.dt);
    let twist_diagonal = max(rod_rest_director[segment_index].w, 0.0);
    // Diagonal implicit Euler for the torsional spring. This is especially
    // important for hair, where circular-section rotational inertia is tiny.
    let implicit_denominator = 1.0
        + rdp_orient.dt * rdp_orient.dt * twist_diagonal * metadata.z;
    var angular_velocity = (
        rod_director[segment_index].w
        - rdp_orient.dt * torque_gradient * metadata.z
    ) / max(implicit_denominator, 1.0);
    angular_velocity *= damping;
    // Never rotate a material frame by more than pi/2 in one substep.
    // The torque itself remains unmodified and continues to relax next step.
    let max_angular_velocity =
        1.5707963267948966 / max(rdp_orient.dt, 1.0e-6);
    angular_velocity = clamp(
        angular_velocity,
        -max_angular_velocity,
        max_angular_velocity
    );
    director = safe_perpendicular(
        rotate_axis(director, tangent, angular_velocity * rdp_orient.dt),
        tangent,
    );
    rod_director[segment_index] = vec4<f32>(director, angular_velocity);
    atomicStore(&rod_torque_orient[segment_index], 0u);
}


// --------------------------------------------------------------------------
// Upstream tapered ribbon extrusion, generalized to variable-length chains.
// --------------------------------------------------------------------------

struct RibbonParams {
    num_nodes: u32,
    _p0: u32,
    _p1: u32,
    _p2: u32,
    cam_pos_width: vec4<f32>, // xyz camera position, w base half-width
};

@group(3) @binding(0) var<uniform> rbp: RibbonParams;
@group(3) @binding(1) var<storage, read> rod_ribbon_nodes: array<vec4<u32>>; // prev,current,next,segment
@group(3) @binding(2) var<storage, read> rod_ribbon_u: array<f32>;
@group(3) @binding(3) var<storage, read> pos_curr_rb: array<vec4<f32>>;
@group(3) @binding(4) var<storage, read> rod_director_rb: array<vec4<f32>>;
@group(3) @binding(5) var<storage, read_write> ribbon_pos: array<vec4<f32>>;
@group(3) @binding(6) var<storage, read_write> ribbon_norm: array<vec4<f32>>;
@group(3) @binding(7) var<storage, read> rod_ribbon_output: array<u32>;
@group(3) @binding(8) var<storage, read_write> ribbon_tangent: array<vec4<f32>>;

@compute @workgroup_size(64)
fn build_rod_ribbons(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if (idx >= rbp.num_nodes) { return; }

    let node = rod_ribbon_nodes[idx];
    let p = pos_curr_rb[node.y].xyz;
    let p_prev = pos_curr_rb[node.x].xyz;
    let p_next = pos_curr_rb[node.z].xyz;
    var tangent = p_next - p_prev;
    let tangent_length = length(tangent);
    if (tangent_length > 1.0e-6) {
        tangent /= tangent_length;
    } else {
        tangent = vec3<f32>(0.0, -1.0, 0.0);
    }

    let camera_delta = rbp.cam_pos_width.xyz - p;
    let camera_length = length(camera_delta);
    let to_camera = select(
        vec3<f32>(0.0, 0.0, 1.0),
        camera_delta / max(camera_length, 1.0e-6),
        camera_length > 1.0e-6
    );
    var side = cross(tangent, to_camera);
    let side_length = length(side);
    if (side_length > 1.0e-5) {
        side /= side_length;
    } else {
        side = safe_perpendicular(rod_director_rb[node.w].xyz, tangent);
    }
    var normal = cross(side, tangent);
    normal /= max(length(normal), 1.0e-6);

    let u = clamp(rod_ribbon_u[idx], 0.0, 1.0);
    // Preserve the upstream smooth taper: wide root, fine wisp at the tip.
    let half_width = rbp.cam_pos_width.w * (1.0 - 0.85 * u * u);
    let output = rod_ribbon_output[idx];
    let left = output * 2u + 0u;
    let right = output * 2u + 1u;
    ribbon_pos[left] = vec4<f32>(p - side * half_width, 1.0);
    ribbon_pos[right] = vec4<f32>(p + side * half_width, 1.0);
    ribbon_norm[left] =
        vec4<f32>(normalize(normal - side * 0.25), 0.0);
    ribbon_norm[right] =
        vec4<f32>(normalize(normal + side * 0.25), 0.0);
    ribbon_tangent[left] = vec4<f32>(side, 1.0);
    ribbon_tangent[right] = vec4<f32>(side, 1.0);
}
