//! Fracture-aware high-resolution cloth binding.
//!
//! The authored render mesh and its UV/material identity are immutable. Each
//! visual triangle retains a stable owner in the *original* simulation surface.
//! DynamicVertexSplit keeps face order, but changes the indices of its corners:
//! bindings can therefore be rebound without another O(render x cage) search.
//! Adjacent visual face fans are split only across simulation edges whose two
//! faces no longer share the same physical endpoint IDs.
use super::{
    closest_point_triangle, dot3f, sub, surface_frame, CageBinding, PreparedRenderMesh,
    RenderMeshAsset, SimulationCageComponent,
};
use crate::preprocess::PreparedMesh;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct FractureAwareCage {
    visual: RenderMeshAsset,
    simulation_faces: Vec<[u32; 3]>,
    face_owner: Vec<usize>,
    face_bindings: Vec<[CageBinding; 3]>,
    visual_surfaces: Vec<usize>,
    surface_count: usize,
    original_rest: Vec<[f32; 3]>,
    config: SimulationCageComponent,
    vertex_sources: Vec<AttributeSource>,
}

#[derive(Clone, Debug)]
pub struct FractureRenderUpdate {
    pub mesh: PreparedRenderMesh,
    /// The original authored render vertex for every current render vertex.
    /// GPU raster packing copies UV/paint/material attributes using this map.
    pub vertex_lineage: Vec<u32>,
    /// Original visual vertices and interpolation weights for new clip points.
    pub vertex_sources: Vec<AttributeSource>,
    pub surface_ranges: Vec<(u32, u32)>,
}

