//! Cosserat-style elastic rods and guide-hair simulation.
//!
//! The centerline uses the shared Tiny-NeDO positional optimizer. Each segment
//! additionally owns a material director plus angular velocity so torsion is a
//! real rotational degree of freedom instead of being inferred from positions.

use crate::{
    preprocess::{ClusterGraph, Csr, PreparedMesh},
    solver::{
        step_params::StepOptions,
        uniforms::{Capsule, CapsuleSet, LEGACY_CAPSULE_SET_CAPACITY},
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MIN_SEGMENT_LENGTH: f64 = 1.0e-7;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RodChain {
    pub points: Vec<[f32; 3]>,
    /// Optional material director for every segment. Empty means automatic
    /// parallel-transported directors with zero rest twist.
    #[serde(default)]
    pub directors: Vec<[f32; 3]>,
}

impl RodChain {
    pub fn new(points: Vec<[f32; 3]>) -> Self {
        Self {
            points,
            directors: Vec::new(),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.points.len() < 2 {
            return Err("rod chain needs at least two points".into());
        }
        if self.points.iter().flatten().any(|v| !v.is_finite()) {
            return Err("rod chain contains non-finite points".into());
        }
        if !self.directors.is_empty() && self.directors.len() + 1 != self.points.len() {
            return Err("rod director count must equal segment count".into());
        }
        if self.directors.iter().flatten().any(|v| !v.is_finite()) {
            return Err("rod chain contains non-finite directors".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct RodComponent {
    pub density: f32,
    pub radius: f32,
    pub stretch_stiffness: f32,
    pub bend_stiffness: f32,
    pub twist_stiffness: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub wind_drag: f32,
    pub friction: f32,
    pub contact_radius: f32,
    pub pin_roots: bool,
    pub pin_root_orientation: bool,
    pub self_collision: bool,
    pub cluster_size: usize,
}

impl Default for RodComponent {
    fn default() -> Self {
        Self {
            density: 850.0,
            radius: 0.01,
            stretch_stiffness: 42.0,
            bend_stiffness: 0.018,
            twist_stiffness: 0.012,
            linear_damping: 0.34,
            angular_damping: 0.55,
            wind_drag: 0.22,
            friction: 0.30,
            contact_radius: 0.011,
            pin_roots: true,
            pin_root_orientation: true,
            self_collision: true,
            cluster_size: 16,
        }
    }
}

impl RodComponent {
    pub fn validate(self) -> Result<(), &'static str> {
        if !self.density.is_finite() || self.density <= 0.0 {
            return Err("rod density must be finite and positive");
        }
        if !self.radius.is_finite() || self.radius <= 0.0 {
            return Err("rod radius must be finite and positive");
        }
        if [
            self.stretch_stiffness,
            self.bend_stiffness,
            self.twist_stiffness,
            self.linear_damping,
            self.angular_damping,
            self.wind_drag,
            self.friction,
            self.contact_radius,
        ]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.0)
        {
            return Err("rod coefficients must be finite and nonnegative");
        }
        if self.cluster_size == 0 {
            return Err("rod cluster size must be non-zero");
        }
        Ok(())
    }

    pub fn prepare(self, chains: &[RodChain]) -> Result<PreparedRod, String> {
        self.validate().map_err(|error| error.to_owned())?;
        if chains.is_empty() {
            return Err("rod component needs at least one chain".into());
        }
        for chain in chains {
            chain.validate()?;
        }

        let total_vertices: usize = chains.iter().map(|chain| chain.points.len()).sum();
        let total_segments: usize = chains.iter().map(|chain| chain.points.len() - 1).sum();
        if total_vertices > u32::MAX as usize || total_segments > u32::MAX as usize {
            return Err("rod topology exceeds u32 index space".into());
        }

        let mut mesh = PreparedMesh::default();
        mesh.positions.reserve(total_vertices);
        mesh.rest_pos.reserve(total_vertices);
        mesh.pinned.reserve(total_vertices);
        mesh.rod_segs.reserve(total_segments);
        mesh.rod_seg_meta.reserve(total_segments);
        mesh.rod_rest_director.reserve(total_segments);
        mesh.rod_director.reserve(total_segments);
        mesh.rod_root_director.reserve(total_segments);
        mesh.rod_ribbon_nodes.reserve(total_vertices);
        mesh.rod_ribbon_output.reserve(total_vertices);
        mesh.rod_ribbon_u.reserve(total_vertices);

        let mut adjacency = vec![BTreeSet::<u32>::new(); total_vertices];
        let mut root_vertices = Vec::with_capacity(chains.len());
        let mut root_segments = Vec::with_capacity(chains.len());
        let mut chain_ranges = Vec::with_capacity(chains.len());
        let mut max_segment = 0.0f64;
        let mut twist_diagonal = vec![0.0f32; total_segments];
        let area = std::f64::consts::PI * f64::from(self.radius).powi(2);
        let mut vertex_base = 0usize;

        for (chain_index, chain) in chains.iter().enumerate() {
            let segment_base = mesh.rod_segs.len();
            root_vertices.push(vertex_base as u32);
            root_segments.push(segment_base as u32);
            chain_ranges.push(RodChainRange {
                first_vertex: vertex_base as u32,
                vertex_count: chain.points.len() as u32,
                first_segment: segment_base as u32,
                segment_count: (chain.points.len() - 1) as u32,
            });

            for (local, point) in chain.points.iter().copied().enumerate() {
                mesh.positions.push([point[0], point[1], point[2], 0.0]);
                mesh.rest_pos.push([
                    point[0],
                    point[1],
                    point[2],
                    chain_index as f32,
                ]);
                mesh.pinned
                    .push(if self.pin_roots && local == 0 { 1.0 } else { 0.0 });
                mesh.render_to_physics.push((vertex_base + local) as u32);
            }

            let tangents = chain
                .points
                .windows(2)
                .enumerate()
                .map(|(index, pair)| {
                    let delta = sub(pair[1], pair[0]);
                    let length = norm(delta);
                    if !length.is_finite() || length <= MIN_SEGMENT_LENGTH {
                        return Err(format!(
                            "rod chain {chain_index} segment {index} is degenerate"
                        ));
                    }
                    Ok(scale(delta, 1.0 / length))
                })
                .collect::<Result<Vec<_>, String>>()?;

            let directors = build_rest_directors(chain, &tangents)?;
            let last_node = chain.points.len() - 1;
            for local_node in 0..chain.points.len() {
                let current = (vertex_base + local_node) as u32;
                let previous = (vertex_base + local_node.saturating_sub(1)) as u32;
                let next = (vertex_base + (local_node + 1).min(last_node)) as u32;
                let local_segment = local_node.min(tangents.len() - 1);
                let segment = (segment_base + local_segment) as u32;
                mesh.rod_ribbon_nodes
                    .push([previous, current, next, segment]);
                mesh.rod_ribbon_output.push(current);
                mesh.rod_ribbon_u
                    .push(local_node as f32 / last_node as f32);
            }

            for local_seg in 0..tangents.len() {
                let u = (vertex_base + local_seg) as u32;
                let v = u + 1;
                let d = sub(chain.points[local_seg + 1], chain.points[local_seg]);
                let rest_len = norm(d);
                max_segment = max_segment.max(rest_len);

                let segment_mass = f64::from(self.density) * area * rest_len;
                let share = (0.5 * segment_mass) as f32;
                mesh.positions[u as usize][3] += share;
                mesh.positions[v as usize][3] += share;

                // Polar moment for a circular rod: J = 1/2 m r^2.
                let inertia =
                    (0.5 * segment_mass * f64::from(self.radius).powi(2)).max(1.0e-12);
                let root_orientation =
                    self.pin_root_orientation && local_seg == 0;
                mesh.rod_segs.push([u, v]);
                mesh.edges.push([u, v]);
                mesh.rod_seg_meta.push([
                    rest_len as f32,
                    self.stretch_stiffness,
                    (1.0 / inertia) as f32,
                    if root_orientation { 1.0 } else { 0.0 },
                ]);
                let director = directors[local_seg];
                let packed = [
                    director[0] as f32,
                    director[1] as f32,
                    director[2] as f32,
                    0.0,
                ];
                mesh.rod_rest_director.push(packed);
                mesh.rod_director.push(packed);
                mesh.rod_root_director.push(packed);
                adjacency[u as usize].insert(v);
                adjacency[v as usize].insert(u);
            }

            for local_bend in 0..tangents.len().saturating_sub(1) {
                let v0 = (vertex_base + local_bend) as u32;
                let v1 = v0 + 1;
                let v2 = v0 + 2;
                let t0 = tangents[local_bend];
                let t1 = tangents[local_bend + 1];
                let kappa = sub64(t1, t0);
                let l0 = norm(sub(chain.points[local_bend + 1], chain.points[local_bend]));
                let l1 = norm(sub(chain.points[local_bend + 2], chain.points[local_bend + 1]));
                mesh.rod_bends.push([v0, v1, v2, 0]);
                mesh.rod_bend_meta
                    .push([self.bend_stiffness, l0 as f32, l1 as f32, 0.0]);
                mesh.rod_bend_rest
                    .push([kappa[0] as f32, kappa[1] as f32, kappa[2] as f32, 0.0]);

                let seg0 = (segment_base + local_bend) as u32;
                let seg1 = seg0 + 1;
                let rest_twist = signed_twist(
                    directors[local_bend],
                    directors[local_bend + 1],
                    t0,
                    t1,
                );
                mesh.rod_twist_links.push([seg0, seg1]);
                mesh.rod_twist_meta
                    .push([rest_twist as f32, self.twist_stiffness, 0.0, 0.0]);
                twist_diagonal[seg0 as usize] += self.twist_stiffness;
                twist_diagonal[seg1 as usize] += self.twist_stiffness;

                // The two-hop centerline edge improves the shared GNN graph.
                adjacency[v0 as usize].insert(v2);
                adjacency[v2 as usize].insert(v0);
            }

            vertex_base += chain.points.len();
        }

        for (director, diagonal) in mesh
            .rod_rest_director
            .iter_mut()
            .zip(twist_diagonal)
        {
            // w stores the diagonal torsional Hessian approximation used by
            // the stable semi-implicit angular update.
            director[3] = diagonal;
        }

        if mesh.positions.iter().any(|p| p[3] <= 0.0 || !p[3].is_finite()) {
            return Err("rod mass generation failed".into());
        }
        mesh.fine = Csr::from_sets(adjacency).map_err(|error| error.to_owned())?;
        mesh.coarse =
            ClusterGraph::build(&mesh.fine, self.cluster_size)
                .map_err(|error| error.to_owned())?;
        mesh.super_graph =
            ClusterGraph::build(&mesh.coarse.adjacency, self.cluster_size)
                .map_err(|error| error.to_owned())?;
        mesh.rest_excl_r2 = (max_segment * 2.25).powi(2);
        mesh.avg_edge = Some(max_segment);
        mesh.rod_angular_damping = self.angular_damping;

        Ok(PreparedRod {
            mesh,
            root_vertices,
            root_segments,
            chain_ranges,
        })
    }

    pub fn configure_step(self, options: &mut StepOptions, wind: [f64; 3]) {
        options.damping = f64::from(self.linear_damping);
        options.wind = wind;
        options.wind_drag = f64::from(self.wind_drag);
        options.friction = f64::from(self.friction);
        options.contact_radius = options
            .contact_radius
            .max(f64::from(self.contact_radius.max(self.radius)));
        options.enable_ee = self.self_collision;
        options.use_pin_targets = self.pin_roots;
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct HairSimulationComponent {
    pub rod: RodComponent,
    /// Extra separation from animated body capsules.
    pub body_collision_margin: f32,
}

impl Default for HairSimulationComponent {
    fn default() -> Self {
        let rod = RodComponent {
            density: 1_200.0,
            radius: 0.003,
            bend_stiffness: 0.018,
            twist_stiffness: 0.008,
            contact_radius: 0.006,
            pin_roots: true,
            pin_root_orientation: true,
            self_collision: true,
            ..RodComponent::default()
        };
        Self {
            rod,
            body_collision_margin: 0.004,
        }
    }
}

impl HairSimulationComponent {
    pub fn validate(self) -> Result<(), &'static str> {
        self.rod.validate()?;
        if !self.body_collision_margin.is_finite() || self.body_collision_margin < 0.0 {
            return Err("hair body collision margin must be finite and nonnegative");
        }
        Ok(())
    }

    pub fn prepare(self, chains: &[RodChain]) -> Result<PreparedRod, String> {
        self.validate().map_err(|error| error.to_owned())?;
        self.rod.prepare(chains)
    }

    pub fn configure_step(self, options: &mut StepOptions, wind: [f64; 3]) {
        self.rod.configure_step(options, wind);
        options.use_pin_targets = true;
    }

    /// Converts animated character/body capsules to the existing deformable
    /// collision ABI and inflates them by the hair separation margin.
    pub fn character_capsules(self, capsules: &[Capsule]) -> Result<CapsuleSet, String> {
        self.validate().map_err(|error| error.to_owned())?;
        if capsules.len() > LEGACY_CAPSULE_SET_CAPACITY {
            return Err(format!(
                "character capsule count {} exceeds {}",
                capsules.len(),
                LEGACY_CAPSULE_SET_CAPACITY
            ));
        }
        let mut inflated = capsules.to_vec();
        for capsule in &mut inflated {
            if capsule.p0_r[3] < 0.0 || !capsule.p0_r[3].is_finite() {
                return Err("character capsule radius is invalid".into());
            }
            capsule.p0_r[3] += self.body_collision_margin;
        }
        Ok(CapsuleSet::from_capsules(&inflated))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RodRootPose {
    pub position: [f32; 3],
    /// Material director; it is projected orthogonal to the current root tangent
    /// by the GPU orientation stage.
    pub director: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RodChainRange {
    pub first_vertex: u32,
    pub vertex_count: u32,
    pub first_segment: u32,
    pub segment_count: u32,
}

impl RodChainRange {
    /// First ribbon vertex and vertex count for a triangle-strip draw.
    pub fn ribbon_draw_range(self) -> Option<(u32, u32)> {
        Some((
            self.first_vertex.checked_mul(2)?,
            self.vertex_count.checked_mul(2)?,
        ))
    }
}

#[derive(Clone, Debug)]
pub struct PreparedRod {
    pub mesh: PreparedMesh,
    pub root_vertices: Vec<u32>,
    pub root_segments: Vec<u32>,
    pub chain_ranges: Vec<RodChainRange>,
}

impl PreparedRod {
    /// Builds complete GPU target arrays. Position targets use the existing
    /// pin_targets ABI; orientation targets use rod_root_director.
    pub fn root_targets(
        &self,
        poses: &[RodRootPose],
    ) -> Result<(Vec<[f32; 4]>, Vec<[f32; 4]>), String> {
        if poses.len() != self.root_vertices.len() {
            return Err("rod root pose count mismatch".into());
        }
        let mut positions = vec![[0.0f32; 4]; self.mesh.positions.len()];
        let mut directors = self.mesh.rod_rest_director.clone();
        for (root, pose) in poses.iter().copied().enumerate() {
            if pose
                .position
                .iter()
                .chain(pose.director.iter())
                .any(|v| !v.is_finite())
            {
                return Err(format!("rod root pose {root} is non-finite"));
            }
            let director = normalize(to64(pose.director))
                .ok_or_else(|| format!("rod root pose {root} has zero director"))?;
            let vertex = self.root_vertices[root] as usize;
            positions[vertex] = [
                pose.position[0],
                pose.position[1],
                pose.position[2],
                1.0,
            ];
            let segment = self.root_segments[root] as usize;
            directors[segment] = [
                director[0] as f32,
                director[1] as f32,
                director[2] as f32,
                0.0,
            ];
        }
        Ok((positions, directors))
    }
}

/// CPU reference of the positional rod energy used by rod_grad.wgsl.
pub fn rod_centerline_energy(
    points: [[f64; 3]; 3],
    rest_lengths: [f64; 2],
    rest_curvature: [f64; 3],
    stretch_stiffness: f64,
    bend_stiffness: f64,
) -> Result<f64, &'static str> {
    if points.iter().flatten().any(|v| !v.is_finite())
        || rest_lengths.iter().any(|v| !v.is_finite() || *v <= 0.0)
        || !stretch_stiffness.is_finite()
        || stretch_stiffness < 0.0
        || !bend_stiffness.is_finite()
        || bend_stiffness < 0.0
    {
        return Err("invalid rod reference state");
    }
    let e0 = sub64(points[1], points[0]);
    let e1 = sub64(points[2], points[1]);
    let l0 = norm64(e0);
    let l1 = norm64(e1);
    if l0 <= MIN_SEGMENT_LENGTH || l1 <= MIN_SEGMENT_LENGTH {
        return Err("degenerate rod reference segment");
    }
    let stretch = 0.5
        * stretch_stiffness
        * ((l0 - rest_lengths[0]).powi(2) + (l1 - rest_lengths[1]).powi(2));
    let t0 = scale64(e0, 1.0 / rest_lengths[0]);
    let t1 = scale64(e1, 1.0 / rest_lengths[1]);
    let delta = sub64(sub64(t1, t0), rest_curvature);
    Ok(stretch + 0.5 * bend_stiffness * dot64(delta, delta))
}

fn build_rest_directors(chain: &RodChain, tangents: &[[f64; 3]]) -> Result<Vec<[f64; 3]>, String> {
    if !chain.directors.is_empty() {
        return chain
            .directors
            .iter()
            .copied()
            .zip(tangents.iter().copied())
            .enumerate()
            .map(|(index, (director, tangent))| {
                project_director(to64(director), tangent)
                    .ok_or_else(|| format!("rod director {index} is parallel to its segment"))
            })
            .collect();
    }

    let first = choose_perpendicular(tangents[0]);
    let mut directors = Vec::with_capacity(tangents.len());
    directors.push(first);
    for index in 1..tangents.len() {
        directors.push(transport_director(
            directors[index - 1],
            tangents[index - 1],
            tangents[index],
        ));
    }
    Ok(directors)
}

fn signed_twist(d0: [f64; 3], d1: [f64; 3], t0: [f64; 3], t1: [f64; 3]) -> f64 {
    let a = transport_director(d0, t0, t1);
    let b = project_director(d1, t1).unwrap_or_else(|| choose_perpendicular(t1));
    dot64(cross64(a, b), t1).atan2(dot64(a, b))
}

fn transport_director(d: [f64; 3], t0: [f64; 3], t1: [f64; 3]) -> [f64; 3] {
    let v = cross64(t0, t1);
    let s2 = dot64(v, v);
    let c = dot64(t0, t1).clamp(-1.0, 1.0);
    let rotated = if s2 > 1.0e-14 {
        let vx_d = cross64(v, d);
        let vx_vx_d = cross64(v, vx_d);
        add64(d, add64(vx_d, scale64(vx_vx_d, (1.0 - c) / s2)))
    } else if c >= 0.0 {
        d
    } else {
        // 180-degree reversal is singular for parallel transport. Use an axis
        // perpendicular to the tangent and preserve a deterministic frame.
        let axis = choose_perpendicular(t0);
        sub64(scale64(axis, 2.0 * dot64(axis, d)), d)
    };
    project_director(rotated, t1).unwrap_or_else(|| choose_perpendicular(t1))
}

fn choose_perpendicular(tangent: [f64; 3]) -> [f64; 3] {
    let reference = if tangent[1].abs() < 0.8 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    normalize(cross64(tangent, reference)).unwrap_or([0.0, 0.0, 1.0])
}

fn project_director(director: [f64; 3], tangent: [f64; 3]) -> Option<[f64; 3]> {
    normalize(sub64(
        director,
        scale64(tangent, dot64(director, tangent)),
    ))
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f64; 3] {
    [
        f64::from(a[0]) - f64::from(b[0]),
        f64::from(a[1]) - f64::from(b[1]),
        f64::from(a[2]) - f64::from(b[2]),
    ]
}

fn to64(v: [f32; 3]) -> [f64; 3] {
    [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]
}

fn norm(v: [f64; 3]) -> f64 {
    dot64(v, v).sqrt()
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    let length = norm64(v);
    (length > 1.0e-12).then(|| scale64(v, 1.0 / length))
}

fn add64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(v: [f64; 3], s: f64) -> [f64; 3] {
    scale64(v, s)
}

fn scale64(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

fn dot64(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm64(v: [f64; 3]) -> f64 {
    dot64(v, v).sqrt()
}
