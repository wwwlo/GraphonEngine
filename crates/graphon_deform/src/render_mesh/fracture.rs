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
}

#[derive(Clone, Debug)]
pub struct FractureRenderUpdate {
    pub mesh: PreparedRenderMesh,
    /// The original authored render vertex for every current render vertex.
    /// GPU raster packing copies UV/paint/material attributes using this map.
    pub vertex_lineage: Vec<u32>,
    pub surface_ranges: Vec<(u32, u32)>,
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
        Ok(Self {
            visual,
            simulation_faces,
            face_owner,
            face_bindings,
            visual_surfaces,
            surface_count,
        })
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
                        lineage.push(source_v);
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
            surface_ranges,
        })
    }

    pub fn source_face(&self, render_face: usize) -> Option<usize> {
        self.face_owner.get(render_face).copied()
    }
}