/// Four-wide ABI shared with the raster attribute interpolation pass.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeSource {
    pub vertices: [u32; 4],
    pub weights: [f32; 4],
}
impl AttributeSource {
    fn original(vertex: u32) -> Self {
        Self {
            vertices: [vertex; 4],
            weights: [1.0, 0.0, 0.0, 0.0],
        }
    }
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    let root = {
        while parent[x] != x {
            x = parent[x];
        }
        x
    };
    root
}
fn union(parent: &mut [usize], a: usize, b: usize) {
    let a = find(parent, a);
    let b = find(parent, b);
    if a != b {
        parent[b] = a;
    }
}
fn edge(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}
fn face_pair(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

fn corner_binding(
    point: [f32; 3],
    face: [u32; 3],
    rest: &[[f32; 3]],
    max_distance: f32,
) -> Result<(CageBinding, f64), String> {
    let p = face.map(|vertex| rest[vertex as usize]);
    let (closest, bary) =
        closest_point_triangle(point, p).ok_or("degenerate simulation cage triangle")?;
    let delta = sub(point, closest);
    let dist2 = f64::from(dot3f(delta, delta));
    if max_distance > 0.0 && dist2.sqrt() > f64::from(max_distance) {
        return Err("visual vertex exceeds max_binding_distance".into());
    }
    let frame = surface_frame(p[0], p[1], p[2]).map_err(str::to_owned)?;
    Ok((
        CageBinding {
            indices: [face[0], face[1], face[2], face[2]],
            weights: [bary[0] as f32, bary[1] as f32, bary[2] as f32, 0.0],
            offset: [
                dot3f(delta, frame.tangent),
                dot3f(delta, frame.bitangent),
                dot3f(delta, frame.normal),
                0.0,
            ],
        },
        dist2,
    ))
}

#[derive(Clone, Copy)]
struct ClipPoint {
    position: [f32; 3],
    weights: [f32; 3],
}

impl ClipPoint {
    fn interpolate(self, other: Self, t: f32) -> Self {
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        Self {
            position: std::array::from_fn(|i| lerp(self.position[i], other.position[i])),
            weights: std::array::from_fn(|i| lerp(self.weights[i], other.weights[i])),
        }
    }
}

struct ClipPatch {
    polygon: Vec<ClipPoint>,
    owner: usize,
}

struct CrackCut {
    faces: [usize; 2],
    start: [f32; 3],
    end: [f32; 3],
    toward_first: [f32; 3],
}

impl CrackCut {
    fn side(&self, point: [f32; 3]) -> f32 {
        dot3f(sub(point, self.start), self.toward_first)
    }

    fn intersects_finite_edge(&self, polygon: &[ClipPoint]) -> bool {
        let edge_dir = sub(self.end, self.start);
        let edge_len2 = dot3f(edge_dir, edge_dir);
        if edge_len2 <= 1e-16 {
            return false;
        }
        let mut has_positive = false;
        let mut has_negative = false;
        for point in polygon {
            let distance = self.side(point.position);
            has_positive |= distance > 1e-6;
            has_negative |= distance < -1e-6;
        }
        if !(has_positive && has_negative) {
            return false;
        }
        for (i, start) in polygon.iter().enumerate() {
            let end = polygon[(i + 1) % polygon.len()];
            let a = self.side(start.position);
            let b = self.side(end.position);
            if (a > 0.0 && b > 0.0) || (a < 0.0 && b < 0.0) {
                continue;
            }
            let denominator = a - b;
            if denominator.abs() <= 1e-12 {
                continue;
            }
            let intersection = start.interpolate(end, (a / denominator).clamp(0.0, 1.0));
            let along = dot3f(sub(intersection.position, self.start), edge_dir) / edge_len2;
            if (-1e-4..=1.0001).contains(&along) {
                return true;
            }
        }
        false
    }

    fn clip(&self, polygon: &[ClipPoint], positive: bool) -> Vec<ClipPoint> {
        let mut out = Vec::new();
        for (i, start) in polygon.iter().enumerate() {
            let end = polygon[(i + 1) % polygon.len()];
            let a = self.side(start.position) * if positive { 1.0 } else { -1.0 };
            let b = self.side(end.position) * if positive { 1.0 } else { -1.0 };
            let inside_a = a >= -1e-6;
            let inside_b = b >= -1e-6;
            if inside_a {
                out.push(*start);
            }
            if inside_a != inside_b {
                let t = (a / (a - b)).clamp(0.0, 1.0);
                let crossing = start.interpolate(end, t);
                if out.last().is_none_or(|last| {
                    dot3f(
                        sub(last.position, crossing.position),
                        sub(last.position, crossing.position),
                    ) > 1e-12
                }) {
                    out.push(crossing);
                }
            }
        }
        if out.len() >= 2
            && dot3f(
                sub(out[0].position, out[out.len() - 1].position),
                sub(out[0].position, out[out.len() - 1].position),
            ) <= 1e-12
        {
            out.pop();
        }
        out
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ClipVertexKey {
    Original(u32),
    Edge(u32, u32, i64),
    Interior(usize, [i64; 3]),
}

fn clip_key(face_id: usize, face: [u32; 3], point: ClipPoint) -> ClipVertexKey {
    let weights = point.weights;
    if let Some(i) = (0..3).find(|&i| weights[i] >= 1.0 - 1e-5) {
        return ClipVertexKey::Original(face[i]);
    }
    if let Some(excluded) = (0..3).find(|&i| weights[i].abs() <= 1e-5) {
        let indices: Vec<_> = (0..3).filter(|&i| i != excluded).collect();
        let a = indices[0];
        let b = indices[1];
        let total = weights[a] + weights[b];
        let (start, end, t) = if face[a] < face[b] {
            (face[a], face[b], weights[b] / total)
        } else {
            (face[b], face[a], weights[a] / total)
        };
        return ClipVertexKey::Edge(start, end, (f64::from(t) * 1e6).round() as i64);
    }
    ClipVertexKey::Interior(
        face_id,
        weights.map(|w| (f64::from(w) * 1e6).round() as i64),
    )
}

fn clip_triangle_area(points: &[ClipPoint]) -> f32 {
    if points.len() < 3 {
        return 0.0;
    }
    // Clipped polygons can start with two collinear intersections; sum
    // the complete fan instead of considering just its first triangle.
    let mut double_area = 0.0;
    for i in 1..points.len() - 1 {
        let a = sub(points[i].position, points[0].position);
        let b = sub(points[i + 1].position, points[0].position);
        let cross = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        double_area += dot3f(cross, cross).sqrt();
    }
    double_area * double_area
}

impl FractureAwareCage {
    pub fn new(
        simulation: &PreparedMesh,
        visual: RenderMeshAsset,
        visual_surfaces: Vec<usize>,
        surface_count: usize,
        config: SimulationCageComponent,
    ) -> Result<Self, String> {
        config.validate().map_err(str::to_owned)?;
        visual.validate().map_err(str::to_owned)?;
        if visual_surfaces.len() != visual.triangles.len()
            || surface_count == 0
            || visual_surfaces
                .iter()
                .any(|&surface| surface >= surface_count)
        {
            return Err("invalid visual material surface assignment".into());
        }
        if simulation.faces.is_empty()
            || simulation.rest_pos.len() != simulation.positions.len()
            || simulation.rest_pos.iter().flatten().any(|v| !v.is_finite())
        {
            return Err("invalid fracture simulation cage".into());
        }
        let rest: Vec<[f32; 3]> = simulation
            .rest_pos
            .iter()
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut simulation_faces = Vec::with_capacity(simulation.faces.len());
        for face in &simulation.faces {
            let tri = [face[0], face[1], face[2]];
            if tri.iter().any(|&i| i as usize >= rest.len())
                || tri[0] == tri[1]
                || tri[0] == tri[2]
                || tri[1] == tri[2]
            {
                return Err("invalid simulation cage face".into());
            }
            simulation_faces.push(tri);
        }

        // Determine the *face* owner once, in rest space. Binding each fine
        // vertex independently would let a shared vertex switch crack sides.
        let mut face_owner = Vec::with_capacity(visual.triangles.len());
        let mut face_bindings = Vec::with_capacity(visual.triangles.len());
        for source_tri in &visual.triangles {
            let pts = source_tri.map(|i| visual.positions[i as usize]);
            let centroid = [
                (pts[0][0] + pts[1][0] + pts[2][0]) / 3.0,
                (pts[0][1] + pts[1][1] + pts[2][1]) / 3.0,
                (pts[0][2] + pts[1][2] + pts[2][2]) / 3.0,
            ];
            let owner = simulation_faces
                .iter()
                .copied()
                .enumerate()
                .filter(|(index, _)| simulation.faces[*index][3] == 0)
                .filter_map(|(index, face)| {
                    let tri = face.map(|i| rest[i as usize]);
                    let (nearest, _) = closest_point_triangle(centroid, tri)?;
                    let distance = dot3f(sub(centroid, nearest), sub(centroid, nearest));
                    distance.is_finite().then_some((index, distance))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
                .ok_or("fracture cage has no non-degenerate face")?
                .0;
            let source_face = simulation_faces[owner];
            let mut corners = [CageBinding::default(); 3];
            for i in 0..3 {
                corners[i] =
                    corner_binding(pts[i], source_face, &rest, config.max_binding_distance)?.0;
            }
            face_owner.push(owner);
            face_bindings.push(corners);
        }
        let vertex_sources = (0..visual.positions.len())
            .map(|index| AttributeSource::original(index as u32))
            .collect();
        Ok(Self {
            visual,
            simulation_faces,
            face_owner,
            face_bindings,
            visual_surfaces,
            surface_count,
            original_rest: rest,
            config,
            vertex_sources,
        })
    }

    /// Insert intersection vertices where a visual polygon straddles a
    /// fractured original simulation edge. No work occurs for intact cages.
    fn clip_fractured_faces(
        &self,
        simulation: &PreparedMesh,
        all_potential: bool,
    ) -> Result<Option<Self>, String> {
        if simulation.faces.len() != self.simulation_faces.len()
            || simulation.face_area.len() != simulation.faces.len()
        {
            return Err("fracture cage face count changed".into());
        }
        let mut incident = BTreeMap::<(u32, u32), Vec<usize>>::new();
        for (face_id, face) in self.simulation_faces.iter().enumerate() {
            for (a, b) in [(face[0], face[1]), (face[1], face[2]), (face[2], face[0])] {
                incident.entry(edge(a, b)).or_default().push(face_id);
            }
        }
        let mut cuts = Vec::new();
        for ((a, b), faces) in incident {
            for (i, &f0) in faces.iter().enumerate() {
                for &f1 in &faces[i + 1..] {
                    let active0 = simulation.faces[f0][3] == 0 && simulation.face_area[f0] > 0.0;
                    let active1 = simulation.faces[f1][3] == 0 && simulation.face_area[f1] > 0.0;
                    if !active0 && !active1 {
                        continue;
                    }
                    let physical = |face_id: usize, vertex: u32| -> Result<u32, String> {
                        let corner = self.simulation_faces[face_id]
                            .iter()
                            .position(|&v| v == vertex)
                            .ok_or("fracture cage lost original face edge")?;
                        Ok(simulation.faces[face_id][corner])
                    };
                    if !all_potential
                        && active0
                        && active1
                        && physical(f0, a)? == physical(f1, a)?
                        && physical(f0, b)? == physical(f1, b)?
                    {
                        continue;
                    }
                    let start = self.original_rest[a as usize];
                    let end = self.original_rest[b as usize];
                    let along = sub(end, start);
                    let squared = dot3f(along, along);
                    if squared <= 1e-16 {
                        continue;
                    }
                    let opposite = self.simulation_faces[f0]
                        .iter()
                        .copied()
                        .find(|&v| v != a && v != b)
                        .ok_or("fracture cage degenerate face")?;
                    let toward = sub(self.original_rest[opposite as usize], start);
                    let projection = dot3f(toward, along) / squared;
                    let normal =
                        std::array::from_fn(|axis| toward[axis] - projection * along[axis]);
                    if dot3f(normal, normal) <= 1e-16 {
                        continue;
                    }
                    cuts.push(CrackCut {
                        faces: [f0, f1],
                        start,
                        end,
                        toward_first: normal,
                    });
                }
            }
        }
        if cuts.is_empty() {
            return Ok(None);
        }

        let mut visual = RenderMeshAsset {
            positions: Vec::new(),
            triangles: Vec::new(),
            uvs: Vec::new(),
        };
        let mut face_owner = Vec::new();
        let mut face_bindings = Vec::new();
        let mut visual_surfaces = Vec::new();
        let mut vertex_sources = Vec::new();
        let mut vertices = BTreeMap::<ClipVertexKey, u32>::new();
        for (face_id, &original) in self.visual.triangles.iter().enumerate() {
            let polygon = (0..3)
                .map(|corner| ClipPoint {
                    position: self.visual.positions[original[corner] as usize],
                    weights: std::array::from_fn(|i| if i == corner { 1.0 } else { 0.0 }),
                })
                .collect::<Vec<_>>();
            let mut pieces = vec![ClipPatch {
                polygon,
                owner: self.face_owner[face_id],
            }];
            for cut in &cuts {
                let mut next = Vec::new();
                for piece in pieces {
                    if !cut.faces.contains(&piece.owner)
                        || !cut.intersects_finite_edge(&piece.polygon)
                    {
                        next.push(piece);
                        continue;
                    }
                    let first = cut.clip(&piece.polygon, true);
                    let second = cut.clip(&piece.polygon, false);
                    if clip_triangle_area(&first) <= 1e-18 || clip_triangle_area(&second) <= 1e-18 {
                        next.push(piece);
                        continue;
                    }
                    next.push(ClipPatch {
                        polygon: first,
                        owner: cut.faces[0],
                    });
                    next.push(ClipPatch {
                        polygon: second,
                        owner: cut.faces[1],
                    });
                }
                pieces = next;
            }
            for piece in pieces {
                let coarse = simulation.faces[piece.owner];
                if coarse[3] != 0 || simulation.face_area[piece.owner] <= 0.0 {
                    continue;
                }
                for corner in 1..piece.polygon.len().saturating_sub(1) {
                    let points = [
                        piece.polygon[0],
                        piece.polygon[corner],
                        piece.polygon[corner + 1],
                    ];
                    if clip_triangle_area(&points) <= 1e-18 {
                        continue;
                    }
                    let mut triangle = [0u32; 3];
                    let mut bindings = [CageBinding::default(); 3];
                    for (i, point) in points.iter().enumerate() {
                        let key = clip_key(face_id, original, *point);
                        let vertex = if let Some(&v) = vertices.get(&key) {
                            v
                        } else {
                            let v = u32::try_from(visual.positions.len())
                                .map_err(|_| "clipped visual vertex count overflow")?;
                            let mut weights = point.weights.map(|w| w.max(0.0));
                            let sum: f32 = weights.iter().sum();
                            if sum <= 0.0 {
                                return Err("invalid clipped barycentric weights".into());
                            }
                            for w in &mut weights {
                                *w /= sum;
                            }
                            let uv = std::array::from_fn(|axis| {
                                (0..3)
                                    .map(|j| {
                                        weights[j]
                                            * self
                                                .visual
                                                .uvs
                                                .get(original[j] as usize)
                                                .map_or(0.0, |uv| uv[axis])
                                    })
                                    .sum()
                            });
                            visual.positions.push(point.position);
                            visual.uvs.push(uv);
                            vertex_sources.push(AttributeSource {
                                vertices: [original[0], original[1], original[2], original[2]],
                                weights: [weights[0], weights[1], weights[2], 0.0],
                            });
                            vertices.insert(key, v);
                            v
                        };
                        triangle[i] = vertex;
                        bindings[i] = corner_binding(
                            point.position,
                            self.simulation_faces[piece.owner],
                            &self.original_rest,
                            self.config.max_binding_distance,
                        )?
                        .0;
                    }
                    if triangle[0] == triangle[1]
                        || triangle[1] == triangle[2]
                        || triangle[0] == triangle[2]
                    {
                        continue;
                    }
                    visual.triangles.push(triangle);
                    face_owner.push(piece.owner);
                    face_bindings.push(bindings);
                    visual_surfaces.push(self.visual_surfaces[face_id]);
                }
            }
        }
        visual.validate().map_err(str::to_owned)?;
        Ok(Some(Self {
            visual,
            simulation_faces: self.simulation_faces.clone(),
            face_owner,
            face_bindings,
            visual_surfaces,
            surface_count: self.surface_count,
            original_rest: self.original_rest.clone(),
            config: self.config,
            vertex_sources,
        }))
    }

    /// Rebind *only* to new physical indices. Rest-space closest-triangle
    /// searches are not repeated. The new GPU index buffer is generated from
    /// disconnected vertex fans so the normal/tangent CSR never averages both
    /// sides of a crack.
    pub fn rebuild(
        &self,
        simulation: &PreparedMesh,
        simulation_lineage: &[u32],
    ) -> Result<FractureRenderUpdate, String> {
        // Only topology changes can introduce visible cut edges. Once the
        // source polygons are clipped, the existing fan split/rebinding
        // handles their separated normals, UVs and GPU index topology.
        if let Some(clipped) = self.clip_fractured_faces(simulation, false)? {
            clipped.rebuild_without_clipping(simulation, simulation_lineage)
        } else {
            self.rebuild_without_clipping(simulation, simulation_lineage)
        }
    }

    fn rebuild_without_clipping(
        &self,
        simulation: &PreparedMesh,
        simulation_lineage: &[u32],
    ) -> Result<FractureRenderUpdate, String> {
        if simulation.faces.len() != self.simulation_faces.len()
            || simulation_lineage.len() != simulation.positions.len()
            || simulation.face_area.len() != simulation.faces.len()
        {
            return Err("fracture cage face identity changed unexpectedly".into());
        }
        // The simulation's face row is persistent across DynamicVertexSplit.
        // Match each reindexed corner back to its original material vertex.
        for (face_id, (&initial, current)) in self
            .simulation_faces
            .iter()
            .zip(simulation.faces.iter())
            .enumerate()
        {
            for corner in 0..3 {
                let v = current[corner] as usize;
                if v >= simulation_lineage.len() || simulation_lineage[v] != initial[corner] {
                    return Err(format!(
                        "simulation face {face_id} lost its material lineage"
                    ));
                }
            }
        }

        // Establish which ORIGINAL physical face edges have actually split.
        // A crack tip with no duplicate vertices must not split render fans.
        let mut edge_faces = BTreeMap::<(u32, u32), Vec<usize>>::new();
        for (face_id, face) in self.simulation_faces.iter().enumerate() {
            for (a, b) in [(face[0], face[1]), (face[1], face[2]), (face[2], face[0])] {
                edge_faces.entry(edge(a, b)).or_default().push(face_id);
            }
        }
        let mut broken_neighbors = BTreeSet::<(usize, usize)>::new();
        for ((a, b), faces) in edge_faces {
            for (i, &f0) in faces.iter().enumerate() {
                for &f1 in &faces[i + 1..] {
                    let at = |face_id: usize, material_vertex: u32| -> u32 {
                        let corner = self.simulation_faces[face_id]
                            .iter()
                            .position(|&x| x == material_vertex)
                            .expect("incident original face");
                        simulation.faces[face_id][corner]
                    };
                    if at(f0, a) != at(f1, a) || at(f0, b) != at(f1, b) {
                        broken_neighbors.insert(face_pair(f0, f1));
                    }
                }
            }
        }

        let corner_count = self
            .visual
            .triangles
            .len()
            .checked_mul(3)
            .ok_or("visual face corner overflow")?;
        let mut parent: Vec<usize> = (0..corner_count).collect();
        let mut visual_edges = BTreeMap::<(u32, u32), Vec<(usize, usize, usize)>>::new();
        for (face_id, face) in self.visual.triangles.iter().enumerate() {
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                visual_edges
                    .entry(edge(face[a], face[b]))
                    .or_default()
                    .push((face_id, a, b));
            }
        }
        for (_key, incident) in visual_edges {
            // Nonmanifold visual edges must not smooth over unrelated fans.
            for (i, &(f0, a0, b0)) in incident.iter().enumerate() {
                for &(f1, a1, b1) in &incident[i + 1..] {
                    if broken_neighbors
                        .contains(&face_pair(self.face_owner[f0], self.face_owner[f1]))
                    {
                        continue;
                    }
                    let face0 = self.visual.triangles[f0];
                    let face1 = self.visual.triangles[f1];
                    for (c0, c1) in [
                        (a0, if face1[a1] == face0[a0] { a1 } else { b1 }),
                        (b0, if face1[a1] == face0[b0] { a1 } else { b1 }),
                    ] {
                        union(&mut parent, f0 * 3 + c0, f1 * 3 + c1);
                    }
                }
            }
        }

        let mut roots = BTreeMap::<usize, u32>::new();
        let mut positions = Vec::<[f32; 3]>::new();
        let mut uvs = Vec::<[f32; 2]>::new();
        let mut bindings = Vec::<CageBinding>::new();
        let mut lineage = Vec::<u32>::new();
        let mut vertex_sources = Vec::<AttributeSource>::new();
        let mut triangles = Vec::<[u32; 3]>::new();
        let mut surface_ranges = Vec::<(u32, u32)>::with_capacity(self.surface_count);
        for surface in 0..self.surface_count {
            let start = triangles
                .len()
                .checked_mul(3)
                .ok_or("fracture index count overflow")?;
            for face_id in 0..self.visual.triangles.len() {
                if self.visual_surfaces[face_id] != surface {
                    continue;
                }
                let owner = self.face_owner[face_id];
                let face = simulation.faces[owner];
                if face[3] != 0 || simulation.face_area[owner] <= 0.0 {
                    continue;
                }
                let source_tri = self.visual.triangles[face_id];
                let mut tri = [0u32; 3];
                for corner in 0..3 {
                    let root = find(&mut parent, face_id * 3 + corner);
                    tri[corner] = if let Some(&v) = roots.get(&root) {
                        v
                    } else {
                        let v = u32::try_from(positions.len())
                            .map_err(|_| "fracture render vertex count overflow")?;
                        let source_v = source_tri[corner];
                        positions.push(self.visual.positions[source_v as usize]);
                        uvs.push(
                            self.visual
                                .uvs
                                .get(source_v as usize)
                                .copied()
                                .unwrap_or([0.0, 0.0]),
                        );
                        let mut binding = self.face_bindings[face_id][corner];
                        binding.indices = [face[0], face[1], face[2], face[2]];
                        bindings.push(binding);
                        let source = self.vertex_sources[source_v as usize];
                        let dominant = (0..4)
                            .max_by(|&a, &b| source.weights[a].total_cmp(&source.weights[b]))
                            .expect("nonempty attribute source");
                        lineage.push(source.vertices[dominant]);
                        vertex_sources.push(source);
                        roots.insert(root, v);
                        v
                    };
                }
                if tri[0] != tri[1] && tri[1] != tri[2] && tri[0] != tri[2] {
                    triangles.push(tri);
                }
            }
            let end = triangles
                .len()
                .checked_mul(3)
                .ok_or("fracture index count overflow")?;
            surface_ranges.push((
                u32::try_from(start).map_err(|_| "fracture index overflow")?,
                u32::try_from(end - start).map_err(|_| "fracture index overflow")?,
            ));
        }
        if triangles.is_empty() {
            return Err("fracture render mesh has no active faces".into());
        }
        let mesh = PreparedRenderMesh::from_bindings(
            RenderMeshAsset {
                positions,
                triangles,
                uvs,
            },
            bindings,
            simulation.positions.len(),
        )?;
        Ok(FractureRenderUpdate {
            mesh,
            vertex_lineage: lineage,
            vertex_sources,
            surface_ranges,
        })
    }

    /// Immutable worst-case render layout, prepared once before Play. Clip
    /// potential material edges even when intact. GPU fan welding makes those
    /// seams invisible until their physical endpoints actually separate.
    pub fn prepare_gpu(&self, simulation: &PreparedMesh) -> Result<GpuFractureRenderPlan, String> {
        if simulation.faces.len() != self.simulation_faces.len()
            || simulation
                .faces
                .iter()
                .enumerate()
                .any(|(i, f)| f[3] != 0 || f[..3] != self.simulation_faces[i])
            || simulation
                .face_area
                .iter()
                .any(|&a| a <= 0.0 || !a.is_finite())
        {
            return Err("GPU fracture render plan requires intact material faces".into());
        }
        let clipped = self.clip_fractured_faces(simulation, true)?;
        let cage = clipped.as_ref().unwrap_or(self);
        let mut plan = GpuFractureRenderPlan::default();
        let mut triangles = Vec::new();
        let mut owners = Vec::new();
        let mut groups = BTreeMap::<u32, Vec<u32>>::new();
        let mut incidences = BTreeMap::<(u32, u32), Vec<(usize, usize, usize)>>::new();
        for surface in 0..cage.surface_count {
            let start =
                u32::try_from(plan.bindings.len()).map_err(|_| "GPU visual index overflow")?;
            for face_id in 0..cage.visual.triangles.len() {
                if cage.visual_surfaces[face_id] != surface {
                    continue;
                }
                let tri = cage.visual.triangles[face_id];
                let owner = cage.face_owner[face_id];
                let face_slot = triangles.len();
                triangles.push(tri);
                owners.push(owner);
                for corner in 0..3 {
                    let slot = u32::try_from(plan.bindings.len())
                        .map_err(|_| "GPU visual index overflow")?;
                    let visual = tri[corner];
                    let source = cage.vertex_sources[visual as usize];
                    let dominant = (0..4)
                        .max_by(|&a, &b| source.weights[a].total_cmp(&source.weights[b]))
                        .unwrap();
                    let mut binding = cage.face_bindings[face_id][corner];
                    binding.indices = [owner as u32, 0, 0, 0];
                    plan.bindings.push(binding);
                    plan.vertex_sources.push(source);
                    plan.vertex_lineage.push(source.vertices[dominant]);
                    plan.uvs.push(
                        cage.visual
                            .uvs
                            .get(visual as usize)
                            .copied()
                            .unwrap_or([0.; 2]),
                    );
                    plan.rest_positions
                        .push(cage.visual.positions[visual as usize]);
                    groups.entry(visual).or_default().push(slot);
                }
                for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                    incidences
                        .entry(edge(tri[a], tri[b]))
                        .or_default()
                        .push((face_slot, a, b));
                }
            }
            let end =
                u32::try_from(plan.bindings.len()).map_err(|_| "GPU visual index overflow")?;
            plan.surface_ranges.push((start, end - start));
        }
        if plan.bindings.is_empty() {
            return Err("GPU fracture plan has no visual triangles".into());
        }
        let mut links = vec![Vec::<[u32; 4]>::new(); plan.bindings.len()];
        for entries in incidences.values() {
            for (i, &(f0, a0, b0)) in entries.iter().enumerate() {
                for &(f1, a1, b1) in &entries[i + 1..] {
                    let original0 = cage.simulation_faces[owners[f0]];
                    let original1 = cage.simulation_faces[owners[f1]];
                    let mut pairs = Vec::new();
                    if owners[f0] != owners[f1] {
                        for (a, v) in original0.iter().enumerate() {
                            if let Some(b) = original1.iter().position(|x| x == v) {
                                pairs.push((a as u32, b as u32));
                            }
                        }
                    }
                    // Match physical endpoint IDs for every shared material
                    // corner. Non-neighboring owners follow the existing
                    // visual edge fan rule, which blocks actual shared cracks.
                    let comparison = |reverse: bool, index: usize| {
                        pairs.get(index).map_or(u32::MAX, |&(a, b)| {
                            if reverse {
                                b * 4 + a
                            } else {
                                a * 4 + b
                            }
                        })
                    };
                    for (c0, c1) in [
                        (
                            a0,
                            if triangles[f1][a1] == triangles[f0][a0] {
                                a1
                            } else {
                                b1
                            },
                        ),
                        (
                            b0,
                            if triangles[f1][a1] == triangles[f0][b0] {
                                a1
                            } else {
                                b1
                            },
                        ),
                    ] {
                        let x = f0 * 3 + c0;
                        let y = f1 * 3 + c1;
                        links[x].push([y as u32, comparison(false, 0), comparison(false, 1), 0]);
                        links[y].push([x as u32, comparison(true, 0), comparison(true, 1), 0]);
                    }
                }
            }
        }
        plan.group_offsets.push(0);
        for members in groups.into_values() {
            plan.members.extend(members);
            plan.group_offsets
                .push(u32::try_from(plan.members.len()).map_err(|_| "GPU visual group overflow")?);
        }
        plan.link_offsets.push(0);
        for mut row in links {
            row.sort_unstable();
            row.dedup();
            plan.links.extend(row);
            plan.link_offsets.push(
                u32::try_from(plan.links.len()).map_err(|_| "GPU visual adjacency overflow")?,
            );
        }
        Ok(plan)
    }

    pub fn source_face(&self, render_face: usize) -> Option<usize> {
        self.face_owner.get(render_face).copied()
    }
}

/// Stable visual triangle-corner allocation. Material source attributes and
/// index ranges are immutable; the GPU resolves connected visual vertex fans.
#[derive(Clone, Debug, Default)]
pub struct GpuFractureRenderPlan {
    pub(crate) bindings: Vec<CageBinding>,
    pub(crate) group_offsets: Vec<u32>,
    pub(crate) members: Vec<u32>,
    pub(crate) link_offsets: Vec<u32>,
    pub(crate) links: Vec<[u32; 4]>,
    pub(crate) uvs: Vec<[f32; 2]>,
    pub rest_positions: Vec<[f32; 3]>,
    pub vertex_sources: Vec<AttributeSource>,
    pub vertex_lineage: Vec<u32>,
    pub surface_ranges: Vec<(u32, u32)>,
}
impl GpuFractureRenderPlan {
    pub fn vertex_count(&self) -> u32 {
        self.bindings.len() as u32
    }
    pub fn indices(&self) -> Vec<u32> {
        (0..self.vertex_count()).collect()
    }
}
